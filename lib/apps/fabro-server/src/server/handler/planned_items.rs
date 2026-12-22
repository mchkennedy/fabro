//! The items planned into a project's releases, and their runs.
//!
//! Every handler asks the project's planning provider, and serves what it
//! answers with what Fabro knows about the item's runs.

use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::routing::delete;
use axum_extra::extract::Query as ExtraQuery;
use chrono::Utc;
use fabro_api::types::{AttachPlannedItemRunRequest, PlannedItemListResponse, PlannedItemRef};
use fabro_project::Project;
use fabro_release::{
    PlannedItem, PlannedItemChange, PlannedItemDraft, PlannedItemKey, PlannedItemQuery,
    PlanningError, ReleaseAction, ReleaseId, RunLink,
};
use fabro_types::{Principal, RepositoryProvider, RunId};
use serde_json::{Map, Value};

use super::super::releases::Board;
use super::super::releases::planning::{self, Planning};
use super::super::{
    ApiError, AppState, IntoResponse, Json, Path, RequiredUser, Response, Router, State,
    StatusCode, get, post,
};
use super::projects::{ProjectLaunch, load_catalog, load_project};
use super::releases::{authorize, authorize_principal, record_id};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/projects/{id}/planned-items",
            get(list_planned_items).post(create_planned_item),
        )
        .route(
            "/projects/{id}/planned-items/{key}",
            get(get_planned_item)
                .patch(update_planned_item)
                .delete(delete_planned_item),
        )
        .route(
            "/projects/{id}/planned-items/{key}/runs",
            post(attach_planned_item_run),
        )
        .route(
            "/projects/{id}/planned-items/{key}/runs/{run_id}",
            delete(detach_planned_item_run),
        )
}

#[derive(serde::Deserialize)]
struct ListPlannedItemsParams {
    #[serde(default)]
    release:     Option<String>,
    #[serde(default)]
    unscheduled: bool,
}

async fn list_planned_items(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    ExtraQuery(params): ExtraQuery<ListPlannedItemsParams>,
) -> Result<Response, ApiError> {
    let project = load_project(&state, id).await?;
    let query = match (params.release, params.unscheduled) {
        (Some(_), true) => {
            return Err(ApiError::bad_request(
                "give release or unscheduled, and not both",
            ));
        }
        (Some(reference), false) => {
            let release = record_id(&state, &project, &reference).await?;
            require_release(&state, &project, &release).await?;
            PlannedItemQuery::Releases(vec![release])
        }
        (None, true) => PlannedItemQuery::Unscheduled,
        (None, false) => PlannedItemQuery::All,
    };
    let planning = Planning::of(&state, &project);
    let items = planning.list(&query).await?;
    let board = Board::load(&state, &project, false).await;
    let described =
        planning::describe_items(&state, &project, &planning, board.as_ref(), items).await?;
    Ok(Json(PlannedItemListResponse {
        provider:       planning.id.to_string(),
        capabilities:   planning.capabilities(),
        data:           described.data,
        delivery_error: described.delivery_error,
    })
    .into_response())
}

async fn create_planned_item(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Result<Json<PlannedItemDraft>, JsonRejection>,
) -> Result<Response, ApiError> {
    authorize(&user, ReleaseAction::Plan)?;
    let project = load_project(&state, id).await?;
    let draft = parsed(body)?;
    require_open_release(&state, &project, draft.release.as_ref()).await?;
    let planning = Planning::of(&state, &project);
    let item = planning.create(draft).await?;
    tracing::info!(project = %project.id, item = %item.key, "Planned item created");
    item_response(&state, &project, &planning, item, StatusCode::CREATED).await
}

async fn get_planned_item(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path((id, key)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let project = load_project(&state, id).await?;
    let planning = Planning::of(&state, &project);
    let item = planning.get(&parse_key(&key)?).await?;
    item_response(&state, &project, &planning, item, StatusCode::OK).await
}

async fn update_planned_item(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Path((id, key)): Path<(String, String)>,
    body: Result<Json<PlannedItemChange>, JsonRejection>,
) -> Result<Response, ApiError> {
    authorize(&user, ReleaseAction::Plan)?;
    let project = load_project(&state, id).await?;
    let key = parse_key(&key)?;
    let change = parsed(body)?;
    let planning = Planning::of(&state, &project);
    if let Some(Some(release)) = &change.release {
        // An item can be reordered within a release that is out.
        let current = planning.get(&key).await?;
        if current.release.as_ref() != Some(release) {
            require_open_release(&state, &project, Some(release)).await?;
        }
    }
    let item = planning.update(&key, change).await?;
    item_response(&state, &project, &planning, item, StatusCode::OK).await
}

async fn delete_planned_item(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Path((id, key)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    authorize(&user, ReleaseAction::Plan)?;
    let project = load_project(&state, id).await?;
    let key = parse_key(&key)?;
    let planning = Planning::of(&state, &project);
    planning.delete(&key).await?;
    state
        .release_store()
        .forget_item(&project.id, planning.id, &key)
        .await?;
    tracing::info!(project = %project.id, item = %key, "Planned item deleted");
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn attach_planned_item_run(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Path((id, key)): Path<(String, String)>,
    body: Result<Json<AttachPlannedItemRunRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    authorize(&user, ReleaseAction::Plan)?;
    let project = load_project(&state, id).await?;
    let run_id = parse_run_id(&parsed(body)?.run_id)?;
    let planning = Planning::of(&state, &project);
    let item = planning.get(&parse_key(&key)?).await?;
    require_run_of(&state, &project, run_id).await?;
    link(
        &state,
        &project,
        &planning,
        &item,
        run_id,
        RunLink::Attached,
    )
    .await?;
    item_response(&state, &project, &planning, item, StatusCode::OK).await
}

async fn detach_planned_item_run(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Path((id, key, run_id)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    authorize(&user, ReleaseAction::Plan)?;
    let project = load_project(&state, id).await?;
    let run_id = parse_run_id(&run_id)?;
    let planning = Planning::of(&state, &project);
    let item = planning.get(&parse_key(&key)?).await?;
    link(
        &state,
        &project,
        &planning,
        &item,
        run_id,
        RunLink::Detached,
    )
    .await?;
    item_response(&state, &project, &planning, item, StatusCode::OK).await
}

/// The body, or what is wrong with it. A value of the right form that cannot
/// be one of its field, such as a release id, is as malformed as the rest.
fn parsed<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    body.map(|Json(body)| body)
        .map_err(|rejection| ApiError::bad_request(rejection.body_text()))
}

fn parse_key(key: &str) -> Result<PlannedItemKey, ApiError> {
    key.parse().map_err(|_| {
        ApiError::with_code(
            StatusCode::NOT_FOUND,
            "planned item not found",
            "planned_item_not_found",
        )
    })
}

fn parse_run_id(id: &str) -> Result<RunId, ApiError> {
    id.parse().map_err(|_| run_not_found(id))
}

fn run_not_found(id: &str) -> ApiError {
    ApiError::with_code(
        StatusCode::NOT_FOUND,
        format!("run not found: {id}"),
        "run_not_found",
    )
}

async fn item_response(
    state: &AppState,
    project: &Project,
    planning: &Planning,
    item: PlannedItem,
    status: StatusCode,
) -> Result<Response, ApiError> {
    let item = planning::describe_one(state, project, planning, item).await?;
    Ok((status, Json(item)).into_response())
}

async fn require_release(
    state: &AppState,
    project: &Project,
    id: &ReleaseId,
) -> Result<fabro_release::ReleaseRecord, ApiError> {
    state
        .release_store()
        .get(&project.id, id)
        .await?
        .ok_or_else(|| super::super::releases::release_not_found(id.as_str()))
}

/// Refuse a release that nothing can be planned into any more. A tag that
/// GitHub cannot be asked about is not held against it: planning goes on
/// while GitHub is down.
pub(super) async fn require_open_release(
    state: &AppState,
    project: &Project,
    id: Option<&ReleaseId>,
) -> Result<(), ApiError> {
    let Some(id) = id else {
        return Ok(());
    };
    let record = require_release(state, project, id).await?;
    let open = match Board::load(state, project, false).await {
        Ok(board) => board.is_open(id),
        Err(_) => record.cancelled_at.is_none() && record.settled_at.is_none(),
    };
    if open {
        return Ok(());
    }
    Err(ApiError::with_code(
        StatusCode::CONFLICT,
        format!(
            "release {} is published or cancelled; nothing can be planned into it",
            record.version
        ),
        "release_closed",
    ))
}

async fn require_run_of(
    state: &AppState,
    project: &Project,
    run_id: RunId,
) -> Result<(), ApiError> {
    let run = state
        .stores
        .run_summaries
        .get(&run_id, Utc::now())
        .await
        .map_err(|err| {
            tracing::error!(error = %err, %run_id, "Reading a run failed");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the run could not be read",
            )
        })?
        .ok_or_else(|| run_not_found(&run_id.to_string()))?;
    let ours = run.repository.is_some_and(|repository| {
        repository.provider == RepositoryProvider::Github
            && repository.name.eq_ignore_ascii_case(&project.repository)
    });
    if ours {
        return Ok(());
    }
    Err(ApiError::with_code(
        StatusCode::UNPROCESSABLE_ENTITY,
        format!("run {run_id} is not on {}", project.repository),
        "run_of_another_repository",
    ))
}

async fn link(
    state: &AppState,
    project: &Project,
    planning: &Planning,
    item: &PlannedItem,
    run_id: RunId,
    link: RunLink,
) -> Result<(), ApiError> {
    state
        .release_store()
        .link_run(
            &project.id,
            planning.id,
            &item.key,
            &run_id,
            link,
            Utc::now(),
        )
        .await?;
    Ok(())
}

/// The item a run is started for.
pub(super) struct LaunchedItem {
    planning: Planning,
    item:     PlannedItem,
}

/// Find the item `reference` names, and give the workflow what it can use of
/// it: `slug`, and `request` for a workflow that is asked in words. What the
/// caller gave stays, and an input the workflow does not have is not given.
pub(super) async fn prepare_launch(
    state: &AppState,
    project: &Project,
    actor: &Principal,
    reference: PlannedItemRef,
    launch: &mut ProjectLaunch,
) -> Result<LaunchedItem, ApiError> {
    authorize_principal(actor, ReleaseAction::Plan)?;
    let planning = Planning::of(state, project);
    let key = parse_key(&reference.key)?;
    if reference.provider != planning.id {
        return Err(PlanningError::NotFound { key }.into());
    }
    let item = planning.get(&key).await?;
    if let Some(branch) = integration_branch(state, project, &item).await? {
        launch.branch = Some(branch);
    }
    let catalog = load_catalog(state, project, false).await?;
    let workflow = catalog
        .workflows
        .iter()
        .find(|workflow| workflow.slug == launch.workflow);
    // An unknown workflow is for the launch to refuse.
    if let Some(workflow) = workflow {
        let has = |name: &str| workflow.inputs.iter().any(|input| input.name == name);
        fill_inputs(&mut launch.inputs, &item, has);
    }
    Ok(LaunchedItem { planning, item })
}

/// The integration branch a run for `item` works on: the branch its release
/// was cut from, or else its release's track's branch. `None` when the item
/// is in no release, or its release is on the default branch; then the run
/// goes where the caller asked, as any other run.
async fn integration_branch(
    state: &AppState,
    project: &Project,
    item: &PlannedItem,
) -> Result<Option<String>, ApiError> {
    let Some(release) = &item.release else {
        return Ok(None);
    };
    let store = state.release_store();
    let Some(record) = store.get(&project.id, release).await? else {
        return Ok(None);
    };
    if let Some(cut) = &record.cut {
        return Ok(cut.branch.clone());
    }
    let tracks = store.tracks(&project.id, Utc::now()).await?;
    Ok(tracks
        .into_iter()
        .find(|track| track.id == record.track_id)
        .and_then(|track| track.branch)
        .filter(|branch| *branch != project.default_branch))
}

fn fill_inputs(inputs: &mut Map<String, Value>, item: &PlannedItem, has: impl Fn(&str) -> bool) {
    let request = match &item.url {
        Some(url) => format!("{}\n\n{url}", item.title),
        None => item.title.clone(),
    };
    for (name, value) in [("slug", item.slug.clone()), ("request", Some(request))] {
        let given = inputs.get(name).is_some_and(|value| !value.is_null());
        if let (Some(value), true, false) = (value, has(name), given) {
            inputs.insert(name.to_string(), Value::String(value));
        }
    }
}

impl LaunchedItem {
    /// Record that `run_id` was started for the item. The run exists, so a
    /// failure is logged; the run can be attached by hand.
    pub(super) async fn started(&self, state: &AppState, project: &Project, run_id: RunId) {
        let linked = link(
            state,
            project,
            &self.planning,
            &self.item,
            run_id,
            RunLink::Started,
        )
        .await;
        if let Err(err) = linked {
            tracing::error!(
                error = %err,
                project = %project.id,
                item = %self.item.key,
                %run_id,
                "A run was started for a planned item and could not be linked to it"
            );
        }
    }
}

#[cfg(test)]
#[path = "planned_items_tests.rs"]
mod tests;
