//! Telling a project's Slack channel about its releases.
//!
//! Nothing here is told when it happens: the round of [`super::schedule`]
//! looks at where the releases are and sends what was not sent yet. So a
//! release that is published by hand is told too, and one that changed while
//! the server was down. What was sent is stored before it is sent, and taken
//! back when Slack refuses it: a message is lost to a crash at that moment,
//! and never sent twice.
//!
//! Only what the project's settings name is told, and only from the time they
//! first did.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeDelta, Utc};
use fabro_project::{Project, ProjectId, ProjectNotifyEvent};
use fabro_release::{
    DeploymentState, ReleaseReference, ReleaseStatus, RollbackStatus, StoredRollback,
};
use fabro_slack::blocks::{self as slack_blocks, ReleaseNotice, ReleaseNoticeKind};
use fabro_types::{FailureReason, Run, RunId, RunStatus};

use super::{Board, collect, cut_runs, rollback};
use crate::server::{ApiError, AppState, SlackService};

/// How long until a project's releases are looked at again when none of its
/// runs moved. It is how long a deployment takes to be told where webhooks do
/// not arrive.
const LOOK_AGAIN_AFTER: TimeDelta = TimeDelta::minutes(5);
/// What is older is not news. It bounds what is sent after Slack was away.
const NEWS_FOR: TimeDelta = TimeDelta::days(7);

/// What the rounds remember. Losing it in a restart costs a few reads.
#[derive(Default)]
pub(super) struct News {
    /// The projects something may have happened to.
    marked: Mutex<HashSet<ProjectId>>,
    seen:   Mutex<HashMap<ProjectId, Seen>>,
}

struct Seen {
    /// Where the runs were.
    runs:    BTreeMap<RunId, RunStatus>,
    next_at: DateTime<Utc>,
}

/// One message.
struct Told {
    event:   ProjectNotifyEvent,
    /// What it is about, so that it is sent once.
    subject: String,
    at:      DateTime<Utc>,
    kind:    ReleaseNoticeKind,
    tag:     String,
    detail:  String,
    links:   Vec<(&'static str, String)>,
}

/// Have the next round tell what is new of the project's releases.
pub(in crate::server) fn look_for_news(state: &AppState, project: &ProjectId) {
    // Without Slack nobody would take the mark away.
    if state.slack_service().is_none() {
        return;
    }
    state
        .releases
        .news
        .marked
        .lock()
        .expect("release news lock")
        .insert(project.clone());
    state.notify_automation_scheduler();
}

/// Tell every project's channel what happened to its releases.
pub(super) async fn tell_news(state: &Arc<AppState>, now: DateTime<Utc>) {
    let Some(slack) = state.slack_service() else {
        return;
    };
    let marked = std::mem::take(
        &mut *state
            .releases
            .news
            .marked
            .lock()
            .expect("release news lock"),
    );
    let projects = match state.project_store().list().await {
        Ok(projects) => projects,
        Err(err) => {
            tracing::error!(error = %collect(&err), "Reading the projects to notify failed");
            return;
        }
    };
    for project in projects {
        let events = project
            .settings
            .slack
            .notify
            .iter()
            .copied()
            .filter(|event| event.is_of_release())
            .collect::<Vec<_>>();
        let Some(channel) = &project.settings.slack.channel_id else {
            continue;
        };
        let is_marked = marked.contains(&project.id);
        if let Err(err) =
            tell_project(state, &slack, &project, channel, &events, is_marked, now).await
        {
            tracing::warn!(
                error = %err,
                project = %project.id,
                "The releases of a project were not looked at for its channel"
            );
        }
    }
}

async fn tell_project(
    state: &Arc<AppState>,
    slack: &SlackService,
    project: &Project,
    channel: &str,
    events: &[ProjectNotifyEvent],
    is_marked: bool,
    now: DateTime<Utc>,
) -> Result<(), ApiError> {
    let store = state.release_store();
    let names = events
        .iter()
        .map(|event| <&'static str>::from(*event))
        .collect::<Vec<_>>();
    let starts = store.notification_starts(&project.id, &names, now).await?;
    if events.is_empty() {
        return Ok(());
    }
    let mut runs = cut_runs(state, &store.list(&project.id).await?).await?;
    runs.extend(rollback::rollback_runs(state, &store.rollbacks(&project.id).await?).await?);
    let runs = runs
        .values()
        .map(|run| (run.id, run.lifecycle.status))
        .collect::<BTreeMap<_, _>>();
    let seen = &state.releases.news.seen;
    {
        let seen = seen.lock().expect("release news lock");
        let nothing_new = seen
            .get(&project.id)
            .is_some_and(|seen| seen.runs == runs && now < seen.next_at);
        if nothing_new && !is_marked {
            return Ok(());
        }
    }
    // Before GitHub is asked, so that one that fails is not asked each round.
    seen.lock()
        .expect("release news lock")
        .insert(project.id.clone(), Seen {
            runs,
            next_at: now + LOOK_AGAIN_AFTER,
        });

    let board = Board::read(state, project, false, now).await?;
    let mut news = board.news().await?;
    news.retain(|told| {
        let since = starts.get(<&'static str>::from(told.event));
        since.is_some_and(|since| told.at >= *since) && now - told.at < NEWS_FOR
    });
    news.sort_by_key(|told| told.at);
    for told in news {
        let event = <&'static str>::from(told.event);
        if !store
            .claim_notification(&project.id, event, &told.subject, now)
            .await?
        {
            continue;
        }
        let links = told
            .links
            .iter()
            .map(|(label, url)| (*label, url.as_str()))
            .collect::<Vec<_>>();
        let blocks = slack_blocks::release_notice_blocks(told.kind, &ReleaseNotice {
            project: &project.name,
            tag:     &told.tag,
            detail:  &told.detail,
            links:   &links,
        });
        match slack.post_release(channel, &blocks).await {
            Ok(()) => {
                tracing::info!(
                    project = %project.id,
                    tag = %told.tag,
                    event,
                    "A project's channel was told about a release"
                );
            }
            Err(err) => {
                tracing::warn!(
                    project = %project.id,
                    tag = %told.tag,
                    event,
                    error = %format!("{err:#}"),
                    "A project's channel could not be told about a release"
                );
                store
                    .release_notification(&project.id, event, &told.subject)
                    .await?;
            }
        }
    }
    Ok(())
}

/// Whether a person ended the run, who need not be told.
fn was_cancelled(run: &Run) -> bool {
    matches!(run.lifecycle.status, RunStatus::Failed {
        reason: FailureReason::Cancelled,
    })
}

impl Board<'_> {
    /// Everything there is to tell of the project's releases, old and new.
    async fn news(&self) -> Result<Vec<Told>, ApiError> {
        let mut news = Vec::new();
        for mut release in self.releases(None)? {
            let run = release.run.as_ref().map(|run| (run.id, run.completed_at));
            let told = |event, subject, at, kind, detail| Told {
                event,
                subject,
                at,
                kind,
                tag: release.tag.clone(),
                detail,
                links: self.links(&release.id, run.map(|(id, _)| id)),
            };
            match release.status {
                ReleaseStatus::WaitingForApproval => {
                    if let Some((id, _)) = run {
                        news.push(told(
                            ProjectNotifyEvent::ReleaseWaiting,
                            id.to_string(),
                            self.now,
                            ReleaseNoticeKind::Waiting,
                            "Its run passed the checks and waits for someone to approve it."
                                .to_string(),
                        ));
                    }
                }
                ReleaseStatus::Published | ReleaseStatus::Deployed => {
                    let published_at = release
                        .publication
                        .as_ref()
                        .and_then(|publication| publication.published_at)
                        .or_else(|| run.and_then(|(_, completed_at)| completed_at));
                    if let Some(at) = published_at {
                        let detail = match &release.promoted_from {
                            Some(from) => format!("It was promoted from {}.", from.tag),
                            None => "Its tag is on GitHub.".to_string(),
                        };
                        news.push(told(
                            ProjectNotifyEvent::ReleasePublished,
                            release.tag.clone(),
                            at,
                            ReleaseNoticeKind::Published,
                            detail,
                        ));
                    }
                }
                ReleaseStatus::Failed => {
                    let cancelled = release
                        .run
                        .as_ref()
                        .and_then(|run| self.runs.values().find(|known| known.id == run.id))
                        .is_some_and(was_cancelled);
                    let ended = run.and_then(|(id, completed_at)| Some((id, completed_at?)));
                    if let Some((id, at)) = ended.filter(|_| !cancelled) {
                        // Reading why, for each failure there ever was, would
                        // cost more than it is worth.
                        if self.now - at < NEWS_FOR {
                            self.add_run_detail(&mut release).await?;
                        }
                        let failure = release.run.as_ref().and_then(|run| run.failure.clone());
                        news.push(Told {
                            event: ProjectNotifyEvent::ReleaseFailed,
                            subject: id.to_string(),
                            at,
                            kind: ReleaseNoticeKind::Failed,
                            detail: failure.unwrap_or_else(|| "Its run failed.".to_string()),
                            links: self.links(&release.id, Some(id)),
                            tag: release.tag,
                        });
                    }
                }
                ReleaseStatus::Planned
                | ReleaseStatus::InProgress
                | ReleaseStatus::Approved
                | ReleaseStatus::Cancelled => {}
            }
        }
        self.add_deployed(&mut news);
        for stored in &self.rollbacks {
            news.extend(self.rolled_back(stored).await?);
        }
        Ok(news)
    }

    fn links(&self, release: &str, run: Option<RunId>) -> Vec<(&'static str, String)> {
        let state = self.reader.state;
        state
            .release_web_url(&self.project().id, release)
            .map(|url| ("Open the release", url))
            .into_iter()
            .chain(
                run.and_then(|run| state.run_web_url(&run))
                    .map(|url| ("Open the run", url)),
            )
            .collect()
    }

    /// The deployments that run now, each of a release that did not run on
    /// that target already.
    fn add_deployed(&self, news: &mut Vec<Told>) {
        for deployment in self.running_deployments() {
            let same = deployment
                .replaced
                .as_ref()
                .is_some_and(|before| before.tag == deployment.release.tag);
            if same {
                continue;
            }
            let ReleaseReference { id, tag, .. } = deployment.release;
            news.push(Told {
                event: ProjectNotifyEvent::ReleaseDeployed,
                subject: format!("{}/{}", deployment.target, deployment.id),
                at: deployment.at,
                kind: ReleaseNoticeKind::Deployed,
                detail: match deployment.replaced {
                    Some(before) => {
                        format!(
                            "It runs on {} and replaced {}.",
                            deployment.target, before.tag
                        )
                    }
                    None => format!("It runs on {}.", deployment.target),
                },
                links: self.links(&id, None),
                tag,
            });
        }
    }

    async fn rolled_back(&self, stored: &StoredRollback) -> Result<Option<Told>, ApiError> {
        let ended = self
            .rollback_runs
            .get(&stored.run_id)
            .and_then(|run| run.timestamps.completed_at)
            .filter(|at| self.now - *at < NEWS_FOR);
        let Some(at) = ended else {
            return Ok(None);
        };
        let rollback = self.rollback(stored).await?;
        let mut links = self.links(
            &self
                .reference(&stored.from_tag)
                .map_or_else(|| stored.from_tag.clone(), |release| release.id),
            Some(stored.run_id),
        );
        let (kind, detail) = match (rollback.status, rollback.pull_request) {
            (RollbackStatus::RolledBack, _) => (
                ReleaseNoticeKind::RolledBack,
                format!("The project went back to {}.", stored.to_tag),
            ),
            (RollbackStatus::RevertProposed, Some(pull_request)) => {
                links.insert(0, ("Open the pull request", pull_request.url));
                (
                    ReleaseNoticeKind::RevertProposed,
                    format!(
                        "Pull request #{} takes the project back to {}.",
                        pull_request.number, stored.to_tag
                    ),
                )
            }
            _ => return Ok(None),
        };
        Ok(Some(Told {
            event: ProjectNotifyEvent::ReleaseRolledBack,
            subject: stored.run_id.to_string(),
            at,
            kind,
            tag: stored.from_tag.clone(),
            detail,
            links,
        }))
    }
}

/// A release that runs on a target.
pub(super) struct Running {
    pub(super) id:       u64,
    pub(super) target:   String,
    pub(super) release:  ReleaseReference,
    pub(super) at:       DateTime<Utc>,
    /// The release that ran there before.
    pub(super) replaced: Option<ReleaseReference>,
}

impl Board<'_> {
    fn running_deployments(&self) -> Vec<Running> {
        self.deployments
            .placed()
            .iter()
            .enumerate()
            .filter(|(_, placed)| placed.state == DeploymentState::Current)
            .filter_map(|(index, placed)| {
                Some(Running {
                    id:       placed.observed.id,
                    target:   placed.observed.target.clone(),
                    release:  self.release_at(index)?,
                    at:       placed.deployed_at?,
                    replaced: placed.replaced.and_then(|before| self.release_at(before)),
                })
            })
            .collect()
    }
}
