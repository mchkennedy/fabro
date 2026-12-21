//! Releases that are published by a merge.
//!
//! A release workflow that has something to commit, a changelog or a bumped
//! version, does not tag. It opens a pull request with the release commit and
//! ends, and says which commit was approved in the context update
//! `release_pull_request`. The server watches that pull request and publishes
//! the release after the merge: the tag first, then the GitHub Release.
//!
//! The tag goes on the approved commit when the merge kept it, and on what
//! the merge made of it only when that has exactly the same files. Everything
//! else is refused, since nobody verified it. Every step looks at GitHub first
//! and does only what is missing, so an interrupted publication is finished by
//! the next round.

use std::collections::HashMap;

use fabro_github::publishing::{NewGitHubRelease, NewTag, ProposedChange, ReleasePublisher};
use fabro_project::{Project, ProjectId};
use fabro_release::{
    PullRequestState, ReleaseCut, ReleaseId, ReleasePullRequest, ReleaseRecord, ReleaseTrack,
};
use fabro_types::{Run, RunId, RunProjection, RunStatus, StageHandler};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Board, CachedReader, RepositoryFacts, Timed, collect, run_store_error};
use crate::server::{ApiError, AppState};

/// The last line of a release commit's message, before the tag.
const TRAILER: &str = "Fabro-Release: ";

/// The pull request a release run opened, and the commit that was approved.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Proposal {
    number: u64,
    url:    String,
    commit: String,
}

impl Proposal {
    /// What the run's command stages said last.
    fn of(projection: &RunProjection) -> Option<Self> {
        serde_json::from_value(last_update(projection, "release_pull_request")?).ok()
    }
}

/// What the run's command stages last put into its context as `name`.
pub(super) fn last_update(projection: &RunProjection, name: &str) -> Option<Value> {
    projection
        .iter_stages()
        .filter(|(_, stage)| stage.handler == Some(StageHandler::Command))
        .filter_map(|(_, stage)| {
            let last = stage.output.as_deref()?.trim_end().lines().last()?;
            let line: Value = serde_json::from_str(last).ok()?;
            line.get("context_updates")?.get(name).cloned()
        })
        .last()
}

/// Why publishing an approved release did not work, the last time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Problem {
    /// Only a person can change it.
    Refused(String),
    /// Trying again may work.
    Failed(String),
}

impl Problem {
    pub(super) fn text(&self) -> &str {
        match self {
            Self::Refused(text) | Self::Failed(text) => text,
        }
    }
}

impl From<anyhow::Error> for Problem {
    fn from(err: anyhow::Error) -> Self {
        Self::Failed(format!("{err:#}"))
    }
}

/// What the last tries to publish came to, by release and approved commit.
#[derive(Debug, Default)]
pub(super) struct Problems(HashMap<ReleaseId, (String, Problem)>);

impl Problems {
    fn of(&self, id: &ReleaseId, commit: &str) -> Option<&Problem> {
        self.0
            .get(id)
            .filter(|(of, _)| of == commit)
            .map(|(_, problem)| problem)
    }

    fn set(&mut self, id: &ReleaseId, commit: &str, problem: Option<Problem>) {
        match problem {
            Some(problem) => {
                self.0.insert(id.clone(), (commit.to_string(), problem));
            }
            None => {
                self.0.remove(id);
            }
        }
    }
}

/// An approved release and where its pull request is.
#[derive(Debug, Clone)]
pub(super) struct Proposed {
    proposal: Proposal,
    /// `None` when GitHub could not be asked.
    pull:     Option<ProposedChange>,
    problem:  Option<Problem>,
}

impl Proposed {
    /// The approved release `record`, when it still waits for its merge as
    /// far as is known without asking GitHub.
    pub(super) async fn last_known(
        state: &AppState,
        project: &Project,
        record: &ReleaseRecord,
        cut: &ReleaseCut,
        run: &Run,
    ) -> Result<Option<Self>, ApiError> {
        let tagged = state.releases.with(&project.repository, |entry| {
            entry
                .facts
                .as_ref()
                .is_some_and(|facts| facts.last().commit(&cut.tag_name).is_some())
        });
        if tagged {
            return Ok(None);
        }
        let projection = state
            .stores
            .run_summaries
            .load_petri_projection(&run.id)
            .await
            .map_err(|err| run_store_error(&err))?;
        let Some(proposal) = projection.as_deref().and_then(Proposal::of) else {
            return Ok(None);
        };
        let pull = state.releases.with(&project.repository, |entry| {
            entry.proposed.get(&proposal.number).map(Timed::last)
        });
        let problem = state
            .releases
            .due
            .problems()
            .of(&record.id, &proposal.commit)
            .cloned();
        let proposed = Self {
            proposal,
            pull,
            problem,
        };
        // After the merge it is the server's turn, or the release failed.
        Ok((proposed.stands() && !proposed.has_merged()).then_some(proposed))
    }

    /// Whether GitHub has said where the pull request is.
    pub(super) fn is_known(&self) -> bool {
        self.pull.is_some()
    }

    /// Whether the release is approved and can still be published: the pull
    /// request is open, or it merged and publishing it was not refused.
    pub(super) fn stands(&self) -> bool {
        match &self.pull {
            None => true,
            Some(pull) if pull.open => true,
            Some(pull) => {
                pull.merged_at.is_some() && !matches!(self.problem, Some(Problem::Refused(_)))
            }
        }
    }

    pub(super) fn has_merged(&self) -> bool {
        self.pull
            .as_ref()
            .is_some_and(|pull| pull.merged_at.is_some())
    }

    /// The pull request as it is served, with what is in the way.
    pub(super) fn view(&self, branch: &str) -> ReleasePullRequest {
        let number = self.proposal.number;
        let (state, problem) = match &self.pull {
            None => (
                PullRequestState::Unknown,
                Some(format!(
                    "GitHub could not say whether pull request #{number} has merged"
                )),
            ),
            Some(pull) if pull.merged_at.is_some() => (
                PullRequestState::Merged,
                self.problem
                    .as_ref()
                    .map(|problem| problem.text().to_string()),
            ),
            Some(pull) if pull.open => (
                PullRequestState::Open,
                self.proposal.changed(pull, branch).map(|what| {
                    format!("{what}. The release will not be published if it merges like this.")
                }),
            ),
            Some(_) => (
                PullRequestState::Closed,
                Some(format!(
                    "Pull request #{number} was closed without merging, so nothing was published. \
                     Reopen and merge it, or cut the release again."
                )),
            ),
        };
        ReleasePullRequest {
            number,
            url: self.proposal.url.clone(),
            state,
            problem,
        }
    }
}

impl Proposal {
    /// How the pull request differs from the one that was approved.
    fn changed(&self, pull: &ProposedChange, branch: &str) -> Option<String> {
        let number = self.number;
        if pull.head_commit != self.commit {
            return Some(format!(
                "Pull request #{number} no longer ends with the approved commit {}",
                self.commit
            ));
        }
        (pull.base_branch != branch).then(|| {
            format!(
                "Pull request #{number} merges into {} and not into {branch}",
                pull.base_branch
            )
        })
    }
}

/// The approved releases among `records` that are not fully published, by
/// their id. Failing to ask GitHub is no reason not to serve the rest.
pub(super) async fn proposed(
    reader: &CachedReader<'_>,
    records: &[ReleaseRecord],
    runs: &HashMap<RunId, Run>,
    facts: &RepositoryFacts,
    refresh: bool,
) -> Result<HashMap<ReleaseId, Proposed>, ApiError> {
    let mut proposed = HashMap::new();
    for record in records {
        let Some(cut) = &record.cut else { continue };
        let ended_well = runs
            .get(&cut.run_id)
            .filter(|run| matches!(run.lifecycle.status, RunStatus::Succeeded { .. }));
        let (Some(run), None) = (ended_well, record.cancelled_at) else {
            continue;
        };
        // One that was tagged and has no GitHub Release may be half done.
        let tagged = facts.commit(&cut.tag_name).is_some();
        if tagged && (record.settled_at.is_some() || facts.releases.contains_key(&cut.tag_name)) {
            continue;
        }
        let projection = reader
            .state
            .stores
            .run_summaries
            .load_petri_projection(&run.id)
            .await
            .map_err(|err| run_store_error(&err))?;
        let Some(proposal) = projection.as_deref().and_then(Proposal::of) else {
            continue;
        };
        let pull = match reader.proposed_change(proposal.number, refresh).await {
            Ok(pull) => Some(pull),
            Err(err) => {
                tracing::warn!(
                    error = %format!("{err:#}"),
                    release = %record.id,
                    "The pull request of an approved release could not be read"
                );
                None
            }
        };
        let problem = reader
            .state
            .releases
            .due
            .problems()
            .of(&record.id, &proposal.commit)
            .cloned();
        proposed.insert(record.id.clone(), Proposed {
            proposal,
            pull,
            problem,
        });
    }
    Ok(proposed)
}

/// The text between a release commit's first line and its trailer.
fn notes_of<'m>(message: &'m str, tag: &str) -> Option<&'m str> {
    let body = message
        .trim_end()
        .strip_suffix(tag)?
        .strip_suffix(TRAILER)?;
    let (_, notes) = body.split_once('\n')?;
    Some(notes.trim())
}

impl Board<'_> {
    /// Whether a merge is waiting to be published, and was not refused.
    pub(super) fn has_landed(&self) -> bool {
        self.proposed
            .values()
            .any(|proposed| proposed.has_merged() && proposed.problem.is_none())
    }

    /// Whether `id` was approved and waits for its merge or its tag.
    pub(super) fn is_approved(&self, id: &ReleaseId) -> bool {
        self.proposed.get(id).is_some_and(Proposed::stands)
    }

    /// The approved releases whose pull request has merged.
    pub(super) fn landed(&self) -> Vec<ReleaseRecord> {
        self.records
            .iter()
            .filter(|record| {
                self.proposed
                    .get(&record.id)
                    .is_some_and(Proposed::has_merged)
            })
            .cloned()
            .collect()
    }

    /// Publish a release whose pull request has merged, and remember why not.
    /// The caller holds the record.
    pub(super) async fn publish(&self, record: &ReleaseRecord) -> Result<(), Problem> {
        let (Some(proposed), Some(cut)) = (self.proposed.get(&record.id), &record.cut) else {
            return Ok(());
        };
        let done = Box::pin(self.publish_proposed(record, cut, proposed)).await;
        self.reader.state.releases.due.problems().set(
            &record.id,
            &proposed.proposal.commit,
            done.as_ref().err().cloned(),
        );
        // Tags and releases changed, or half of them did.
        self.reader.state.releases.forget(self.reader.repository());
        done
    }

    async fn publish_proposed(
        &self,
        record: &ReleaseRecord,
        cut: &ReleaseCut,
        Proposed { proposal, pull, .. }: &Proposed,
    ) -> Result<(), Problem> {
        let track = self
            .track_of(record)
            .map_err(|err| Problem::Failed(err.to_string()))?;
        let Some((pull, landed)) = pull
            .as_ref()
            .and_then(|pull| Some((pull, pull.merge_commit.as_deref()?)))
        else {
            return Ok(());
        };
        if let Some(what) = proposal.changed(pull, self.release_branch_of(record)) {
            return Err(Problem::Refused(format!(
                "{what}, so what merged is not what was approved. Nothing was published: cut the \
                 release again."
            )));
        }

        let github = &self.reader.github;
        let token = github
            .token(json!({ "contents": "write", "pull_requests": "read" }))
            .await?;
        let publisher = ReleasePublisher {
            client:   &github.client,
            base_url: github.host.base_url(),
            token:    &token,
            owner:    &github.owner,
            repo:     &github.repo,
        };
        let approved = publisher.commit(&proposal.commit).await?;
        let notes = notes_of(&approved.message, &cut.tag_name)
            .filter(|_| approved.parents == [cut.head_sha.as_str()])
            .ok_or_else(|| {
                Problem::Refused(format!(
                    "{} is not a release commit of {} on top of {}. Nothing was published: cut \
                     the release again.",
                    proposal.commit, cut.tag_name, cut.head_sha
                ))
            })?;
        let commit = if publisher.is_in_history(&proposal.commit, landed).await? {
            proposal.commit.as_str()
        } else if publisher.commit(landed).await?.tree == approved.tree {
            landed
        } else {
            return Err(Problem::Refused(format!(
                "Pull request #{} was squashed or rebased after other commits had merged, so the \
                 branch has no commit with exactly the files that were approved. Nothing was \
                 published. Cut the release again, or tag {landed} by hand if it is good as it is.",
                proposal.number
            )));
        };

        let at = publisher
            .create_tag(&NewTag {
                name: &cut.tag_name,
                commit,
                message: &format!("Release {} ({})", record.version, track.id),
            })
            .await?;
        if at != commit {
            return Err(Problem::Refused(format!(
                "Tag {} already exists at {at}, and this release is {commit}. A published tag is \
                 never moved.",
                cut.tag_name
            )));
        }
        publisher
            .publish_release(&NewGitHubRelease {
                tag:        &cut.tag_name,
                body:       notes,
                prerelease: track.is_prerelease(),
            })
            .await?;
        tracing::info!(
            project = %record.project_id,
            release = %record.id,
            tag = %cut.tag_name,
            %commit,
            pull_request = proposal.number,
            "Release published after its pull request merged"
        );
        Ok(())
    }

    pub(super) fn branch_of<'t>(&'t self, track: &'t ReleaseTrack) -> &'t str {
        track.branch_or(&self.project().default_branch)
    }

    /// The branch `record` was cut from, where its release pull request
    /// merges: the track's branch when it was cut, which can have changed
    /// since. Before the cut, the branch its track cuts from.
    pub(super) fn release_branch_of<'r>(&'r self, record: &'r ReleaseRecord) -> &'r str {
        if record.cut.is_some() {
            return super::landing::integration_branch_of(record)
                .unwrap_or(&self.project().default_branch);
        }
        // Not cut yet: where it will be cut from.
        self.track_of(record)
            .map_or(&self.project().default_branch, |track| {
                self.branch_of(track)
            })
    }
}

/// Have the next round look at a project whose repository was pushed to, when
/// one of its releases may have waited for that push.
/// A release that waits to land is looked at too: the push may be its
/// landing pull request merging.
pub(in crate::server) async fn look_after_push(state: &AppState, project: &ProjectId) {
    let store = state.release_store();
    let read = match store.unsettled_cuts().await {
        Ok(cuts) => store.unlanded().await.map(|unlanded| (cuts, unlanded)),
        Err(err) => Err(err),
    };
    let (cuts, unlanded) = match read {
        Ok(read) => read,
        Err(err) => {
            tracing::error!(error = %collect(&err), "Reading the releases that were cut failed");
            return;
        }
    };
    let mut cuts = cuts
        .iter()
        .chain(&unlanded)
        .filter(|record| record.project_id == *project)
        .peekable();
    if cuts.peek().is_none() {
        return;
    }
    let due = &state.releases.due;
    let ids = cuts.map(|record| &record.id).collect::<Vec<_>>();
    due.look_now(ids.iter().copied());
    state.releases.landings.look_now(ids);
    due.mark(project);
    state.notify_automation_scheduler();
}

#[cfg(test)]
mod tests {
    use super::notes_of;

    #[test]
    fn the_notes_are_between_the_title_and_the_trailer() {
        for (message, notes) in [
            (
                "Release 1.0.0\n\nThe first.\n\n## New\n\nFabro-Release: v1.0.0\n",
                Some("The first.\n\n## New"),
            ),
            ("Release 1.0.0\n\nThe first.\n\nFabro-Release: v1.0.1", None),
            ("Fabro-Release: v1.0.0", None),
            ("Release 1.0.0\n\nThe first.", None),
        ] {
            assert_eq!(notes_of(message, "v1.0.0"), notes, "{message}");
        }
    }
}
