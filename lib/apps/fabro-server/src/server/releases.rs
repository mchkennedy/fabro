//! Releases of a project as they are served.
//!
//! A release is a record of what people decided, the run that cuts it, and
//! the tag on GitHub. This module reads the three together, works out what
//! each release contains, and cuts releases.
//!
//! GitHub is read through [`ReleaseCache`]: the tags, the GitHub Releases and
//! the branch heads for a minute, and the changes between two commits for as
//! long as there is room, since they cannot change. The changes of a
//! published release are stored, so a release is worked out once.
//!
//! What is planned into a release is in [`planning`], and cutting releases on
//! their dates in [`schedule`]. A release that is published by the merge of a
//! pull request is in [`publish`]. Where releases run is in [`deployments`],
//! cutting one from a release of another track in [`promotion`], and going
//! back to an earlier one in [`rollback`]. [`notify`] tells a project's Slack
//! channel about all of it. A release cut from an integration branch reaches
//! the default branch through [`landing`].

pub(in crate::server) mod attention;
pub(in crate::server) mod deployments;
pub(in crate::server) mod landing;
pub(in crate::server) mod metrics;
pub(in crate::server) mod notify;
pub(in crate::server) mod planning;
pub(in crate::server) mod promotion;
pub(in crate::server) mod publish;
pub(in crate::server) mod rollback;
pub(in crate::server) mod schedule;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use fabro_github::publishing::{ProposedChange, ReleasePublisher};
use fabro_github::releases::{
    self as github_releases, AheadBehind, CommitPullRequest, GitHubRelease, GitTags,
    OpenPullRequests, ReleaseApiError,
};
use fabro_project::Project;
use fabro_release::{
    RecordedChange, Release, ReleaseChange, ReleaseChangeAuthor, ReleaseChangeList,
    ReleaseChangePullRequest, ReleaseChangeRun, ReleaseCut, ReleaseDeployments, ReleaseFacts,
    ReleaseId, ReleasePublication, ReleaseRecord, ReleaseRun, ReleaseRunStage, ReleaseStatus,
    ReleaseStoreError, ReleaseTrack, ReleaseTrackId, ReleaseVersion, StoredChanges, StoredRollback,
    TagOwner, UnreleasedChanges, UntrackedTag, classify_tag, derive_status, describe_commit,
    is_release_commit,
};
use fabro_store::KeyedMutex;
use fabro_store::platform_records::ActingUserChange;
use fabro_types::{Principal, PullRequestLink, Run, RunId};
use fabro_util::error as error_util;
use futures_util::{StreamExt as _, stream};
use serde_json::{Value, json};
use tokio::sync::OnceCell;
use tokio::try_join;

use self::deployments::{DeploymentFacts, DeploymentOwners};
use super::github_triggers::{self, ServerTriggerHost};
use super::handler::projects::{self, ProjectLaunch};
use super::handler::{project_setup, usage};
use super::{ApiError, AppState, StatusCode};
use crate::server::acting_user;

/// How long GitHub's tags, releases and branch heads are used without asking
/// again. A push to the repository forgets them at once.
const FRESH_FOR: Duration = Duration::from_mins(1);
/// The commit ranges kept in memory for one repository.
const MAX_RANGES: usize = 16;
/// The most commits of one range whose pull request is asked for, newest
/// first. Only a commit whose message names no pull request needs asking.
const MAX_PULL_REQUEST_LOOKUPS: usize = 100;
const PULL_REQUEST_LOOKUPS_AT_ONCE: usize = 8;
/// How often a release run that was retried is followed to its retry.
const MAX_RETRIES_FOLLOWED: usize = 20;
/// The counts between two commits kept in memory for one repository.
const MAX_COUNTS: usize = 64;

// -- Cache ------------------------------------------------------------------

/// What GitHub says about a repository's releases.
#[derive(Debug, Default)]
pub(crate) struct RepositoryFacts {
    tags:     GitTags,
    /// The commit of each tag.
    commits:  HashMap<String, String>,
    /// The GitHub Release of each tag that has one.
    releases: HashMap<String, GitHubRelease>,
    /// When the read began.
    read_at:  DateTime<Utc>,
}

impl RepositoryFacts {
    fn commit(&self, tag: &str) -> Option<&str> {
        self.commits.get(tag).map(String::as_str)
    }
}

/// The changes between two commits.
#[derive(Debug)]
struct Changes {
    list:      Vec<RecordedChange>,
    truncated: bool,
    /// Whether every pull request that was asked for was answered.
    complete:  bool,
}

struct Timed<T> {
    value:   T,
    /// `None` once the value is known to be old.
    read_at: Option<Instant>,
}

impl<T: Clone> Timed<T> {
    fn new(value: T) -> Self {
        Self {
            value,
            read_at: Some(Instant::now()),
        }
    }

    /// The value, however long ago it was read.
    fn last(&self) -> T {
        self.value.clone()
    }

    fn fresh(&self) -> Option<T> {
        self.read_at
            .is_some_and(|read_at| read_at.elapsed() < FRESH_FOR)
            .then(|| self.value.clone())
    }

    fn expire(&mut self) {
        self.read_at = None;
    }
}

/// A base commit (`None` for a whole history) and a head commit.
type RangeKey = (Option<String>, String);

#[derive(Default)]
struct RepositoryEntry {
    /// Counts the times the entry was forgotten, so that a read that was
    /// under way when the repository was pushed to is not kept.
    generation:            u64,
    facts:                 Option<Timed<Arc<RepositoryFacts>>>,
    heads:                 HashMap<String, Timed<Option<String>>>,
    open:                  Option<Timed<Arc<OpenPullRequests>>>,
    /// The pull requests of approved releases.
    proposed:              HashMap<u64, Timed<ProposedChange>>,
    /// Oldest first.
    ranges:                VecDeque<(RangeKey, Timed<Arc<Changes>>)>,
    deployments:           Option<Timed<Arc<DeploymentFacts>>>,
    /// `generation`, of the deployments: a push does not change them.
    deployment_generation: u64,
    /// How far apart two commits are, by base and head.
    counts:                HashMap<(String, String), AheadBehind>,
}

/// What was read from GitHub, by repository, and the locks that keep two
/// requests from reading or cutting the same thing at once.
#[derive(Default)]
pub(crate) struct ReleaseCache {
    entries:     Mutex<HashMap<String, RepositoryEntry>>,
    reads:       KeyedMutex<String>,
    records:     KeyedMutex<ReleaseId>,
    /// What the scheduler remembers between its rounds.
    due:         schedule::Schedule,
    /// What it remembers of what the channels were told.
    news:        notify::News,
    /// Why releases did not land.
    landings:    landing::Landings,
    /// The projects whose releases' changes are being worked out for their
    /// metrics.
    working_out: Mutex<HashSet<String>>,
}

impl ReleaseCache {
    fn with<T>(&self, repository: &str, act: impl FnOnce(&mut RepositoryEntry) -> T) -> T {
        let mut entries = self.entries.lock().expect("release cache lock");
        act(entries.entry(key(repository)).or_default())
    }

    /// Forget what `repository`'s tags and branches were, as after a push.
    pub(crate) fn forget(&self, repository: &str) {
        let mut entries = self.entries.lock().expect("release cache lock");
        if let Some(entry) = entries.get_mut(&key(repository)) {
            entry.generation += 1;
            entry.facts = None;
            entry.heads.clear();
            entry.open = None;
            entry.proposed.clear();
        }
    }

    /// Whether the changes of `project`'s releases may be worked out now: not
    /// while that is already under way.
    pub(in crate::server) fn start_working_out(&self, project: &fabro_project::ProjectId) -> bool {
        self.working_out
            .lock()
            .expect("release cache lock")
            .insert(project.to_string())
    }

    pub(in crate::server) fn stop_working_out(&self, project: &fabro_project::ProjectId) {
        self.working_out
            .lock()
            .expect("release cache lock")
            .remove(project.as_str());
    }

    /// Have `repository`'s deployments read again. What was known is kept for
    /// when that fails.
    pub(in crate::server) fn forget_deployments(&self, repository: &str) {
        let mut entries = self.entries.lock().expect("release cache lock");
        if let Some(entry) = entries.get_mut(&key(repository)) {
            entry.deployment_generation += 1;
            if let Some(deployments) = &mut entry.deployments {
                deployments.expire();
            }
        }
    }
}

/// Repositories are the same in any letter case.
fn key(repository: &str) -> String {
    repository.to_ascii_lowercase()
}

// -- Reading GitHub ---------------------------------------------------------

/// Reads one repository with the server's credentials. A token is resolved
/// when the first call needs it.
struct GitHubReader {
    host:         ServerTriggerHost,
    client:       fabro_http::HttpClient,
    owner:        String,
    repo:         String,
    contents:     OnceCell<String>,
    pull_reads:   OnceCell<String>,
    deploy_reads: OnceCell<String>,
}

impl GitHubReader {
    async fn new(state: &AppState, project: &Project) -> Result<Self, ApiError> {
        let host = match github_triggers::server_trigger_host(state).await {
            Ok(Some(host)) => host,
            Ok(None) => return Err(project_setup::not_configured()),
            Err(err) => {
                tracing::error!(error = %format!("{err:#}"), "Loading GitHub credentials failed");
                return Err(project_setup::not_configured());
            }
        };
        let client = host
            .http_client()
            .map_err(|err| github_error(&err.into()))?;
        let (owner, repo) =
            github_triggers::split(&project.repository).map_err(|err| github_error(&err.into()))?;
        Ok(Self {
            owner: owner.to_string(),
            repo: repo.to_string(),
            host,
            client,
            contents: OnceCell::new(),
            pull_reads: OnceCell::new(),
            deploy_reads: OnceCell::new(),
        })
    }

    async fn token(&self, permissions: Value) -> anyhow::Result<String> {
        self.host
            .credentials()
            .resolve_bearer_token(
                &self.client,
                &self.owner,
                &self.repo,
                self.host.base_url(),
                permissions,
            )
            .await
    }

    /// A token that can read the repository's Git data, and nothing else.
    async fn contents_token(&self) -> Result<&str, ReleaseApiError> {
        Ok(self
            .contents
            .get_or_try_init(|| self.token(json!({ "contents": "read" })))
            .await?)
    }

    /// Kept apart, so that credentials without pull request access can still
    /// read everything else.
    async fn pull_request_token(&self) -> Result<&str, ReleaseApiError> {
        Ok(self
            .pull_reads
            .get_or_try_init(|| self.token(json!({ "contents": "read", "pull_requests": "read" })))
            .await?)
    }

    async fn facts(&self) -> Result<RepositoryFacts, ReleaseApiError> {
        let read_at = Utc::now();
        let token = self.contents_token().await?;
        let base = self.host.base_url();
        let (tags, releases) = try_join!(
            github_releases::list_tags_with_client(
                &self.client,
                base,
                token,
                &self.owner,
                &self.repo
            ),
            github_releases::list_releases_with_client(
                &self.client,
                base,
                token,
                &self.owner,
                &self.repo
            ),
        )?;
        if tags.truncated {
            tracing::warn!(
                owner = %self.owner,
                repo = %self.repo,
                read = tags.tags.len(),
                "A repository has more tags than are read; older releases may be missing"
            );
        }
        Ok(RepositoryFacts {
            commits: tags
                .tags
                .iter()
                .map(|tag| (tag.name.clone(), tag.commit.clone()))
                .collect(),
            releases: releases
                .into_iter()
                .map(|release| (release.tag_name.clone(), release))
                .collect(),
            tags,
            read_at,
        })
    }

    async fn compare_counts(&self, base: &str, head: &str) -> Result<AheadBehind, ReleaseApiError> {
        github_releases::compare_counts_with_client(
            &self.client,
            self.host.base_url(),
            self.contents_token().await?,
            &self.owner,
            &self.repo,
            base,
            head,
        )
        .await
    }

    async fn branch_head(&self, branch: &str) -> Result<Option<String>, ReleaseApiError> {
        github_releases::branch_head_with_client(
            &self.client,
            self.host.base_url(),
            self.contents_token().await?,
            &self.owner,
            &self.repo,
            branch,
        )
        .await
    }

    /// The changes in `head` that are not in `base`. Without a base, or when
    /// the two have no history in common, that is all of `head`'s history.
    async fn changes(&self, base: Option<&str>, head: &str) -> Result<Changes, ReleaseApiError> {
        let token = self.contents_token().await?;
        let url = self.host.base_url();
        let compared = match base {
            Some(base) => {
                match github_releases::compare_commits_with_client(
                    &self.client,
                    url,
                    token,
                    &self.owner,
                    &self.repo,
                    base,
                    head,
                )
                .await
                {
                    Err(ReleaseApiError::RangeNotFound { .. }) => None,
                    range => Some(range?),
                }
            }
            None => None,
        };
        let range = match compared {
            Some(range) => range,
            None => {
                github_releases::list_commits_with_client(
                    &self.client,
                    url,
                    token,
                    &self.owner,
                    &self.repo,
                    head,
                )
                .await?
            }
        };
        let mut changes = range
            .commits
            .into_iter()
            // They brought the changelog of a release, and are in it.
            .filter(|commit| !is_release_commit(&commit.message))
            .map(|commit| {
                let message = describe_commit(&commit.message);
                RecordedChange {
                    commit:       commit.sha,
                    title:        message.title,
                    author:       ReleaseChangeAuthor {
                        name:  commit.author_name,
                        login: commit.author_login,
                    },
                    committed_at: commit.committed_at,
                    pull_request: message.pull_request,
                }
            })
            .collect::<Vec<_>>();
        let complete = self.find_pull_requests(&mut changes).await;
        Ok(Changes {
            list: changes,
            truncated: range.truncated,
            complete,
        })
    }

    async fn open_pull_requests(&self) -> Result<OpenPullRequests, ReleaseApiError> {
        github_releases::open_pull_requests_with_client(
            &self.client,
            self.host.base_url(),
            self.pull_request_token().await?,
            &self.owner,
            &self.repo,
        )
        .await
    }

    async fn pull_requests_of(
        &self,
        token: &str,
        index: usize,
        commit: String,
    ) -> (usize, Result<Vec<CommitPullRequest>, ReleaseApiError>) {
        let pulls = github_releases::pull_requests_of_commit_with_client(
            &self.client,
            self.host.base_url(),
            token,
            &self.owner,
            &self.repo,
            &commit,
        )
        .await;
        (index, pulls)
    }

    /// Ask GitHub for the pull requests that commit messages do not name.
    /// Failing to is no reason to have no list: the first failure ends the
    /// asking, and `false` is returned.
    async fn find_pull_requests(&self, changes: &mut [RecordedChange]) -> bool {
        let unnamed = changes
            .iter()
            .enumerate()
            .filter(|(_, change)| change.pull_request.is_none())
            .take(MAX_PULL_REQUEST_LOOKUPS)
            .map(|(index, change)| (index, change.commit.clone()))
            .collect::<Vec<_>>();
        if unnamed.is_empty() {
            return true;
        }
        let token = match self.pull_request_token().await {
            Ok(token) => token,
            Err(err) => {
                tracing::warn!(
                    error = %collect(&err),
                    "Changes have no pull requests: no token to read them with"
                );
                return false;
            }
        };
        let lookups = unnamed
            .into_iter()
            .map(|(index, commit)| self.pull_requests_of(token, index, commit))
            .collect::<Vec<_>>();
        let mut answers = stream::iter(lookups).buffered(PULL_REQUEST_LOOKUPS_AT_ONCE);
        while let Some((index, pulls)) = answers.next().await {
            match pulls {
                // The one that brought the commit in; a commit can also be
                // part of a pull request that is still open.
                Ok(pulls) => {
                    changes[index].pull_request = pulls
                        .iter()
                        .filter(|pull| pull.merged_at.is_some())
                        .min_by_key(|pull| pull.merged_at)
                        .map(|pull| pull.number);
                }
                Err(err) => {
                    tracing::warn!(
                        error = %collect(&err),
                        "Changes are missing pull requests: GitHub could not name them"
                    );
                    return false;
                }
            }
        }
        true
    }
}

fn collect(err: &(dyn std::error::Error + 'static)) -> String {
    error_util::collect_chain(err).join(": ")
}

fn github_error(err: &ReleaseApiError) -> ApiError {
    tracing::warn!(error = %collect(err), "Reading releases from GitHub failed");
    ApiError::with_code(
        StatusCode::BAD_GATEWAY,
        format!("GitHub could not be read: {err}"),
        "github_error",
    )
}

/// One project's repository, read through the cache.
struct CachedReader<'a> {
    state:   &'a AppState,
    project: &'a Project,
    github:  GitHubReader,
}

impl<'a> CachedReader<'a> {
    async fn new(state: &'a AppState, project: &'a Project) -> Result<Self, ApiError> {
        Ok(Self {
            state,
            project,
            github: GitHubReader::new(state, project).await?,
        })
    }

    fn cache(&self) -> &'a ReleaseCache {
        &self.state.releases
    }

    fn repository(&self) -> &'a str {
        &self.project.repository
    }

    fn fresh_facts(&self) -> Option<Arc<RepositoryFacts>> {
        self.cache().with(self.repository(), |entry| {
            entry.facts.as_ref().and_then(Timed::fresh)
        })
    }

    async fn facts(&self, refresh: bool) -> Result<Arc<RepositoryFacts>, ApiError> {
        if !refresh {
            if let Some(facts) = self.fresh_facts() {
                return Ok(facts);
            }
        }
        let _reading = self.cache().reads.lock(key(self.repository())).await;
        // Another request may have read it while this one waited.
        if !refresh {
            if let Some(facts) = self.fresh_facts() {
                return Ok(facts);
            }
        }
        let generation = self
            .cache()
            .with(self.repository(), |entry| entry.generation);
        let facts = Arc::new(
            self.github
                .facts()
                .await
                .map_err(|err| github_error(&err))?,
        );
        self.cache().with(self.repository(), |entry| {
            if entry.generation == generation {
                entry.facts = Some(Timed::new(Arc::clone(&facts)));
            }
        });
        Ok(facts)
    }

    async fn head(&self, branch: &str, refresh: bool) -> Result<Option<String>, ApiError> {
        let (generation, cached) = self.cache().with(self.repository(), |entry| {
            (
                entry.generation,
                entry.heads.get(branch).and_then(Timed::fresh),
            )
        });
        if let (false, Some(head)) = (refresh, cached) {
            return Ok(head);
        }
        let head = self
            .github
            .branch_head(branch)
            .await
            .map_err(|err| github_error(&err))?;
        self.cache().with(self.repository(), |entry| {
            if entry.generation == generation {
                entry
                    .heads
                    .insert(branch.to_string(), Timed::new(head.clone()));
            }
        });
        Ok(head)
    }

    /// The repository's open pull requests, read at most once a minute.
    async fn open_pull_requests(&self) -> Result<Arc<OpenPullRequests>, ApiError> {
        let (generation, cached) = self.cache().with(self.repository(), |entry| {
            (entry.generation, entry.open.as_ref().and_then(Timed::fresh))
        });
        if let Some(open) = cached {
            return Ok(open);
        }
        let open = Arc::new(
            self.github
                .open_pull_requests()
                .await
                .map_err(|err| github_error(&err))?,
        );
        self.cache().with(self.repository(), |entry| {
            if entry.generation == generation {
                entry.open = Some(Timed::new(Arc::clone(&open)));
            }
        });
        Ok(open)
    }

    /// The pull request of an approved release, read at most once a minute.
    async fn proposed_change(&self, number: u64, refresh: bool) -> anyhow::Result<ProposedChange> {
        let (generation, cached) = self.cache().with(self.repository(), |entry| {
            (
                entry.generation,
                entry.proposed.get(&number).and_then(Timed::fresh),
            )
        });
        if let (false, Some(pull)) = (refresh, cached) {
            return Ok(pull);
        }
        let github = &self.github;
        let pull = ReleasePublisher {
            client:   &github.client,
            base_url: github.host.base_url(),
            token:    github.pull_request_token().await?,
            owner:    &github.owner,
            repo:     &github.repo,
        }
        .pull_request(number)
        .await?;
        self.cache().with(self.repository(), |entry| {
            if entry.generation == generation {
                entry.proposed.insert(number, Timed::new(pull.clone()));
            }
        });
        Ok(pull)
    }

    /// The changes between two commits, worked out once per pair. A list that
    /// is missing pull requests is worked out again after a minute.
    async fn changes(
        &self,
        base: Option<&str>,
        head: &str,
    ) -> Result<Arc<Changes>, ReleaseApiError> {
        if base == Some(head) {
            return Ok(Arc::new(Changes {
                list:      Vec::new(),
                truncated: false,
                complete:  true,
            }));
        }
        let range: RangeKey = (base.map(str::to_string), head.to_string());
        let cached = || {
            self.cache().with(self.repository(), |entry| {
                let (_, changes) = entry.ranges.iter().find(|(key, _)| *key == range)?;
                if changes.value.complete {
                    Some(Arc::clone(&changes.value))
                } else {
                    changes.fresh()
                }
            })
        };
        if let Some(changes) = cached() {
            return Ok(changes);
        }
        let _reading = self.cache().reads.lock(key(self.repository())).await;
        if let Some(changes) = cached() {
            return Ok(changes);
        }
        let changes = Arc::new(self.github.changes(base, head).await?);
        self.cache().with(self.repository(), |entry| {
            entry.ranges.retain(|(key, _)| *key != range);
            entry
                .ranges
                .push_back((range, Timed::new(Arc::clone(&changes))));
            while entry.ranges.len() > MAX_RANGES {
                entry.ranges.pop_front();
            }
        });
        Ok(changes)
    }
}

// -- The board: a project's releases, read together -------------------------

/// A tag of a track.
struct TrackTag {
    version: ReleaseVersion,
    tag:     String,
}

/// Everything a project's releases are derived from, read once per request.
pub(in crate::server) struct Board<'a> {
    reader:            CachedReader<'a>,
    tracks:            Vec<ReleaseTrack>,
    records:           Vec<ReleaseRecord>,
    facts:             Arc<RepositoryFacts>,
    /// Each cut release's run, or the retry it was superseded by, by the id
    /// the cut recorded.
    runs:              HashMap<RunId, Run>,
    /// The approved releases that a merge publishes.
    proposed:          HashMap<ReleaseId, publish::Proposed>,
    /// The landing pull requests of releases that have not landed, by number.
    landing_pulls:     HashMap<u64, ProposedChange>,
    deployments:       Arc<DeploymentFacts>,
    deployment_owners: DeploymentOwners,
    /// Newest first.
    rollbacks:         Vec<StoredRollback>,
    /// Their runs, by the id that was recorded.
    rollback_runs:     HashMap<RunId, Run>,
    now:               DateTime<Utc>,
}

impl<'a> Board<'a> {
    pub(in crate::server) async fn load(
        state: &'a AppState,
        project: &'a Project,
        refresh: bool,
    ) -> Result<Self, ApiError> {
        let board = Self::read(state, project, refresh, Utc::now()).await?;
        // The one place that sees every publication, a tag made by hand
        // included, and every merge.
        if (board.has_unsettled() || board.has_landed() || board.has_unlanded())
            && state.releases.due.mark(&project.id)
        {
            state.notify_automation_scheduler();
        }
        Ok(board)
    }

    /// The project's releases at `now`.
    async fn read(
        state: &'a AppState,
        project: &'a Project,
        refresh: bool,
        now: DateTime<Utc>,
    ) -> Result<Self, ApiError> {
        let reader = CachedReader::new(state, project).await?;
        let store = state.release_store();
        let tracks = store.tracks(&project.id, now).await?;
        let records = store.list(&project.id).await?;
        let runs = cut_runs(state, &records).await?;
        let rollbacks = store.rollbacks(&project.id).await?;
        let rollback_runs = rollback::rollback_runs(state, &rollbacks).await?;
        let (facts, deployments) = tokio::join!(
            reader.facts(refresh),
            reader.deployments(deployments::targets_of(&tracks), refresh)
        );
        let mut facts = facts?;
        // A release run that ended after the tags were read may have
        // published one.
        let ended_since = records.iter().any(|record| {
            record.cut.as_ref().is_some_and(|cut| {
                facts.commit(&cut.tag_name).is_none()
                    && runs
                        .get(&cut.run_id)
                        .and_then(|run| run.timestamps.completed_at)
                        .is_some_and(|completed_at| completed_at >= facts.read_at)
            })
        });
        if ended_since {
            facts = reader.facts(true).await?;
        }
        let proposed = publish::proposed(&reader, &records, &runs, &facts, refresh).await?;
        let landing_pulls = landing::landing_pulls(&reader, &records, refresh).await;
        let deployment_owners = deployments::owners(&facts, &deployments, |tag| {
            owner_of_tag(&tracks, &records, tag).map(|(track, _)| track)
        });
        Ok(Self {
            reader,
            tracks,
            records,
            facts,
            runs,
            proposed,
            landing_pulls,
            deployments,
            deployment_owners,
            rollbacks,
            rollback_runs,
            now,
        })
    }

    fn project(&self) -> &'a Project {
        self.reader.project
    }

    /// The track `id` names, or the default one.
    pub(in crate::server) fn track(&self, id: Option<&str>) -> Result<&ReleaseTrack, ApiError> {
        find_track(&self.tracks, id)
    }

    fn track_of(&self, record: &ReleaseRecord) -> Result<&ReleaseTrack, ApiError> {
        self.track(Some(record.track_id.as_str()))
    }

    fn tag_of(&self, record: &ReleaseRecord) -> Result<String, ApiError> {
        release_tag(&self.tracks, record)
    }

    /// The track and the version of a tag that is a release's.
    fn owner_of_tag(&self, tag: &str) -> Option<(&ReleaseTrack, ReleaseVersion)> {
        owner_of_tag(&self.tracks, &self.records, tag)
    }

    /// The tags of `track`, lowest version first.
    fn tags_of(&self, track: &ReleaseTrack) -> Vec<TrackTag> {
        let mut tags = self
            .facts
            .tags
            .tags
            .iter()
            .filter_map(|tag| match classify_tag(&self.tracks, &tag.name) {
                TagOwner::Track(owner, version) if owner.id == track.id => Some(TrackTag {
                    version,
                    tag: tag.name.clone(),
                }),
                _ => None,
            })
            .collect::<Vec<_>>();
        tags.sort_by(|a, b| a.version.cmp(&b.version));
        tags
    }

    /// The tag of the release before `version` on `track`: the highest
    /// version below it that has a tag.
    fn base_of(&self, track: &ReleaseTrack, version: &ReleaseVersion) -> Option<String> {
        self.tags_of(track)
            .into_iter()
            .rfind(|tag| tag.version < *version)
            .map(|tag| tag.tag)
    }

    /// The version to suggest on `track`: the next one after its last
    /// release that no recorded release has.
    ///
    /// On a track with a suffix it is a prerelease of the release that is
    /// planned next on the track without one, or of the version that track
    /// would get next.
    pub(in crate::server) fn suggested_version(&self, track: &ReleaseTrack) -> String {
        self.suggested_after(track, None).to_string()
    }

    /// The version to suggest on `track` as if `released` were out.
    fn suggested_after(
        &self,
        track: &ReleaseTrack,
        released: Option<&ReleaseVersion>,
    ) -> ReleaseVersion {
        let versions = |track: &ReleaseTrack| {
            self.records
                .iter()
                .filter(|record| record.track_id == track.id)
                .filter_map(|record| track.parse_version(&record.version).ok())
                .collect::<Vec<_>>()
        };
        let last_of = |track| self.tags_of(track).pop().map(|tag| tag.version);
        let last = last_of(track).max(released.cloned());
        let today = self.now.date_naive();
        let taken = versions(track);
        let main = self
            .tracks
            .iter()
            .find(|main| main.suffix.is_none() && main.version_scheme == track.version_scheme);
        if let Some(main) = main.filter(|_| track.suffix.is_some()) {
            let out = last_of(main);
            // The base version of `version` is after the last release: a
            // prerelease itself would be after the release it led to.
            let ahead = |version: &ReleaseVersion| {
                out.as_ref()
                    .is_none_or(|out| version > out && !version.same_base(out))
            };
            let planned = self.next_planned(main, out.as_ref());
            let planned = planned.and_then(|record| main.parse_version(&record.version).ok());
            let base = planned
                .max(last.clone().filter(ahead))
                .unwrap_or_else(|| main.next_version(out.as_ref(), today));
            return track.prerelease_of(&base, taken.iter().chain(last.as_ref()));
        }
        let mut next = track.next_version(last.as_ref(), today);
        while taken.contains(&next) {
            next = track.next_version(Some(&next), today);
        }
        next
    }

    pub(in crate::server) fn tag_exists(&self, tag: &str) -> bool {
        self.facts.commit(tag).is_some()
    }

    fn run_of(&self, record: &ReleaseRecord) -> Option<&Run> {
        self.runs.get(&record.cut.as_ref()?.run_id)
    }

    /// The recorded release `reference` names, by id or by tag.
    pub(in crate::server) fn record(&self, reference: &str) -> Option<&ReleaseRecord> {
        self.records.iter().find(|record| {
            record.id.as_str() == reference || self.tag_of(record).is_ok_and(|tag| tag == reference)
        })
    }

    /// The release a record is of, without its run's stage and its changes.
    fn recorded(&self, record: &ReleaseRecord) -> Result<Release, ApiError> {
        let track = self.track_of(record)?;
        let tag = self.tag_of(record)?;
        let publication = self.publication(&tag);
        let run = self.run_of(record);
        let status = derive_status(ReleaseFacts {
            cancelled:  record.cancelled_at.is_some(),
            tag_exists: publication.is_some(),
            deployed:   self.is_deployed(track, &tag),
            approved:   self.is_approved(&record.id),
            run:        run.map(|run| run.lifecycle.status),
        });
        let pull_request = self
            .proposed
            .get(&record.id)
            .filter(|_| publication.is_none())
            .map(|proposed| proposed.view(self.release_branch_of(record)));
        let mut run = run.map(release_run);
        if let (ReleaseStatus::Failed, Some(run), Some(pull_request)) =
            (status, &mut run, &pull_request)
        {
            run.failure.clone_from(&pull_request.problem);
        }
        let cut = record.cut.as_ref();
        let base_tag = match cut.and_then(|cut| cut.base_tag.clone()) {
            Some(base) => Some(base),
            None if publication.is_some() => track
                .parse_version(&record.version)
                .ok()
                .and_then(|version| self.base_of(track, &version)),
            None => None,
        };
        Ok(Release {
            id: record.id.to_string(),
            recorded: true,
            revision: Some(record.revision.clone()),
            project_id: record.project_id.clone(),
            track_id: record.track_id.clone(),
            name: record.name.clone(),
            version: record.version.clone(),
            prerelease: track.is_prerelease(),
            target_date: record.target_date,
            status,
            run,
            pull_request,
            base_tag,
            head_sha: publication
                .as_ref()
                .map(|publication| publication.commit.clone())
                .or_else(|| cut.map(|cut| cut.head_sha.clone())),
            publication,
            promoted_from: cut
                .and_then(|cut| cut.promoted_from.as_ref())
                .and_then(|tag| self.reference(tag)),
            promoted_to: Vec::new(),
            can_promote_to: Vec::new(),
            candidate: None,
            deployments: ReleaseDeployments::default(),
            landing: self.landing_of(record),
            divergence: None,
            rollbacks: Vec::new(),
            tag,
            change_count: None,
            changes: None,
            schedule: schedule::schedule_of(track, record, status, self.now),
            plan: None,
            cancelled_at: record.cancelled_at,
            created_by: Some(record.created_by.clone()),
            created_at: Some(record.created_at),
            updated_at: Some(record.updated_at),
        })
    }

    /// The release a tag made outside Fabro is.
    fn unrecorded(&self, track: &ReleaseTrack, tag: &TrackTag) -> Release {
        let publication = self.publication(&tag.tag);
        Release {
            id: tag.tag.clone(),
            recorded: false,
            revision: None,
            project_id: track.project_id.clone(),
            track_id: track.id.clone(),
            name: None,
            version: tag.version.to_string(),
            tag: tag.tag.clone(),
            prerelease: track.is_prerelease(),
            target_date: None,
            status: if self.is_deployed(track, &tag.tag) {
                ReleaseStatus::Deployed
            } else {
                ReleaseStatus::Published
            },
            run: None,
            pull_request: None,
            base_tag: self.base_of(track, &tag.version),
            head_sha: publication
                .as_ref()
                .map(|publication| publication.commit.clone()),
            publication,
            promoted_from: None,
            promoted_to: Vec::new(),
            can_promote_to: Vec::new(),
            candidate: None,
            deployments: ReleaseDeployments::default(),
            landing: None,
            divergence: None,
            rollbacks: Vec::new(),
            change_count: None,
            changes: None,
            schedule: None,
            plan: None,
            cancelled_at: None,
            created_by: None,
            created_at: None,
            updated_at: None,
        }
    }

    fn publication(&self, tag: &str) -> Option<ReleasePublication> {
        let commit = self.facts.commit(tag)?.to_string();
        let release = self.facts.releases.get(tag);
        Some(ReleasePublication {
            commit,
            url: release.map(|release| release.html_url.clone()),
            published_at: release.and_then(|release| release.published_at),
            notes: release
                .and_then(|release| release.body.clone())
                .filter(|notes| !notes.trim().is_empty()),
        })
    }

    /// The project's releases on `track`, or on all of them: the ones that
    /// are not out yet by target date and then version, and after them the
    /// history by version, newest first.
    fn releases(&self, track: Option<&ReleaseTrack>) -> Result<Vec<Release>, ApiError> {
        let on_track = |id: &ReleaseTrackId| track.is_none_or(|track| track.id == *id);
        let mut releases = Vec::new();
        let mut recorded_tags = HashSet::new();
        for record in &self.records {
            recorded_tags.insert(self.tag_of(record)?);
            if on_track(&record.track_id) {
                releases.push(self.recorded(record)?);
            }
        }
        for track in self.tracks.iter().filter(|track| on_track(&track.id)) {
            for tag in self.tags_of(track) {
                if !recorded_tags.contains(&tag.tag) {
                    releases.push(self.unrecorded(track, &tag));
                }
            }
        }
        let mut keyed = releases
            .into_iter()
            .map(|release| {
                let version = self
                    .track(Some(release.track_id.as_str()))?
                    .parse_version(&release.version)
                    .ok();
                Ok((version, release))
            })
            .collect::<Result<Vec<_>, ApiError>>()?;
        keyed.sort_by(|(a_version, a), (b_version, b)| {
            let closed = |release: &Release| {
                release.status.is_published() || release.status == ReleaseStatus::Cancelled
            };
            closed(a).cmp(&closed(b)).then_with(|| {
                if closed(a) {
                    b_version.cmp(a_version)
                } else {
                    (a.target_date.is_none(), a.target_date, a_version).cmp(&(
                        b.target_date.is_none(),
                        b.target_date,
                        b_version,
                    ))
                }
            })
        });
        Ok(keyed.into_iter().map(|(_, release)| release).collect())
    }

    /// One page of the project's releases, and how many there are.
    pub(in crate::server) async fn page(
        &self,
        track: Option<&ReleaseTrack>,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<Release>, usize), ApiError> {
        let releases = self.releases(track)?;
        let total = releases.len();
        let counts = self
            .reader
            .state
            .release_store()
            .change_counts(&self.project().id)
            .await?;
        let mut page = Vec::new();
        for mut release in releases.into_iter().skip(offset).take(limit) {
            if release.status.is_published() {
                release.change_count = counts.get(&release.tag).copied();
            }
            if let Some(publication) = &mut release.publication {
                publication.notes = None;
            }
            self.add_run_detail(&mut release).await?;
            self.add_life(&mut release).await?;
            page.push(release);
        }
        Ok((page, total))
    }

    /// The tags that follow no track's convention and are no recorded
    /// release's, in descending order of their names.
    pub(in crate::server) fn untracked_tags(&self) -> Result<Vec<UntrackedTag>, ApiError> {
        let recorded = self
            .records
            .iter()
            .map(|record| self.tag_of(record))
            .collect::<Result<HashSet<_>, _>>()?;
        let mut tags = self
            .facts
            .tags
            .tags
            .iter()
            .filter(|tag| {
                !recorded.contains(&tag.name)
                    && classify_tag(&self.tracks, &tag.name) == TagOwner::Untracked
            })
            .map(|tag| UntrackedTag {
                name:   tag.name.clone(),
                commit: tag.commit.clone(),
            })
            .collect::<Vec<_>>();
        tags.sort_by(|a, b| b.name.cmp(&a.name));
        Ok(tags)
    }

    /// The release `reference` names, with its changes and its plan.
    pub(in crate::server) async fn release(&self, reference: &str) -> Result<Release, ApiError> {
        let record = self.record(reference);
        let mut release = match record {
            Some(record) => self.recorded(record)?,
            None => self
                .tracks
                .iter()
                .find_map(|track| {
                    let tag = self
                        .tags_of(track)
                        .into_iter()
                        .find(|tag| tag.tag == reference)?;
                    Some(self.unrecorded(track, &tag))
                })
                .ok_or_else(|| release_not_found(reference))?,
        };
        self.add_run_detail(&mut release).await?;
        self.add_life(&mut release).await?;
        self.add_changes(&mut release).await?;
        let track = self.track(Some(release.track_id.as_str()))?;
        release.divergence = self.divergence(track, false).await;
        if let Some(record) = record {
            release.plan = Some(self.plan(record, &release).await?);
        }
        Ok(release)
    }

    /// Add where the release runs, which releases it came from and led to, and
    /// its rollbacks.
    async fn add_life(&self, release: &mut Release) -> Result<(), ApiError> {
        release.deployments = self.deployments_of(&release.tag);
        let track = self.track(Some(release.track_id.as_str()))?;
        promotion::add_promotion(self, track, release);
        self.add_rollbacks(release).await
    }

    /// Every deployment of the release `reference` names.
    pub(in crate::server) fn release_deployments(
        &self,
        reference: &str,
    ) -> Result<ReleaseDeployments, ApiError> {
        let tag = match self.record(reference) {
            Some(record) => self.tag_of(record)?,
            None if self.owner_of_tag(reference).is_some() && self.tag_exists(reference) => {
                reference.to_string()
            }
            None => return Err(release_not_found(reference)),
        };
        Ok(self.deployment_history(&tag))
    }

    /// The stage an active release run is at, or why the run of a failed
    /// release ended.
    async fn add_run_detail(&self, release: &mut Release) -> Result<(), ApiError> {
        let failed = release.status == ReleaseStatus::Failed;
        let Some(run) = &mut release.run else {
            return Ok(());
        };
        // One that did not merge as it was approved says so already.
        if run.failure.is_some() || (!run.status.is_active() && !failed) {
            return Ok(());
        }
        let projection = self
            .reader
            .state
            .stores
            .run_summaries
            .load_petri_projection(&run.id)
            .await
            .map_err(|err| run_store_error(&err))?;
        if failed {
            run.failure = Some(
                projection
                    .and_then(|projection| {
                        let failure = projection.conclusion.as_ref()?.failure.as_ref()?;
                        Some(failure.detail.message.clone())
                    })
                    .filter(|message| !message.trim().is_empty())
                    .unwrap_or_else(|| {
                        format!("the run ended and tag {} does not exist", release.tag)
                    }),
            );
            return Ok(());
        }
        run.stage = projection.and_then(|projection| {
            let (id, _) = projection
                .iter_stages()
                .filter(|(id, stage)| {
                    !projection.is_boundary_stage(id.node_id())
                        && !stage.effective_state().is_terminal()
                })
                .last()?;
            Some(ReleaseRunStage {
                id:    id.to_string(),
                label: usage::stage_display_name(projection.spec().graph(), id.node_id()),
            })
        });
        Ok(())
    }

    /// The changes of a release that was cut or published. Their absence is
    /// no reason not to serve the release, so a failure leaves them out.
    async fn add_changes(&self, release: &mut Release) -> Result<(), ApiError> {
        let Some((changes, truncated)) = self.changes_of(release, true).await? else {
            return Ok(());
        };
        release.change_count = u32::try_from(changes.len()).ok();
        release.changes = Some(ReleaseChangeList {
            data: self.with_runs(changes).await?,
            truncated,
        });
        Ok(())
    }

    /// The changes of a release that was cut or published, and whether the
    /// oldest are missing. `None` when they are not known: only the stored
    /// ones are, unless `read` lets them be worked out from GitHub.
    async fn changes_of(
        &self,
        release: &Release,
        read: bool,
    ) -> Result<Option<(Vec<RecordedChange>, bool)>, ApiError> {
        let Some(head) = release.head_sha.clone() else {
            return Ok(None);
        };
        // A base tag can be gone; the release then has no known start.
        let base = match &release.base_tag {
            Some(tag) => match self.facts.commit(tag) {
                Some(commit) => Some(commit.to_string()),
                None => return Ok(None),
            },
            None => None,
        };
        let published = release.publication.is_some();
        let store = self.reader.state.release_store();
        let project = &self.project().id;
        let stored = if published {
            store
                .changes(project, &release.tag)
                .await?
                .filter(|stored| stored.head_sha == head && stored.base_sha == base)
        } else {
            None
        };
        if let Some(stored) = stored {
            return Ok(Some((stored.changes, stored.truncated)));
        }
        if !read {
            return Ok(None);
        }
        let computed = match self.reader.changes(base.as_deref(), &head).await {
            Ok(computed) => computed,
            Err(err) => {
                tracing::warn!(
                    error = %collect(&err),
                    project = %project,
                    tag = %release.tag,
                    "Working out the changes of a release failed"
                );
                return Ok(None);
            }
        };
        if published && computed.complete {
            let stored = StoredChanges {
                head_sha:  head,
                base_sha:  base,
                changes:   computed.list.clone(),
                truncated: computed.truncated,
            };
            if let Err(err) = store
                .put_changes(project, &release.tag, &stored, Utc::now())
                .await
            {
                tracing::warn!(
                    error = %collect(&err),
                    project = %project,
                    tag = %release.tag,
                    "Storing the changes of a release failed"
                );
            }
        }
        Ok(Some((computed.list.clone(), computed.truncated)))
    }

    /// `changes` with the Fabro runs that opened their pull requests, found
    /// in one query.
    async fn with_runs(
        &self,
        changes: Vec<RecordedChange>,
    ) -> Result<Vec<ReleaseChange>, ApiError> {
        let GitHubReader { owner, repo, .. } = &self.reader.github;
        let numbers = changes
            .iter()
            .filter_map(|change| change.pull_request)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let runs = self
            .reader
            .state
            .stores
            .run_summaries
            .runs_by_pull_request(owner, repo, &numbers)
            .await
            .map_err(|err| run_store_error(&err))?;
        Ok(changes
            .into_iter()
            .map(|change| ReleaseChange {
                run:          change
                    .pull_request
                    .and_then(|number| runs.get(&number))
                    .map(|run| ReleaseChangeRun {
                        id:              run.id,
                        title:           run.title.clone(),
                        workflow:        run.workflow.clone(),
                        cost_usd_micros: run.cost_usd_micros,
                    }),
                pull_request: change.pull_request.map(|number| ReleaseChangePullRequest {
                    number,
                    url: PullRequestLink {
                        owner: owner.clone(),
                        repo: repo.clone(),
                        number,
                    }
                    .html_url(),
                }),
                commit:       change.commit,
                title:        change.title,
                author:       change.author,
                committed_at: change.committed_at,
            })
            .collect())
    }

    /// The changes on `track`'s branch that are in none of its releases, or
    /// `None` when the branch has no commit.
    async fn unreleased_changes(
        &self,
        track: &ReleaseTrack,
    ) -> Result<Option<Arc<Changes>>, ApiError> {
        let branch = track.branch_or(&self.project().default_branch);
        let Some(head) = self.reader.head(branch, false).await? else {
            return Ok(None);
        };
        let base = self
            .tags_of(track)
            .pop()
            .and_then(|tag| self.facts.commit(&tag.tag).map(str::to_string));
        self.reader
            .changes(base.as_deref(), &head)
            .await
            .map(Some)
            .map_err(|err| github_error(&err))
    }

    /// What is on `track`'s branch and in none of its releases.
    pub(in crate::server) async fn unreleased(
        &self,
        track: &ReleaseTrack,
        refresh: bool,
    ) -> Result<UnreleasedChanges, ApiError> {
        let branch = track.branch_or(&self.project().default_branch);
        let head = self.reader.head(branch, refresh).await?;
        let base_tag = self.tags_of(track).pop().map(|tag| tag.tag);
        let base_commit = base_tag
            .as_ref()
            .and_then(|tag| self.facts.commit(tag))
            .map(str::to_string);
        let changes = match &head {
            Some(head) => {
                let computed = self
                    .reader
                    .changes(base_commit.as_deref(), head)
                    .await
                    .map_err(|err| github_error(&err))?;
                ReleaseChangeList {
                    data:      self.with_runs(computed.list.clone()).await?,
                    truncated: computed.truncated,
                }
            }
            None => ReleaseChangeList {
                data:      Vec::new(),
                truncated: false,
            },
        };
        Ok(UnreleasedChanges {
            branch: branch.to_string(),
            base_tag,
            base_commit,
            head_commit: head,
            suggested_version: self.suggested_version(track),
            candidate: self.next_candidate(track),
            changes,
            divergence: self.divergence(track, refresh).await,
            track: track.clone(),
        })
    }

    /// Refuse to change what a release is while its run is active, or once
    /// it is published.
    pub(in crate::server) fn require_open(&self, record: &ReleaseRecord) -> Result<(), ApiError> {
        if self.is_published(record)? {
            return Err(release_published(record));
        }
        require_no_active_run(record, self.run_of(record))
    }

    pub(in crate::server) fn is_published(&self, record: &ReleaseRecord) -> Result<bool, ApiError> {
        Ok(self.tag_exists(&self.tag_of(record)?))
    }
}

pub(in crate::server) fn release_published(record: &ReleaseRecord) -> ApiError {
    ApiError::with_code(
        StatusCode::CONFLICT,
        format!("release {} is published", record.version),
        "release_published",
    )
}

/// The tag of a recorded release: the one its cut pinned, or the one a cut
/// would.
pub(in crate::server) fn release_tag(
    tracks: &[ReleaseTrack],
    record: &ReleaseRecord,
) -> Result<String, ApiError> {
    match &record.cut {
        Some(cut) => Ok(cut.tag_name.clone()),
        None => Ok(find_track(tracks, Some(record.track_id.as_str()))?.tag_of(&record.version)),
    }
}

/// The track and the version of a tag that is a release's: of the record whose
/// tag it is, which can be from before the track's prefix was changed, else
/// of the track whose convention it follows.
fn owner_of_tag<'t>(
    tracks: &'t [ReleaseTrack],
    records: &[ReleaseRecord],
    tag: &str,
) -> Option<(&'t ReleaseTrack, ReleaseVersion)> {
    let record = records
        .iter()
        .find(|record| release_tag(tracks, record).is_ok_and(|of| of == tag));
    if let Some(record) = record {
        let track = tracks.iter().find(|track| track.id == record.track_id)?;
        return Some((track, track.parse_version(&record.version).ok()?));
    }
    match classify_tag(tracks, tag) {
        TagOwner::Track(track, version) => Some((track, version)),
        TagOwner::Untracked => None,
    }
}

/// The track `id` names, or the default one.
pub(in crate::server) fn find_track<'t>(
    tracks: &'t [ReleaseTrack],
    id: Option<&str>,
) -> Result<&'t ReleaseTrack, ApiError> {
    tracks
        .iter()
        .find(|track| id.map_or(track.is_default, |id| track.id.as_str() == id))
        .ok_or_else(|| track_not_found(id.unwrap_or("default")))
}

fn track_not_found(id: &str) -> ApiError {
    ApiError::with_code(
        StatusCode::NOT_FOUND,
        format!("release track not found: {id}"),
        "release_track_not_found",
    )
}

fn release_cancelled(record: &ReleaseRecord) -> ApiError {
    ApiError::with_code(
        StatusCode::CONFLICT,
        format!(
            "release {} is cancelled; restore it to cut it",
            record.version
        ),
        "release_cancelled",
    )
}

pub(in crate::server) fn release_not_found(reference: &str) -> ApiError {
    ApiError::with_code(
        StatusCode::NOT_FOUND,
        format!("release not found: {reference}"),
        "release_not_found",
    )
}

pub(in crate::server) fn tag_exists_error(tag: &str) -> ApiError {
    ApiError::with_code(
        StatusCode::CONFLICT,
        format!("tag {tag} already exists on GitHub; a published tag is never moved"),
        "tag_exists",
    )
}

fn run_store_error(err: &fabro_store::Error) -> ApiError {
    tracing::error!(error = %collect(err), "Reading the runs of releases failed");
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "the runs of the releases could not be read",
    )
}

/// The run of each cut release, by the id its cut recorded.
async fn cut_runs(
    state: &AppState,
    records: &[ReleaseRecord],
) -> Result<HashMap<RunId, Run>, ApiError> {
    let cuts = records
        .iter()
        .filter_map(|record| Some(record.cut.as_ref()?.run_id));
    follow_runs(state, cuts).await
}

/// The runs `ids`, by those ids. A run that was retried stands for its
/// retry; a deleted one is missing.
async fn follow_runs(
    state: &AppState,
    ids: impl IntoIterator<Item = RunId>,
) -> Result<HashMap<RunId, Run>, ApiError> {
    let now = Utc::now();
    // The run each one is at, followed one retry a round.
    let mut at = ids
        .into_iter()
        .map(|id| (id, id))
        .collect::<HashMap<_, _>>();
    let mut runs = HashMap::new();
    for _ in 0..MAX_RETRIES_FOLLOWED {
        let wanted = at.values().copied().collect::<Vec<_>>();
        if wanted.is_empty() {
            break;
        }
        let found = state
            .stores
            .run_summaries
            .get_many(&wanted, now)
            .await
            .map_err(|err| run_store_error(&err))?
            .into_iter()
            .map(|run| (run.id, run))
            .collect::<HashMap<_, _>>();
        at.retain(|cut, current| {
            let Some(run) = found.get(current) else {
                return false;
            };
            runs.insert(*cut, run.clone());
            match run.superseded_by {
                Some(retry) => {
                    *current = retry;
                    true
                }
                None => false,
            }
        });
    }
    Ok(runs)
}

/// A release's run, without what only its projection has.
fn release_run(run: &Run) -> ReleaseRun {
    ReleaseRun {
        id:           run.id,
        title:        run.title.clone(),
        status:       run.lifecycle.status,
        stage:        None,
        question:     run.current_question.clone(),
        failure:      None,
        created_at:   run.timestamps.created_at,
        completed_at: run.timestamps.completed_at,
    }
}

fn require_no_active_run(record: &ReleaseRecord, run: Option<&Run>) -> Result<(), ApiError> {
    match run {
        Some(run) if run.lifecycle.status.is_active() => Err(ApiError::with_code(
            StatusCode::CONFLICT,
            format!(
                "release {} has a run in progress: {}. Cancel the run first.",
                record.version, run.id
            ),
            "release_run_active",
        )),
        _ => Ok(()),
    }
}

/// Refuse when the record's run is active. Reads no GitHub.
pub(in crate::server) async fn require_idle(
    state: &AppState,
    record: &ReleaseRecord,
) -> Result<(), ApiError> {
    let runs = cut_runs(state, std::slice::from_ref(record)).await?;
    let run = record.cut.as_ref().and_then(|cut| runs.get(&cut.run_id));
    require_no_active_run(record, run)
}

/// Refuse when one of `records`, the releases of `track`, is being cut.
pub(in crate::server) async fn require_track_idle(
    state: &AppState,
    track: &ReleaseTrackId,
    records: &[ReleaseRecord],
) -> Result<(), ApiError> {
    let runs = cut_runs(state, records).await?;
    if runs.values().any(|run| run.lifecycle.status.is_active()) {
        return Err(ReleaseStoreError::TrackInUse {
            id:     track.clone(),
            reason: "a release of it is being cut",
        }
        .into());
    }
    Ok(())
}

/// Hold a release's record while something is decided from it, so that two
/// cuts of one release start one run.
pub(in crate::server) async fn hold<'a>(
    state: &'a AppState,
    id: &ReleaseId,
) -> fabro_store::KeyedMutexGuard<'a, ReleaseId> {
    state.releases.records.lock(id.clone()).await
}

// -- Cutting ----------------------------------------------------------------

/// The commit a release is cut from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::server) enum CutSource {
    /// The head of the branch, unless the track promotes from another one:
    /// then it is the candidate of an earlier cut, or a refusal.
    Track,
    /// The head of the branch, on a track that promotes too.
    Branch,
    /// The published release with this tag.
    Candidate(String),
    /// `Track`, but the newest candidate where the track promotes: what a
    /// cut on a date takes.
    NewestCandidate,
}

/// How a release is cut.
pub(in crate::server) struct CutRequest {
    pub(in crate::server) source:   CutSource,
    /// The tag the release follows, when it is not the one before it on its
    /// track.
    pub(in crate::server) base_tag: Option<String>,
    /// The run's `fabro.trigger` label.
    pub(in crate::server) trigger:  &'static str,
}

/// Cut the recorded release `id`: pin the head of its track's branch, or the
/// commit of the release it is promoted from, and start the track's workflow
/// on that commit. The caller holds the record.
///
/// `Err` is a refusal, as an answer to the caller. `actor` is who cuts it;
/// whether they may was asked before.
pub(in crate::server) async fn cut(
    state: Arc<AppState>,
    project: &Project,
    id: &ReleaseId,
    request: CutRequest,
    actor: Principal,
    headers: HeaderMap,
) -> Result<ReleaseRecord, Response> {
    let refuse = IntoResponse::into_response;
    let plan = plan_cut(&state, project, id, request.base_tag, &request.source)
        .await
        .map_err(refuse)?;
    let launch = ProjectLaunch {
        workflow: plan.track.workflow.clone(),
        inputs:   plan.inputs(),
        goal:     None,
        title:    Some(format!("Release {}", plan.tag)),
        branch:   Some(plan.branch.clone()),
        sha:      Some(plan.head.clone()),
        trigger:  request.trigger,
    };
    // A cut on its date (by the engine) acts for whoever planned the
    // release; anyone else's cut acts for them.
    let acting_user = match &actor {
        Principal::System { .. } => ActingUserChange::Set {
            user: acting_user::release_planner(&plan.record.created_by),
        },
        _ => acting_user::start_change(&state, &actor).await,
    };
    let (run_id, response) = projects::launch_project_run(
        Arc::clone(&state),
        project,
        launch,
        actor,
        acting_user,
        headers,
    )
    .await;
    let Some(run_id) = run_id else {
        return Err(response);
    };
    let record = state
        .release_store()
        .record_cut(
            &project.id,
            id,
            &plan.record.revision,
            ReleaseCut {
                run_id,
                tag_name: plan.tag.clone(),
                base_tag: plan.base_tag.clone(),
                head_sha: plan.head.clone(),
                promoted_from: plan.promoted_from.clone(),
                branch: plan.track.branch.clone(),
            },
            Utc::now(),
        )
        .await
        .map_err(|err| {
            tracing::error!(
                error = %collect(&err),
                project = %project.id,
                release = %id,
                %run_id,
                "A release run was started and could not be recorded"
            );
            refuse(ApiError::from(err))
        })?;
    tracing::info!(
        project = %project.id,
        release = %id,
        tag = %plan.tag,
        %run_id,
        "Release cut"
    );
    Ok(record)
}

/// What a cut pins.
struct CutPlan {
    record:        ReleaseRecord,
    track:         ReleaseTrack,
    tag:           String,
    branch:        String,
    head:          String,
    base_tag:      Option<String>,
    /// The tag of the release it is promoted from.
    promoted_from: Option<String>,
    /// The workflow's `planned_items`.
    items:         String,
}

impl CutPlan {
    /// The inputs of the release workflow. A workflow's inputs are text.
    fn inputs(&self) -> serde_json::Map<String, Value> {
        let text = |value: &str| Value::String(value.to_string());
        serde_json::Map::from_iter([
            ("version".to_string(), text(&self.record.version)),
            ("tag".to_string(), text(&self.tag)),
            (
                "base_tag".to_string(),
                text(self.base_tag.as_deref().unwrap_or_default()),
            ),
            ("head_sha".to_string(), text(&self.head)),
            ("branch".to_string(), text(&self.branch)),
            ("track".to_string(), text(self.track.id.as_str())),
            (
                "prerelease".to_string(),
                text(if self.track.is_prerelease() {
                    "true"
                } else {
                    "false"
                }),
            ),
            ("planned_items".to_string(), text(&self.items)),
        ])
    }
}

/// Check that a release can be cut and work out what the cut pins. The tags
/// and the branch head are read from GitHub now, and not from the cache.
async fn plan_cut(
    state: &AppState,
    project: &Project,
    id: &ReleaseId,
    base_tag: Option<String>,
    source: &CutSource,
) -> Result<CutPlan, ApiError> {
    let record = state
        .release_store()
        .get(&project.id, id)
        .await?
        .ok_or_else(|| release_not_found(id.as_str()))?;
    if record.cancelled_at.is_some() {
        return Err(release_cancelled(&record));
    }
    require_idle(state, &record).await?;

    let board = Board::load(state, project, true).await?;
    let track = board.track_of(&record)?.clone();
    let version = track
        .parse_version(&record.version)
        .map_err(|err| invalid_version(&err))?;
    let tag = track.tag_of(&record.version);
    // The tag an earlier cut pinned can differ, when the track's prefix was
    // changed after it.
    for tag in [&tag, &board.tag_of(&record)?] {
        if board.tag_exists(tag) {
            return Err(tag_exists_error(tag));
        }
    }
    let base_tag = match base_tag.map(|tag| tag.trim().to_string()) {
        Some(base) if !base.is_empty() => {
            if !board.tag_exists(&base) {
                return Err(ApiError::with_code(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("base tag {base} does not exist on GitHub"),
                    "base_tag_not_found",
                ));
            }
            Some(base)
        }
        _ => board.base_of(&track, &version),
    };
    let candidate = board.candidate_for(&track, &record, &version, source)?;
    require_workflow(state, project, &track.workflow).await?;
    let branch = track.branch_or(&project.default_branch).to_string();
    let (promoted_from, head) = if let Some((tag, commit)) = candidate {
        (Some(tag), commit)
    } else {
        let head = board.reader.head(&branch, true).await?.ok_or_else(|| {
            ApiError::with_code(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "{} has no commit on branch {branch} to release",
                    project.repository
                ),
                "branch_not_found",
            )
        })?;
        (None, head)
    };
    let items = board.planned_items_input(&record, &track).await;
    Ok(CutPlan {
        record,
        track,
        tag,
        branch,
        head,
        base_tag,
        promoted_from,
        items,
    })
}

/// Refuse when the repository has no workflow `slug`. A cached catalog that
/// lacks it is read again: it may just have been added.
async fn require_workflow(state: &AppState, project: &Project, slug: &str) -> Result<(), ApiError> {
    for refresh in [false, true] {
        let catalog = projects::load_catalog(state, project, refresh).await?;
        if catalog
            .workflows
            .iter()
            .any(|workflow| workflow.slug == slug)
        {
            return Ok(());
        }
    }
    Err(ApiError::with_code(
        StatusCode::NOT_FOUND,
        format!(
            "{} has no workflow {slug} on its default branch {}. Add one by running \
             `fabro repo init --pack sdlc` in the repository and merging the result.",
            project.repository, project.default_branch
        ),
        "workflow_not_found",
    ))
}

pub(in crate::server) fn invalid_version(err: &fabro_release::ReleaseValidationError) -> ApiError {
    ApiError::with_code(
        StatusCode::UNPROCESSABLE_ENTITY,
        err.to_string(),
        "invalid_version",
    )
}

impl From<ReleaseStoreError> for ApiError {
    fn from(err: ReleaseStoreError) -> Self {
        match err {
            ReleaseStoreError::ProjectNotFound { id } => {
                Self::not_found(format!("project not found: {id}"))
            }
            ReleaseStoreError::TrackNotFound { id } => track_not_found(id.as_str()),
            ReleaseStoreError::NotFound { id } => release_not_found(id.as_str()),
            err @ ReleaseStoreError::VersionTaken { .. } => {
                Self::with_code(StatusCode::CONFLICT, err.to_string(), "release_exists")
            }
            err @ ReleaseStoreError::TrackTaken { .. } => Self::with_code(
                StatusCode::CONFLICT,
                err.to_string(),
                "release_track_exists",
            ),
            err @ ReleaseStoreError::SuffixTaken { .. } => Self::with_code(
                StatusCode::CONFLICT,
                err.to_string(),
                "release_suffix_taken",
            ),
            err @ ReleaseStoreError::TrackIsDefault { .. } => Self::with_code(
                StatusCode::CONFLICT,
                err.to_string(),
                "release_track_default",
            ),
            err @ ReleaseStoreError::TrackInUse { .. } => Self::with_code(
                StatusCode::CONFLICT,
                err.to_string(),
                "release_track_in_use",
            ),
            ReleaseStoreError::StaleTrackRevision { id, .. } => Self::new(
                StatusCode::CONFLICT,
                format!("release track revision is stale: {id}"),
            ),
            ReleaseStoreError::StaleRevision { id, .. } => Self::new(
                StatusCode::CONFLICT,
                format!("release revision is stale: {id}"),
            ),
            ReleaseStoreError::Validation { source } => match source {
                source @ fabro_release::ReleaseValidationError::InvalidVersion { .. } => {
                    invalid_version(&source)
                }
                source => Self::new(StatusCode::UNPROCESSABLE_ENTITY, source.to_string()),
            },
            err => {
                tracing::error!(error = %collect(&err), "Release store operation failed");
                Self::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "release store operation failed",
                )
            }
        }
    }
}
