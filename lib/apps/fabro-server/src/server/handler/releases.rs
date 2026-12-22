//! A project's release tracks, its releases, and what is not released yet.

use std::sync::Arc;

use axum::http::HeaderMap;
use axum::routing::put;
use axum_extra::extract::Query as ExtraQuery;
use chrono::Utc;
use fabro_api::types::{
    CutReleaseRequest, PaginatedReleaseList, PaginationMeta, ProjectRunTrigger,
    PromoteReleaseRequest, ReleaseTrackListResponse, RollbackReleaseRequest,
    SetReleaseCarryOverRequest, UntrackedTags,
};
use fabro_project::Project;
use fabro_release::{
    NewRelease, PlannedItemKey, PlanningError, PlanningOperation, Release, ReleaseAction,
    ReleaseDraft, ReleaseId, ReleaseReplace, ReleaseRevision, ReleaseTrack, ReleaseTrackDraft,
    ReleaseTrackReplace, StoredCarryOver, permits,
};
use fabro_types::{Principal, UserPrincipal};

use super::super::releases::metrics::{self, MetricsRequest};
use super::super::releases::planning::Planning;
use super::super::releases::promotion::{self, PromoteRequest};
use super::super::releases::rollback::{self, RollbackRequest};
use super::super::releases::{self, Board, CutRequest, CutSource, landing};
use super::super::{
    ApiError, AppState, IntoResponse, Json, Path, RequiredUser, Response, Router, State,
    StatusCode, clamp_page_limit, clamp_page_offset, default_page_limit, get, post,
};
use super::planned_items::require_open_release;
use super::projects::load_project;
use super::{json_with_etag_response, parse_required_if_match};

/// The most untracked tags listed. There is nothing to do with one but see
/// that it is there.
const MAX_UNTRACKED_TAGS: usize = 100;

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/projects/{id}/release-tracks",
            get(list_release_tracks).post(create_release_track),
        )
        .route(
            "/projects/{id}/release-tracks/{track}",
            get(get_release_track)
                .put(replace_release_track)
                .delete(delete_release_track),
        )
        .route("/projects/{id}/unreleased", get(get_unreleased_changes))
        .route("/projects/{id}/release-metrics", get(get_release_metrics))
        .route(
            "/projects/{id}/releases",
            get(list_releases).post(create_release),
        )
        .route(
            "/projects/{id}/releases/{release}",
            get(get_release).put(replace_release).delete(delete_release),
        )
        .route("/projects/{id}/releases/{release}/cut", post(cut_release))
        .route(
            "/projects/{id}/releases/{release}/promote",
            post(promote_release),
        )
        .route(
            "/projects/{id}/releases/{release}/rollback",
            post(roll_back_release),
        )
        .route(
            "/projects/{id}/releases/{release}/deployments",
            get(list_release_deployments),
        )
        .route(
            "/projects/{id}/releases/{release}/carry-over/{key}",
            put(set_carry_over).delete(clear_carry_over),
        )
}

/// Refuse unless `user` may do `action`. Every handler that changes a
/// release or a track asks here; reading needs no more than being signed in.
pub(super) fn authorize(user: &UserPrincipal, action: ReleaseAction) -> Result<(), ApiError> {
    authorize_principal(&Principal::User(user.clone()), action)
}

pub(super) fn authorize_principal(
    principal: &Principal,
    action: ReleaseAction,
) -> Result<(), ApiError> {
    if permits(principal, action) {
        return Ok(());
    }
    Err(ApiError::with_code(
        StatusCode::FORBIDDEN,
        format!("you are not allowed to do this; it needs {action}"),
        "release_action_forbidden",
    ))
}

#[derive(serde::Deserialize)]
struct UnreleasedParams {
    #[serde(default)]
    track:   Option<String>,
    #[serde(default)]
    refresh: bool,
}

#[derive(serde::Deserialize)]
struct MetricsParams {
    #[serde(default)]
    track:   Option<String>,
    #[serde(default = "default_metrics_days")]
    days:    u32,
    #[serde(default)]
    release: Option<String>,
}

fn default_metrics_days() -> u32 {
    90
}

#[derive(serde::Deserialize)]
struct DeploymentParams {
    #[serde(default)]
    refresh: bool,
}

#[derive(serde::Deserialize)]
struct ListReleasesParams {
    #[serde(default)]
    track:   Option<String>,
    #[serde(default)]
    refresh: bool,
    #[serde(rename = "page[limit]", default = "default_page_limit")]
    limit:   u32,
    #[serde(rename = "page[offset]", default)]
    offset:  u32,
}

async fn list_release_tracks(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let project = load_project(&state, id).await?;
    let data = state
        .release_store()
        .tracks(&project.id, Utc::now())
        .await?;
    Ok(Json(ReleaseTrackListResponse { data }).into_response())
}

async fn get_release_track(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path((id, track)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let project = load_project(&state, id).await?;
    let tracks = state
        .release_store()
        .tracks(&project.id, Utc::now())
        .await?;
    let track = releases::find_track(&tracks, Some(&track))?.clone();
    Ok(track_response(StatusCode::OK, track))
}

async fn replace_release_track(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, track)): Path<(String, String)>,
    Json(mut replacement): Json<ReleaseTrackReplace>,
) -> Result<Response, ApiError> {
    authorize(&user, ReleaseAction::Manage)?;
    let project = load_project(&state, id).await?;
    let tracks = state
        .release_store()
        .tracks(&project.id, Utc::now())
        .await?;
    let current = releases::find_track(&tracks, Some(&track))?;
    let expected: ReleaseRevision =
        parse_required_if_match(&headers, "release track", &current.id)?;
    if let Some(branch) = replacement.branch.take() {
        let branch = track_branch(&user, &project, branch, current.branch.as_deref())?;
        if branch != current.branch {
            require_branch_free(&state, &project, current).await?;
        }
        if let Some(branch) = &branch {
            landing::create_integration_branch(&state, &project, branch).await?;
        }
        replacement.branch = Some(branch);
    }
    let track = state
        .release_store()
        .replace_track(&project.id, &current.id, &expected, replacement, Utc::now())
        .await?;
    tracing::info!(project = %project.id, track = %track.id, "Release track changed");
    state.notify_automation_scheduler();
    Ok(track_response(StatusCode::OK, track))
}

/// A track's branch as it is stored: `None` for the project's default branch,
/// else an integration branch. Once the change is allowed, the caller creates
/// the branch from the default branch when the repository does not have it.
///
/// Naming another integration branch than the track has needs
/// `releases.integration_branches`, which turns the feature on. Keeping the
/// one it has does not, and nor does going back to the default branch: once a
/// track has an integration branch, everyone on the project works with it.
fn track_branch(
    user: &UserPrincipal,
    project: &Project,
    branch: Option<String>,
    current: Option<&str>,
) -> Result<Option<String>, ApiError> {
    let other = branch
        .map(|branch| branch.trim().to_string())
        .filter(|branch| !branch.is_empty() && *branch != project.default_branch);
    let Some(branch) = other else {
        return Ok(None);
    };
    if current != Some(branch.as_str())
        && !permits(
            &Principal::User(user.clone()),
            ReleaseAction::IntegrationBranches,
        )
    {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            format!(
                "integration branches are off for you, so a track is cut from the default branch \
                 {}; turning them on needs {}",
                project.default_branch,
                ReleaseAction::IntegrationBranches
            ),
            "integration_branches_off",
        ));
    }
    landing::require_valid_branch(&branch)?;
    Ok(Some(branch))
}

/// Refuse to change the branch of `track` while a release of it is being cut,
/// and while its integration branch has work the default branch does not.
async fn require_branch_free(
    state: &AppState,
    project: &Project,
    track: &ReleaseTrack,
) -> Result<(), ApiError> {
    let records = state
        .release_store()
        .list(&project.id)
        .await?
        .into_iter()
        .filter(|record| record.track_id == track.id)
        .collect::<Vec<_>>();
    releases::require_track_idle(state, &track.id, &records).await?;
    landing::require_level(state, project, track).await
}

async fn create_release_track(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(mut draft): Json<ReleaseTrackDraft>,
) -> Result<Response, ApiError> {
    authorize(&user, ReleaseAction::Manage)?;
    let project = load_project(&state, id).await?;
    draft.branch = track_branch(&user, &project, draft.branch, None)?;
    if let Some(branch) = &draft.branch {
        landing::create_integration_branch(&state, &project, branch).await?;
    }
    let store = state.release_store();
    // The project may have no track yet, and this must not be its only one.
    store.tracks(&project.id, Utc::now()).await?;
    let track = store.create_track(&project.id, draft, Utc::now()).await?;
    tracing::info!(project = %project.id, track = %track.id, "Release track created");
    Ok(track_response(StatusCode::CREATED, track))
}

async fn delete_release_track(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, track)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    authorize(&user, ReleaseAction::Manage)?;
    let project = load_project(&state, id).await?;
    let store = state.release_store();
    let tracks = store.tracks(&project.id, Utc::now()).await?;
    let track = releases::find_track(&tracks, Some(&track))?;
    let expected: ReleaseRevision = parse_required_if_match(&headers, "release track", &track.id)?;
    let records = store
        .list(&project.id)
        .await?
        .into_iter()
        .filter(|record| record.track_id == track.id)
        .collect::<Vec<_>>();
    // The store refuses a track with a planned release; whether a run is
    // active is not its to know.
    releases::require_track_idle(&state, &track.id, &records).await?;
    store
        .delete_track(&project.id, &track.id, &expected)
        .await?;
    tracing::info!(project = %project.id, track = %track.id, "Release track deleted");
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn set_carry_over(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Path((id, reference, key)): Path<(String, String, String)>,
    Json(request): Json<SetReleaseCarryOverRequest>,
) -> Result<Response, ApiError> {
    authorize(&user, ReleaseAction::Plan)?;
    let project = load_project(&state, id).await?;
    let id = record_id(&state, &project, &reference).await?;
    let to = request
        .release_id
        .map(|to| {
            to.parse::<ReleaseId>()
                .map_err(|_| releases::release_not_found(&to))
        })
        .transpose()?;
    let planning = Planning::of(&state, &project);
    if !planning.capabilities().assign {
        return Err(PlanningError::Unsupported {
            operation: PlanningOperation::Assign,
        }
        .into());
    }
    let key: PlannedItemKey = key.parse()?;
    let _held = releases::hold(&state, &id).await;
    require_unpublished(&state, &project, &id, &reference).await?;
    let item = planning.get(&key).await?;
    if item.release.as_ref() != Some(&id) {
        return Err(ApiError::with_code(
            StatusCode::UNPROCESSABLE_ENTITY,
            "the item is not planned into this release",
            "planned_item_not_in_release",
        ));
    }
    if to.as_ref() == Some(&id) {
        return Err(ApiError::with_code(
            StatusCode::UNPROCESSABLE_ENTITY,
            "an item cannot be carried over to the release it is missing from",
            "invalid_carry_over",
        ));
    }
    require_open_release(&state, &project, to.as_ref()).await?;
    let choice = StoredCarryOver {
        key,
        to,
        chosen: true,
        moved_at: None,
    };
    state
        .release_store()
        .put_carry_over(&id, planning.id, &choice)
        .await?;
    let release = load_release(&state, &project, id.as_str()).await?;
    Ok(release_response(StatusCode::OK, release))
}

async fn clear_carry_over(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Path((id, reference, key)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    authorize(&user, ReleaseAction::Plan)?;
    let project = load_project(&state, id).await?;
    let id = record_id(&state, &project, &reference).await?;
    let key: PlannedItemKey = key.parse()?;
    let _held = releases::hold(&state, &id).await;
    require_unpublished(&state, &project, &id, &reference).await?;
    state
        .release_store()
        .clear_carry_over(&id, Planning::of(&state, &project).id, &key)
        .await?;
    let release = load_release(&state, &project, id.as_str()).await?;
    Ok(release_response(StatusCode::OK, release))
}

/// Refuse once the release is out: what it does not have was moved then.
async fn require_unpublished(
    state: &AppState,
    project: &Project,
    id: &ReleaseId,
    reference: &str,
) -> Result<(), ApiError> {
    let board = Board::load(state, project, false).await?;
    let record = board
        .record(id.as_str())
        .ok_or_else(|| releases::release_not_found(reference))?;
    if record.settled_at.is_none() && !board.is_published(record)? {
        return Ok(());
    }
    Err(releases::release_published(record))
}

async fn get_unreleased_changes(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    ExtraQuery(params): ExtraQuery<UnreleasedParams>,
) -> Result<Response, ApiError> {
    let project = load_project(&state, id).await?;
    let board = Board::load(&state, &project, params.refresh).await?;
    let track = board.track(params.track.as_deref())?;
    let unreleased = board.unreleased(track, params.refresh).await?;
    Ok(Json(unreleased).into_response())
}

async fn get_release_metrics(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    ExtraQuery(params): ExtraQuery<MetricsParams>,
) -> Result<Response, ApiError> {
    metrics::check_period(params.days)?;
    let project = load_project(&state, id).await?;
    let board = Board::load(&state, &project, false).await?;
    let request = match params.release.as_deref() {
        Some(release) => MetricsRequest::Release(release),
        None => MetricsRequest::Period {
            track: params.track.as_deref(),
            days:  params.days,
        },
    };
    let measured = board.metrics(&request).await?;
    metrics::work_out_later(&state, &project, measured.unknown);
    Ok(Json(measured.metrics).into_response())
}

async fn list_releases(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    ExtraQuery(params): ExtraQuery<ListReleasesParams>,
) -> Result<Response, ApiError> {
    let project = load_project(&state, id).await?;
    let board = Board::load(&state, &project, params.refresh).await?;
    let track = params
        .track
        .as_deref()
        .map(|track| board.track(Some(track)))
        .transpose()?;
    let offset = clamp_page_offset(params.offset) as usize;
    let (data, total) = board
        .page(track, clamp_page_limit(params.limit) as usize, offset)
        .await?;
    let untracked = board.untracked_tags()?;
    Ok(Json(PaginatedReleaseList {
        meta: PaginationMeta {
            has_more: offset + data.len() < total,
            total:    i64::try_from(total).ok(),
        },
        data,
        untracked_tags: UntrackedTags {
            total: u32::try_from(untracked.len()).unwrap_or(u32::MAX),
            data:  untracked.into_iter().take(MAX_UNTRACKED_TAGS).collect(),
        },
    })
    .into_response())
}

async fn create_release(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(draft): Json<ReleaseDraft>,
) -> Result<Response, ApiError> {
    authorize(&user, ReleaseAction::Plan)?;
    let project = load_project(&state, id).await?;
    let board = Board::load(&state, &project, false).await?;
    let track = board.track(draft.track.as_deref())?;
    let version = match draft.version {
        Some(version) => track
            .parse_version(&version)
            .map_err(|err| releases::invalid_version(&err))?
            .to_string(),
        None => board.suggested_version(track),
    };
    let tag = track.tag_of(&version);
    if board.tag_exists(&tag) {
        return Err(releases::tag_exists_error(&tag));
    }
    let record = state
        .release_store()
        .create(
            &project.id,
            NewRelease {
                track_id: track.id.clone(),
                version,
                name: draft.name,
                target_date: draft.target_date,
            },
            Principal::User(user),
            Utc::now(),
        )
        .await?;
    tracing::info!(project = %project.id, release = %record.id, %tag, "Release planned");
    state.notify_automation_scheduler();
    let release = load_release(&state, &project, record.id.as_str()).await?;
    Ok(release_response(StatusCode::CREATED, release))
}

async fn get_release(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path((id, release)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let project = load_project(&state, id).await?;
    let release = load_release(&state, &project, &release).await?;
    Ok(release_response(StatusCode::OK, release))
}

async fn replace_release(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, reference)): Path<(String, String)>,
    Json(replacement): Json<ReleaseReplace>,
) -> Result<Response, ApiError> {
    authorize(&user, ReleaseAction::Plan)?;
    let project = load_project(&state, id).await?;
    let id = record_id(&state, &project, &reference).await?;
    let expected: ReleaseRevision = parse_required_if_match(&headers, "release", &id)?;
    let _held = releases::hold(&state, &id).await;
    let board = Board::load(&state, &project, false).await?;
    let record = board
        .record(id.as_str())
        .ok_or_else(|| releases::release_not_found(&reference))?;
    let changes_version = replacement.version.trim() != record.version;
    let cancels = replacement.cancelled && record.cancelled_at.is_none();
    if cancels && record.cut.is_some() {
        authorize(&user, ReleaseAction::Cut)?;
    }
    if changes_version || cancels {
        board.require_open(record)?;
    }
    if changes_version {
        let track = board.track(Some(record.track_id.as_str()))?;
        let version = track
            .parse_version(&replacement.version)
            .map_err(|err| releases::invalid_version(&err))?;
        let tag = track.tag_of(&version.to_string());
        if board.tag_exists(&tag) {
            return Err(releases::tag_exists_error(&tag));
        }
    }
    state
        .release_store()
        .replace(&project.id, &id, &expected, replacement, Utc::now())
        .await?;
    state.notify_automation_scheduler();
    let release = load_release(&state, &project, id.as_str()).await?;
    Ok(release_response(StatusCode::OK, release))
}

async fn delete_release(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, reference)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    authorize(&user, ReleaseAction::Plan)?;
    let project = load_project(&state, id).await?;
    let id = record_id(&state, &project, &reference).await?;
    let expected: ReleaseRevision = parse_required_if_match(&headers, "release", &id)?;
    let _held = releases::hold(&state, &id).await;
    let record = state
        .release_store()
        .get(&project.id, &id)
        .await?
        .ok_or_else(|| releases::release_not_found(&reference))?;
    releases::require_idle(&state, &record).await?;
    state
        .release_store()
        .delete(&project.id, &id, &expected)
        .await?;
    tracing::info!(project = %project.id, release = %id, "Release deleted");
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn cut_release(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, reference)): Path<(String, String)>,
    body: Option<Json<CutReleaseRequest>>,
) -> Result<Response, Response> {
    let refuse = |err: ApiError| err.into_response();
    authorize(&user, ReleaseAction::Cut).map_err(refuse)?;
    let project = load_project(&state, id).await.map_err(refuse)?;
    let id = record_id(&state, &project, &reference)
        .await
        .map_err(refuse)?;
    let (base_tag, from_branch, trigger) = body.map_or((None, false, None), |Json(body)| {
        (body.base_tag, body.from_branch, body.trigger)
    });
    let request = CutRequest {
        source: if from_branch {
            CutSource::Branch
        } else {
            CutSource::Track
        },
        base_tag,
        trigger: trigger_label(trigger),
    };
    // On its own task: a client that goes away must not leave a run that was
    // started and not recorded.
    let cutting = {
        let (state, project, id) = (Arc::clone(&state), project.clone(), id.clone());
        tokio::spawn(async move {
            let _held = releases::hold(&state, &id).await;
            Box::pin(releases::cut(
                Arc::clone(&state),
                &project,
                &id,
                request,
                Principal::User(user),
                headers,
            ))
            .await
        })
    };
    cutting.await.map_err(|err| {
        tracing::error!(error = %err, project = %project.id, release = %id, "Cutting a release panicked");
        refuse(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the release could not be cut",
        ))
    })??;
    let release = load_release(&state, &project, id.as_str())
        .await
        .map_err(refuse)?;
    Ok(release_response(StatusCode::CREATED, release))
}

/// The `fabro.trigger` label of a run that a request starts.
fn trigger_label(trigger: Option<ProjectRunTrigger>) -> &'static str {
    match trigger.unwrap_or(ProjectRunTrigger::Api) {
        ProjectRunTrigger::Web => "web",
        ProjectRunTrigger::Api => "api",
        ProjectRunTrigger::Mcp => "mcp",
    }
}

async fn promote_release(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, reference)): Path<(String, String)>,
    body: Option<Json<PromoteReleaseRequest>>,
) -> Result<Response, Response> {
    let refuse = |err: ApiError| err.into_response();
    authorize(&user, ReleaseAction::Cut).map_err(refuse)?;
    let project = load_project(&state, id).await.map_err(refuse)?;
    let (track, base_tag, trigger) = body.map_or((None, None, None), |Json(body)| {
        (body.track, body.base_tag, body.trigger)
    });
    let request = PromoteRequest {
        track,
        base_tag,
        trigger: trigger_label(trigger),
    };
    // On its own task, as a cut is.
    let promoting = {
        let (state, project) = (Arc::clone(&state), project.clone());
        tokio::spawn(async move {
            Box::pin(promotion::promote(
                state,
                &project,
                &reference,
                request,
                Principal::User(user),
                headers,
            ))
            .await
        })
    };
    let promoted = promoting.await.map_err(|err| {
        tracing::error!(error = %err, project = %project.id, "Promoting a release panicked");
        refuse(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the release could not be promoted",
        ))
    })??;
    let release = load_release(&state, &project, promoted.as_str())
        .await
        .map_err(refuse)?;
    Ok(release_response(StatusCode::CREATED, release))
}

async fn roll_back_release(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, reference)): Path<(String, String)>,
    body: Option<Json<RollbackReleaseRequest>>,
) -> Result<Response, Response> {
    let refuse = |err: ApiError| err.into_response();
    authorize(&user, ReleaseAction::Rollback).map_err(refuse)?;
    let project = load_project(&state, id).await.map_err(refuse)?;
    let (to, trigger) = body.map_or((None, None), |Json(body)| (body.to, body.trigger));
    let request = RollbackRequest {
        to,
        trigger: trigger_label(trigger),
    };
    // On its own task, as a cut is.
    let starting = {
        let (state, project) = (Arc::clone(&state), project.clone());
        tokio::spawn(async move {
            Box::pin(rollback::start(
                state,
                &project,
                &reference,
                request,
                Principal::User(user),
                headers,
            ))
            .await
        })
    };
    let tag = starting.await.map_err(|err| {
        tracing::error!(error = %err, project = %project.id, "Starting a rollback panicked");
        refuse(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the rollback could not be started",
        ))
    })??;
    let release = load_release(&state, &project, &tag).await.map_err(refuse)?;
    Ok(release_response(StatusCode::CREATED, release))
}

async fn list_release_deployments(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path((id, release)): Path<(String, String)>,
    ExtraQuery(params): ExtraQuery<DeploymentParams>,
) -> Result<Response, ApiError> {
    let project = load_project(&state, id).await?;
    let board = Board::load(&state, &project, params.refresh).await?;
    Ok(Json(board.release_deployments(&release)?).into_response())
}

/// The id of the recorded release that `reference` names. An id is read from
/// the store alone; a tag needs the tracks too. A release without a record is
/// not found: there is nothing of it to change.
pub(super) async fn record_id(
    state: &AppState,
    project: &Project,
    reference: &str,
) -> Result<ReleaseId, ApiError> {
    if let Ok(id) = reference.parse() {
        return Ok(id);
    }
    let store = state.release_store();
    let tracks = store.tracks(&project.id, Utc::now()).await?;
    let records = store.list(&project.id).await?;
    records
        .into_iter()
        .find(|record| releases::release_tag(&tracks, record).is_ok_and(|tag| tag == reference))
        .map(|record| record.id)
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                format!("Fabro has no record of release {reference}"),
                "release_not_found",
            )
        })
}

async fn load_release(
    state: &AppState,
    project: &Project,
    reference: &str,
) -> Result<Release, ApiError> {
    Board::load(state, project, false)
        .await?
        .release(reference)
        .await
}

fn track_response(status: StatusCode, track: ReleaseTrack) -> Response {
    let revision = track.revision.clone();
    json_with_etag_response(status, "release track", &revision, track)
}

/// A release without a record has no revision, and so no ETag.
fn release_response(status: StatusCode, release: Release) -> Response {
    match release.revision.clone() {
        Some(revision) => json_with_etag_response(status, "release", &revision, release),
        None => (status, Json(release)).into_response(),
    }
}

#[cfg(test)]
#[path = "releases_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "release_deployment_tests.rs"]
mod deployment_tests;

#[cfg(test)]
#[path = "release_metrics_tests.rs"]
mod metrics_tests;

#[cfg(test)]
#[path = "integration_branch_tests.rs"]
mod integration_branch_tests;
