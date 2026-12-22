//! Releases cut from an integration branch, and how they land on the default
//! branch.
//!
//! A track whose `branch` is not the project's default branch cuts from that
//! standing branch (D12). Once such a release is published and settled, the
//! round opens a pull request from the released commit to the default branch,
//! through the pull request calls the rest of the platform uses, and watches
//! it as it watches a release pull request. After it merges, the round brings
//! the integration branch level: a fast-forward when the merge kept the
//! released commit and nothing merged into the integration branch since, else
//! a merge of the default branch into it. When it is level the release has
//! landed and is not looked at again.
//!
//! The pull request is the server's, not the release run's: in the release
//! pull request mode the run has ended before the release is published, and
//! one place serves both modes.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeDelta, Utc};
use fabro_github::publishing::{FastForward, MergeOutcome, ProposedChange, ReleasePublisher};
use fabro_project::{Project, ProjectId};
use fabro_release::{
    BranchDivergence, Landed, LandingPullRequest, LevelFacts, LevelMethod, PullRequestState,
    ReleaseId, ReleaseLanding, ReleaseLandingState, ReleaseLevel, ReleasePullRequest,
    ReleaseRecord, ReleaseTrack, landing_branch, level_method,
};
use fabro_types::is_valid_git_branch_name;
use serde_json::json;

use super::publish::Problem;
use super::{Board, CachedReader, collect, github_error, hold};
use crate::server::{ApiError, AppState, StatusCode};

/// How long until a landing pull request that is open is looked at again. A
/// push to the repository has it looked at at once, where webhooks arrive.
const LAND_AGAIN_AFTER: TimeDelta = TimeDelta::minutes(5);
/// How long until a landing that failed is tried again.
const TRY_AGAIN_AFTER: TimeDelta = TimeDelta::minutes(10);
/// How long until one that needs a person is looked at again.
const ASK_AGAIN_AFTER: TimeDelta = TimeDelta::hours(1);

/// Why landings did not go on, the last time they were tried. Lost in a
/// restart, which costs a try.
#[derive(Debug, Default)]
pub(in crate::server) struct Landings {
    problems: Mutex<HashMap<ReleaseId, LandingProblem>>,
    /// When each release is looked at again for its landing. Apart from the
    /// schedule's put-offs, which are about cutting and publishing.
    later:    Mutex<HashMap<ReleaseId, DateTime<Utc>>>,
}

#[derive(Debug, Clone)]
struct LandingProblem {
    /// Set once the landing merged and bringing the branch level failed.
    level:   Option<LevelMethod>,
    problem: Problem,
}

impl Landings {
    fn of(&self, id: &ReleaseId) -> Option<LandingProblem> {
        self.problems
            .lock()
            .expect("landing problems lock")
            .get(id)
            .cloned()
    }

    fn put_off(&self, id: &ReleaseId, until: DateTime<Utc>) {
        self.later
            .lock()
            .expect("landing schedule lock")
            .insert(id.clone(), until);
    }

    fn is_put_off(&self, id: &ReleaseId, now: DateTime<Utc>) -> bool {
        let mut later = self.later.lock().expect("landing schedule lock");
        later.retain(|_, until| *until > now);
        later.contains_key(id)
    }

    /// Look at `ids` in the next round, whatever was found before.
    pub(super) fn look_now<'r>(&self, ids: impl IntoIterator<Item = &'r ReleaseId>) {
        let mut later = self.later.lock().expect("landing schedule lock");
        for id in ids {
            later.remove(id);
        }
    }

    fn set(&self, id: &ReleaseId, problem: Option<LandingProblem>) {
        let mut problems = self.problems.lock().expect("landing problems lock");
        match problem {
            Some(problem) => {
                problems.insert(id.clone(), problem);
            }
            None => {
                problems.remove(id);
            }
        }
    }
}

// -- The branch of a track --------------------------------------------------

/// A branch name a track may cut from: a valid Git branch that is not one of
/// Fabro's own.
pub(in crate::server) fn require_valid_branch(branch: &str) -> Result<(), ApiError> {
    if is_valid_git_branch_name(branch) && !branch.starts_with("fabro/") {
        return Ok(());
    }
    Err(ApiError::with_code(
        StatusCode::UNPROCESSABLE_ENTITY,
        format!(
            "{branch} cannot be an integration branch: it must be a valid branch name, and \
             branches under fabro/ are Fabro's own"
        ),
        "invalid_branch",
    ))
}

/// Create `branch` from the head of the default branch when the repository
/// does not have it. One that exists is left where it is.
pub(in crate::server) async fn create_integration_branch(
    state: &AppState,
    project: &Project,
    branch: &str,
) -> Result<(), ApiError> {
    let reader = CachedReader::new(state, project).await?;
    let not_created = |err: anyhow::Error| {
        tracing::warn!(
            error = %format!("{err:#}"),
            project = %project.id,
            %branch,
            "An integration branch could not be created"
        );
        ApiError::with_code(
            StatusCode::BAD_GATEWAY,
            format!("branch {branch} could not be created on GitHub: {err:#}"),
            "integration_branch_not_created",
        )
    };
    let token = reader.github.write_token().await.map_err(not_created)?;
    let publisher = reader.github.publisher(&token);
    if publisher
        .branch_commit(branch)
        .await
        .map_err(not_created)?
        .is_some()
    {
        return Ok(());
    }
    let default = &project.default_branch;
    let head = publisher
        .branch_commit(default)
        .await
        .map_err(not_created)?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "{} has no commit on its default branch {default} to start {branch} from",
                    project.repository
                ),
                "branch_not_found",
            )
        })?;
    publisher
        .create_branch(branch, &head)
        .await
        .map_err(not_created)?;
    state.releases.forget(&project.repository);
    tracing::info!(project = %project.id, %branch, commit = %head, "Integration branch created");
    Ok(())
}

/// Refuse to stop cutting `track` from its integration branch while that
/// branch has commits the default branch does not: they would be left behind.
pub(in crate::server) async fn require_level(
    state: &AppState,
    project: &Project,
    track: &ReleaseTrack,
) -> Result<(), ApiError> {
    let Some(branch) = &track.branch else {
        return Ok(());
    };
    let reader = CachedReader::new(state, project).await?;
    let divergence = reader
        .divergence(&project.default_branch, branch, true)
        .await?;
    if divergence.ahead_by == 0 {
        return Ok(());
    }
    Err(ApiError::with_code(
        StatusCode::CONFLICT,
        format!(
            "{branch} has {} commits that {} does not. Land them before the track stops cutting \
             from {branch}, or they are left behind.",
            divergence.ahead_by, project.default_branch
        ),
        "integration_branch_not_level",
    ))
}

impl CachedReader<'_> {
    /// How far `branch` and `default` have moved apart, from their heads. The
    /// count between two commits is kept, since it cannot change.
    pub(super) async fn divergence(
        &self,
        default: &str,
        branch: &str,
        refresh: bool,
    ) -> Result<BranchDivergence, ApiError> {
        let mut divergence = BranchDivergence {
            branch:         branch.to_string(),
            default_branch: default.to_string(),
            exists:         false,
            ahead_by:       0,
            behind_by:      0,
        };
        let (Some(base), Some(head)) = (
            self.head(default, refresh).await?,
            self.head(branch, refresh).await?,
        ) else {
            divergence.exists = self.head(branch, false).await?.is_some();
            return Ok(divergence);
        };
        divergence.exists = true;
        let key = (base.clone(), head.clone());
        let cached = self
            .cache()
            .with(self.repository(), |entry| entry.counts.get(&key).copied());
        let counts = if let Some(counts) = cached {
            counts
        } else {
            let counts = self
                .github
                .compare_counts(&base, &head)
                .await
                .map_err(|err| github_error(&err))?;
            self.cache().with(self.repository(), |entry| {
                if entry.counts.len() >= super::MAX_COUNTS {
                    entry.counts.clear();
                }
                entry.counts.insert(key, counts);
            });
            counts
        };
        divergence.ahead_by = counts.ahead_by;
        divergence.behind_by = counts.behind_by;
        Ok(divergence)
    }
}

// -- What a release's landing is --------------------------------------------

/// The integration branch `record` was cut from, or `None` when it was cut
/// from the default branch or not yet.
pub(super) fn integration_branch_of(record: &ReleaseRecord) -> Option<&str> {
    record.cut.as_ref()?.branch.as_deref()
}

impl Board<'_> {
    /// How `record`, a published release, reaches the default branch, when
    /// it was cut from an integration branch.
    pub(super) fn landing_of(&self, record: &ReleaseRecord) -> Option<ReleaseLanding> {
        let branch = integration_branch_of(record)?.to_string();
        let tag = self.tag_of(record).ok()?;
        self.facts.commit(&tag)?;
        let into = self.project().default_branch.clone();
        let mut landing = ReleaseLanding {
            branch,
            into,
            state: ReleaseLandingState::NotOpened,
            pull_request: None,
            level: None,
            problem: None,
        };
        if let Some(landed) = record.landed {
            landing.state = ReleaseLandingState::Landed;
            landing.level = Some(ReleaseLevel {
                method:  landed.method,
                problem: None,
            });
            // Landed means merged; it is not read again.
            landing.pull_request = record.landing.as_ref().map(|opened| ReleasePullRequest {
                number:  opened.number,
                url:     opened.url.clone(),
                state:   PullRequestState::Merged,
                problem: None,
            });
            return Some(landing);
        }
        let problem = self.reader.state.releases.landings.of(&record.id);
        let Some(opened) = &record.landing else {
            landing.problem = problem.map(|problem| problem.problem.text().to_string());
            return Some(landing);
        };
        let pull = self.landing_pulls.get(&opened.number);
        let (state, pull_problem) = match pull {
            None => (
                ReleaseLandingState::Open,
                Some(format!(
                    "GitHub could not say whether pull request #{} has merged",
                    opened.number
                )),
            ),
            Some(pull) if pull.merged_at.is_some() => (ReleaseLandingState::Merged, None),
            Some(pull) if pull.open => (ReleaseLandingState::Open, None),
            Some(_) => (
                ReleaseLandingState::Closed,
                Some(format!(
                    "Pull request #{} was closed without merging, so {} has not landed on {}. \
                     Reopen and merge it.",
                    opened.number, tag, landing.into
                )),
            ),
        };
        landing.state = state;
        landing.pull_request = Some(self.landing_pull_request(opened, pull_problem.clone()));
        match problem {
            Some(LandingProblem {
                level: Some(method),
                problem,
            }) if state == ReleaseLandingState::Merged => {
                landing.level = Some(ReleaseLevel {
                    method,
                    problem: Some(problem.text().to_string()),
                });
            }
            Some(problem) => landing.problem = Some(problem.problem.text().to_string()),
            None => landing.problem = pull_problem,
        }
        Some(landing)
    }

    fn landing_pull_request(
        &self,
        opened: &LandingPullRequest,
        problem: Option<String>,
    ) -> ReleasePullRequest {
        let state = match self.landing_pulls.get(&opened.number) {
            None => PullRequestState::Unknown,
            Some(pull) if pull.merged_at.is_some() => PullRequestState::Merged,
            Some(pull) if pull.open => PullRequestState::Open,
            Some(_) => PullRequestState::Closed,
        };
        ReleasePullRequest {
            number: opened.number,
            url: opened.url.clone(),
            state,
            problem,
        }
    }

    /// How far `track`'s integration branch and the default branch have moved
    /// apart, or `None` for a track cut from the default branch. A failure to
    /// read it leaves it out.
    pub(super) async fn divergence(
        &self,
        track: &ReleaseTrack,
        refresh: bool,
    ) -> Option<BranchDivergence> {
        let branch = track.branch.as_deref()?;
        match self
            .reader
            .divergence(&self.project().default_branch, branch, refresh)
            .await
        {
            Ok(divergence) => Some(divergence),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    project = %self.project().id,
                    track = %track.id,
                    "How far an integration branch has moved apart could not be read"
                );
                None
            }
        }
    }

    /// Whether a release waits to land, so that the next round looks.
    pub(super) fn has_unlanded(&self) -> bool {
        self.records.iter().any(|record| self.waits_to_land(record))
    }

    fn waits_to_land(&self, record: &ReleaseRecord) -> bool {
        record.cancelled_at.is_none()
            && record.landed.is_none()
            && record.settled_at.is_some()
            && integration_branch_of(record).is_some()
            && self.tag_of(record).is_ok_and(|tag| self.tag_exists(&tag))
    }

    /// Land `record`: open its pull request when it has none, and once that
    /// has merged, bring its integration branch level. Each step looks at
    /// GitHub first, so it can be done again. The caller holds the record.
    async fn land(&self, record: &ReleaseRecord) -> Result<(), LandingProblem> {
        let fail = |problem| LandingProblem {
            level: None,
            problem,
        };
        let state = self.reader.state;
        let (Some(branch), Ok(tag)) = (integration_branch_of(record), self.tag_of(record)) else {
            return Ok(());
        };
        let Some(released) = self.facts.commit(&tag).map(str::to_string) else {
            return Ok(());
        };
        let default = &self.project().default_branch;
        let github = &self.reader.github;
        let token = github.write_token().await.map_err(|err| fail(err.into()))?;
        let publisher = github.publisher(&token);

        let landed_at = if let Some(opened) = &record.landing {
            let pull = self
                .reader
                .proposed_change(opened.number, true)
                .await
                .map_err(|err| fail(err.into()))?;
            match (pull.open, pull.merge_commit) {
                (true, _) => return Ok(()),
                (false, Some(merged)) => merged,
                // The view says that it was closed.
                (false, None) => {
                    return Err(fail(Problem::Refused(format!(
                        "Pull request #{} was closed without merging, so {tag} has not landed \
                         on {default}. Reopen and merge it.",
                        opened.number
                    ))));
                }
            }
        } else {
            let head = publisher
                .branch_commit(default)
                .await
                .map_err(|err| fail(err.into()))?
                .ok_or_else(|| {
                    fail(Problem::Failed(format!(
                        "{} has no branch {default} to land on",
                        self.project().repository
                    )))
                })?;
            // Merged by hand, or the default branch was reset to it.
            if publisher
                .is_in_history(&released, &head)
                .await
                .map_err(|err| fail(err.into()))?
            {
                head
            } else {
                self.open_landing(record, &tag, &released, &publisher)
                    .await
                    .map_err(fail)?;
                return Ok(());
            }
        };
        let method = self
            .bring_level(branch, &tag, &landed_at, &publisher)
            .await?;
        state
            .release_store()
            .record_landed(&record.id, Landed {
                at: self.now,
                method,
            })
            .await
            .map_err(|err| fail(Problem::Failed(err.to_string())))?;
        tracing::info!(
            project = %record.project_id,
            release = %record.id,
            %tag,
            %branch,
            level = %method,
            "Release landed on the default branch"
        );
        Ok(())
    }

    /// Open the pull request that lands `tag` from the commit it was released
    /// at, on a branch of its own: later work on the integration branch is not
    /// in the release, and must not land with it.
    async fn open_landing(
        &self,
        record: &ReleaseRecord,
        tag: &str,
        released: &str,
        publisher: &ReleasePublisher<'_, fabro_http::HttpClient>,
    ) -> Result<(), Problem> {
        let github = &self.reader.github;
        let default = &self.project().default_branch;
        let branch = integration_branch_of(record).unwrap_or_default();
        let head = landing_branch(tag);
        let at = publisher.create_branch(&head, released).await?;
        if at != released {
            return Err(Problem::Refused(format!(
                "Branch {head} already exists at {at}, and {tag} was released at {released}. \
                 Delete the branch so that Fabro can open the landing pull request."
            )));
        }
        let context = github.host.context();
        let found = fabro_github::find_open_pull_request(
            &context,
            &github.owner,
            &github.repo,
            default,
            &head,
            released,
        )
        .await?;
        let created = if let Some(found) = found {
            found
        } else {
            let title = format!("Land release {tag} on {default}");
            let body = format!(
                "Release {tag} was cut from `{branch}` and published. This pull request \
                 lands it on `{default}` from the commit it was released at ({released}); \
                 what merged into `{branch}` after the cut is not in it.\n\n**Merge it with \
                 a merge commit**, not a squash or a rebase. Fabro then fast-forwards \
                 `{branch}` to `{default}`, so the next release starts level. After a squash \
                 Fabro merges `{default}` back into `{branch}` instead.\n\nOpened by Fabro."
            );
            fabro_github::create_pull_request(
                &context,
                &github.owner,
                &github.repo,
                default,
                &head,
                &title,
                &body,
                false,
            )
            .await?
        };
        let landing = LandingPullRequest {
            number: created.number,
            url:    created.html_url,
        };
        self.reader
            .state
            .release_store()
            .record_landing(&record.id, &landing)
            .await
            .map_err(|err| Problem::Failed(err.to_string()))?;
        tracing::info!(
            project = %record.project_id,
            release = %record.id,
            %tag,
            pull_request = landing.number,
            "Landing pull request opened"
        );
        Ok(())
    }

    /// Bring `branch` level with the default branch after `landed`, the commit
    /// the landing left there, and say how it was done.
    async fn bring_level(
        &self,
        branch: &str,
        tag: &str,
        landed: &str,
        publisher: &ReleasePublisher<'_, fabro_http::HttpClient>,
    ) -> Result<LevelMethod, LandingProblem> {
        let default = &self.project().default_branch;
        let fail = |level, problem| LandingProblem { level, problem };
        let next = publisher
            .branch_commit(branch)
            .await
            .map_err(|err| fail(None, err.into()))?;
        let main = publisher
            .branch_commit(default)
            .await
            .map_err(|err| fail(None, err.into()))?
            .unwrap_or_else(|| landed.to_string());
        let mut facts = LevelFacts {
            branch_exists:      next.is_some(),
            branch_has_landing: false,
            branch_is_behind:   false,
        };
        if let Some(next) = &next {
            facts.branch_has_landing = publisher
                .is_in_history(landed, next)
                .await
                .map_err(|err| fail(None, err.into()))?;
            facts.branch_is_behind = !facts.branch_has_landing
                && publisher
                    .is_in_history(next, &main)
                    .await
                    .map_err(|err| fail(None, err.into()))?;
        }
        let method = level_method(facts);
        let by_hand = |method, what: &str, err: anyhow::Error| {
            fail(
                Some(method),
                Problem::Failed(format!(
                    "Fabro could not {what} after landing {tag}: {err:#}. Bring {branch} level \
                     with {default} by hand (merge {default} into {branch})."
                )),
            )
        };
        let merge_back = || async {
            let message = format!("Merge {default} into {branch} after landing {tag}");
            match publisher.merge_into(branch, &main, &message).await {
                Ok(MergeOutcome::Merged(_) | MergeOutcome::AlreadyMerged) => {
                    Ok(LevelMethod::MergeBack)
                }
                Ok(MergeOutcome::Conflict) => Err(fail(
                    Some(LevelMethod::MergeBack),
                    Problem::Refused(format!(
                        "{default} and {branch} conflict, so Fabro could not merge {default} \
                         into {branch} after landing {tag}. Merge {default} into {branch} by \
                         hand and resolve the conflicts; until then the next landing conflicts \
                         too."
                    )),
                )),
                Err(err) => Err(by_hand(
                    LevelMethod::MergeBack,
                    &format!("merge {default} into {branch}"),
                    err,
                )),
            }
        };
        match method {
            LevelMethod::None => Ok(LevelMethod::None),
            LevelMethod::FastForward => match publisher.fast_forward(branch, &main).await {
                Ok(FastForward::Moved) => Ok(LevelMethod::FastForward),
                // Something merged into it meanwhile.
                Ok(FastForward::NotFastForward) => merge_back().await,
                Err(err) => Err(by_hand(
                    LevelMethod::FastForward,
                    &format!("fast-forward {branch} to {default}"),
                    err,
                )),
            },
            LevelMethod::MergeBack => merge_back().await,
        }
    }
}

// -- The round --------------------------------------------------------------

/// Land the releases that wait to: those cut from an integration branch,
/// published and settled, and not landed.
pub(super) async fn land_all(state: &Arc<AppState>, now: DateTime<Utc>) {
    let due = &state.releases.landings;
    let records = match state.release_store().unlanded().await {
        Ok(records) => records,
        Err(err) => {
            tracing::error!(error = %collect(&err), "Reading the releases that wait to land failed");
            return;
        }
    };
    let mut projects = BTreeMap::<ProjectId, Vec<ReleaseRecord>>::new();
    for record in records {
        if record.settled_at.is_some() && !due.is_put_off(&record.id, now) {
            projects
                .entry(record.project_id.clone())
                .or_default()
                .push(record);
        }
    }
    for (id, records) in projects {
        if let Err(err) = land_project(state, &id, now).await {
            tracing::warn!(
                error = %err,
                project = %id,
                "The releases of a project were not looked at for their landing"
            );
            for record in records {
                due.put_off(&record.id, now + TRY_AGAIN_AFTER);
            }
        }
    }
}

async fn land_project(
    state: &Arc<AppState>,
    id: &ProjectId,
    now: DateTime<Utc>,
) -> Result<(), ApiError> {
    let Some(project) = state.project_store().get(id).await? else {
        return Ok(());
    };
    let board = Board::read(state, &project, false, now).await?;
    let landings = &state.releases.landings;
    for record in &board.records {
        if !board.waits_to_land(record) || landings.is_put_off(&record.id, now) {
            continue;
        }
        let _held = hold(state, &record.id).await;
        let landed = Box::pin(board.land(record)).await;
        let after = match &landed {
            Ok(()) => LAND_AGAIN_AFTER,
            Err(problem) => {
                tracing::warn!(
                    project = %project.id,
                    release = %record.id,
                    problem = %problem.problem.text(),
                    "A release did not land"
                );
                match problem.problem {
                    Problem::Failed(_) => TRY_AGAIN_AFTER,
                    Problem::Refused(_) => ASK_AGAIN_AFTER,
                }
            }
        };
        landings.set(&record.id, landed.err());
        landings.put_off(&record.id, now + after);
    }
    // Branches moved, and pull requests were opened.
    state.releases.forget(&project.repository);
    Ok(())
}

/// Read the landing pull requests of `records` that have not landed, at most
/// once a minute each. One that cannot be read is left out, and is unknown.
pub(super) async fn landing_pulls(
    reader: &CachedReader<'_>,
    records: &[ReleaseRecord],
    refresh: bool,
) -> HashMap<u64, ProposedChange> {
    let mut pulls = HashMap::new();
    for record in records {
        let Some(opened) = record
            .landing
            .as_ref()
            .filter(|_| record.landed.is_none() && record.cancelled_at.is_none())
        else {
            continue;
        };
        match reader.proposed_change(opened.number, refresh).await {
            Ok(pull) => {
                pulls.insert(opened.number, pull);
            }
            Err(err) => tracing::warn!(
                error = %format!("{err:#}"),
                release = %record.id,
                "The landing pull request of a release could not be read"
            ),
        }
    }
    pulls
}

/// A token that may write the repository's contents and pull requests.
impl super::GitHubReader {
    pub(super) async fn write_token(&self) -> anyhow::Result<String> {
        self.token(json!({ "contents": "write", "pull_requests": "write" }))
            .await
    }

    pub(super) fn publisher<'t>(
        &'t self,
        token: &'t str,
    ) -> ReleasePublisher<'t, fabro_http::HttpClient> {
        ReleasePublisher {
            client: &self.client,
            base_url: self.host.base_url(),
            token,
            owner: &self.owner,
            repo: &self.repo,
        }
    }
}
