//! Rolling a release back.
//!
//! The repository's `rollback` workflow does it: it says what would be undone,
//! asks, and runs the project's own command or opens a pull request with the
//! revert. This module picks the release to go back to, starts the run, and
//! remembers which release it was for.
//!
//! Going back is moving an earlier release forward. It is not a promotion: no
//! version is made and no tag, since the earlier release has both. Where it
//! runs is again what GitHub says, so a rollback changes no status by itself.

use std::collections::HashMap;
use std::sync::Arc;

use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use fabro_project::Project;
use fabro_release::{
    ROLLBACK_WORKFLOW, Release, ReleaseReference, ReleaseRollback, ReleaseTrack, ReleaseVersion,
    RollbackPullRequest, RollbackStatus, StoredRollback,
};
use fabro_store::KeyedMutexGuard;
use fabro_types::{Principal, Run, RunId, RunStatus};
use serde::Deserialize;
use serde_json::Value;

use super::{
    Board, collect, find_track, follow_runs, publish, release_run, require_workflow,
    run_store_error,
};
use crate::server::handler::projects::{self, ProjectLaunch};
use crate::server::{ApiError, AppState, StatusCode, acting_user};

/// How a release is rolled back.
pub(in crate::server) struct RollbackRequest {
    /// The id or the tag of the release to go back to.
    pub(in crate::server) to:      Option<String>,
    pub(in crate::server) trigger: &'static str,
}

/// What the workflow says it did, in the context update `rollback`.
#[derive(Debug, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
enum Outcome {
    /// The project's command ran and succeeded.
    Command,
    /// It opened a pull request.
    PullRequest { number: u64, url: String },
}

/// The status of a rollback, but for what its run did when it ended well.
fn status_of(run: Option<&Run>) -> RollbackStatus {
    match run.map(|run| run.lifecycle.status) {
        Some(RunStatus::Blocked { .. }) => RollbackStatus::WaitingForApproval,
        Some(status) if status.is_active() => RollbackStatus::InProgress,
        Some(RunStatus::Succeeded { .. }) => RollbackStatus::RolledBack,
        Some(_) | None => RollbackStatus::Failed,
    }
}

pub(super) async fn rollback_runs(
    state: &AppState,
    rollbacks: &[StoredRollback],
) -> Result<HashMap<RunId, Run>, ApiError> {
    follow_runs(state, rollbacks.iter().map(|rollback| rollback.run_id)).await
}

/// Allow one rollback of a track at a time to be started.
async fn hold_track<'a>(
    state: &'a AppState,
    project: &Project,
    track: &ReleaseTrack,
) -> KeyedMutexGuard<'a, String> {
    state
        .releases
        .reads
        .lock(format!("rollback/{}/{}", project.id, track.id))
        .await
}

impl Board<'_> {
    /// The rollbacks of `release`, newest first.
    pub(super) async fn add_rollbacks(&self, release: &mut Release) -> Result<(), ApiError> {
        for stored in self
            .rollbacks
            .iter()
            .filter(|rollback| rollback.from_tag == release.tag)
        {
            release.rollbacks.push(self.rollback(stored).await?);
        }
        Ok(())
    }

    pub(super) async fn rollback(
        &self,
        stored: &StoredRollback,
    ) -> Result<ReleaseRollback, ApiError> {
        let run = self.rollback_runs.get(&stored.run_id);
        let mut status = status_of(run);
        let mut pull_request = None;
        let mut view = run.map(release_run);
        if let (Some(run), RollbackStatus::RolledBack | RollbackStatus::Failed) = (run, status) {
            let projection = self
                .reader
                .state
                .stores
                .run_summaries
                .load_petri_projection(&run.id)
                .await
                .map_err(|err| run_store_error(&err))?;
            let outcome = projection
                .as_deref()
                .filter(|_| status == RollbackStatus::RolledBack)
                .and_then(|projection| publish::last_update(projection, "rollback"))
                .and_then(|update| serde_json::from_value::<Outcome>(update).ok());
            if let Some(Outcome::PullRequest { number, url }) = outcome {
                status = RollbackStatus::RevertProposed;
                pull_request = Some(RollbackPullRequest { number, url });
            }
            if let (RollbackStatus::Failed, Some(view)) = (status, &mut view) {
                view.failure = projection.and_then(|projection| {
                    let failure = projection.conclusion.as_ref()?.failure.as_ref()?;
                    Some(failure.detail.message.clone())
                });
            }
        }
        Ok(ReleaseRollback {
            run_id: stored.run_id,
            to: self
                .reference(&stored.to_tag)
                .unwrap_or_else(|| ReleaseReference {
                    id:       stored.to_tag.clone(),
                    track_id: stored.track_id.clone(),
                    version:  self
                        .tracks
                        .iter()
                        .find(|track| track.id == stored.track_id)
                        .and_then(|track| track.version_of_tag(&stored.to_tag))
                        .map_or_else(|| stored.to_tag.clone(), |version| version.to_string()),
                    tag:      stored.to_tag.clone(),
                }),
            deploy_target: stored.deploy_target.clone(),
            status,
            pull_request,
            run: view,
            started_by: stored.started_by.clone(),
            created_at: stored.created_at,
        })
    }

    /// The release to go back to from `from`: `wanted`, else what ran on the
    /// track's deploy target before it, else the one before it on the track.
    fn rollback_target(
        &self,
        from: &ReleaseReference,
        track: &ReleaseTrack,
        version: &ReleaseVersion,
        wanted: Option<&str>,
    ) -> Result<ReleaseReference, ApiError> {
        let is_earlier = |release: &ReleaseReference| {
            release.track_id == track.id
                && track
                    .parse_version(&release.version)
                    .is_ok_and(|other| other < *version)
        };
        if let Some(wanted) = wanted {
            return self
                .published(wanted)
                .ok()
                .map(|(release, ..)| release)
                .filter(is_earlier)
                .ok_or_else(|| {
                    ApiError::with_code(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        format!(
                            "{wanted} is not a published release of the {} track before {}",
                            track.id, from.tag
                        ),
                        "invalid_rollback_target",
                    )
                });
        }
        self.ran_before(track, &from.tag)
            .into_iter()
            .filter_map(|tag| self.reference(&tag))
            .find(is_earlier)
            .or_else(|| self.reference(&self.base_of(track, version)?))
            .ok_or_else(|| {
                ApiError::with_code(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!(
                        "the {} track has no published release before {}",
                        track.id, from.tag
                    ),
                    "rollback_target_not_found",
                )
            })
    }
}

/// Start the rollback of the published release `reference`. Returns its tag.
/// `Err` is a refusal, as an answer to the caller.
pub(in crate::server) async fn start(
    state: Arc<AppState>,
    project: &Project,
    reference: &str,
    request: RollbackRequest,
    actor: Principal,
    headers: HeaderMap,
) -> Result<String, Response> {
    let refuse = IntoResponse::into_response;
    let track_id = {
        let board = Board::load(&state, project, false).await.map_err(refuse)?;
        let (_, track, _) = board.published(reference).map_err(refuse)?;
        track.clone()
    };
    let _held = hold_track(&state, project, &track_id).await;
    let (mut rollback, inputs) = {
        let board = Board::load(&state, project, false).await.map_err(refuse)?;
        plan(&board, reference, request.to.as_deref(), &actor).map_err(refuse)?
    };
    require_workflow(&state, project, ROLLBACK_WORKFLOW)
        .await
        .map_err(refuse)?;
    let launch = ProjectLaunch {
        workflow: ROLLBACK_WORKFLOW.to_string(),
        inputs,
        goal: None,
        title: Some(format!(
            "Roll back {} to {}",
            rollback.from_tag, rollback.to_tag
        )),
        // A revert goes on top of what the branch has now.
        branch: None,
        sha: None,
        trigger: request.trigger,
    };
    let acting_user = acting_user::start_change(&state, &actor).await;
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
    rollback.run_id = run_id;
    state
        .release_store()
        .record_rollback(&project.id, &rollback)
        .await
        .map_err(|err| {
            tracing::error!(
                error = %collect(&err),
                project = %project.id,
                tag = %rollback.from_tag,
                %run_id,
                "A rollback run was started and could not be recorded"
            );
            refuse(ApiError::from(err))
        })?;
    tracing::info!(
        project = %project.id,
        tag = %rollback.from_tag,
        to = %rollback.to_tag,
        %run_id,
        "Rollback started"
    );
    Ok(rollback.from_tag)
}

/// The rollback of `reference`, without its run, and the run's inputs.
fn plan(
    board: &Board<'_>,
    reference: &str,
    to: Option<&str>,
    actor: &Principal,
) -> Result<(StoredRollback, serde_json::Map<String, Value>), ApiError> {
    let (from, track, version) = board.published(reference)?;
    let to = to.map(str::trim).filter(|to| !to.is_empty());
    let to = board.rollback_target(&from, track, &version, to)?;
    let active = board
        .rollbacks
        .iter()
        .filter(|rollback| rollback.track_id == track.id)
        .find(|rollback| {
            board
                .rollback_runs
                .get(&rollback.run_id)
                .is_some_and(|run| run.lifecycle.status.is_active())
        });
    if let Some(active) = active {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            format!(
                "{} is being rolled back to {} by run {}. End that run first.",
                active.from_tag, active.to_tag, active.run_id
            ),
            "rollback_active",
        ));
    }
    let commit = |tag: &str| board.facts.commit(tag).unwrap_or_default().to_string();
    let rollback = StoredRollback {
        run_id:        RunId::new(),
        track_id:      track.id.clone(),
        from_sha:      commit(&from.tag),
        to_sha:        commit(&to.tag),
        deploy_target: track.deploy_target.clone(),
        started_by:    actor.clone(),
        created_at:    Utc::now(),
        from_tag:      from.tag,
        to_tag:        to.tag,
    };
    let track = find_track(&board.tracks, Some(rollback.track_id.as_str()))?;
    let inputs = [
        ("from_tag", rollback.from_tag.as_str()),
        ("to_tag", rollback.to_tag.as_str()),
        ("from_sha", rollback.from_sha.as_str()),
        ("to_sha", rollback.to_sha.as_str()),
        ("branch", board.branch_of(track)),
        ("track", track.id.as_str()),
        (
            "deploy_target",
            rollback.deploy_target.as_deref().unwrap_or_default(),
        ),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), Value::String(value.to_string())))
    .collect();
    Ok((rollback, inputs))
}
