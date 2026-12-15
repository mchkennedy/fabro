//! Team projects: a GitHub repository registered with the server, and the
//! runs on it.

use std::sync::Arc;

use axum::http::HeaderMap;
use axum_extra::extract::Query as ExtraQuery;
use chrono::Utc;
use fabro_project::{
    Project, ProjectDraft, ProjectId, ProjectReplace, ProjectRevision, ProjectStoreError,
};
use fabro_store::RunSummaryListQuery;
use serde::Serialize;

use super::super::{
    ApiError, AppState, IntoResponse, Json, Path, RequiredUser, Response, Router, State,
    StatusCode, get,
};
use super::automations::resolve_git_environment;
use super::{json_with_etag_response, parse_required_if_match, runs};
use crate::principal_middleware::RequiredRunManagementActor;

#[derive(Serialize)]
struct ProjectListResponse {
    data: Vec<Project>,
}

#[derive(serde::Deserialize)]
struct ListProjectsParams {
    #[serde(default)]
    repository: Option<String>,
}

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/projects", get(list_projects).post(create_project))
        .route(
            "/projects/{id}",
            get(get_project).put(replace_project).delete(delete_project),
        )
        .route("/projects/{id}/runs", get(list_project_runs))
}

async fn list_projects(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    ExtraQuery(params): ExtraQuery<ListProjectsParams>,
) -> Result<Response, ApiError> {
    let data = match params.repository.as_deref().map(str::trim) {
        Some(repository) if !repository.is_empty() => state
            .project_store()
            .get_by_repository(repository)
            .await?
            .into_iter()
            .collect(),
        _ => state.project_store().list().await?,
    };
    Ok(Json(ProjectListResponse { data }).into_response())
}

async fn create_project(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Json(mut draft): Json<ProjectDraft>,
) -> Result<Response, ApiError> {
    draft.environment_id = resolve_git_environment(
        state.as_ref(),
        Some(&draft.environment_id),
        StatusCode::UNPROCESSABLE_ENTITY,
        "project",
    )?;
    let project = state
        .project_store()
        .create(draft, fabro_types::Principal::User(user), Utc::now())
        .await?;
    tracing::info!(project = %project.id, repository = %project.repository, "Project created");
    Ok(project_with_etag_response(StatusCode::CREATED, project))
}

async fn get_project(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let project = load_project(&state, id).await?;
    Ok(project_with_etag_response(StatusCode::OK, project))
}

async fn replace_project(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(mut replacement): Json<ProjectReplace>,
) -> Result<Response, ApiError> {
    let id = parse_path_id(id)?;
    let expected: ProjectRevision = parse_required_if_match(&headers, "project", &id)?;
    replacement.environment_id = resolve_git_environment(
        state.as_ref(),
        Some(&replacement.environment_id),
        StatusCode::UNPROCESSABLE_ENTITY,
        "project",
    )?;
    let project = state
        .project_store()
        .replace(&id, &expected, replacement, Utc::now())
        .await?;
    Ok(project_with_etag_response(StatusCode::OK, project))
}

async fn delete_project(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let id = parse_path_id(id)?;
    let expected: ProjectRevision = parse_required_if_match(&headers, "project", &id)?;
    state.project_store().delete(&id, &expected).await?;
    tracing::info!(project = %id, "Project deleted");
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn list_project_runs(
    _auth: RequiredRunManagementActor,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    ExtraQuery(params): ExtraQuery<runs::ListRunsParams>,
) -> Response {
    let project = match load_project(&state, id).await {
        Ok(project) => project,
        Err(err) => return err.into_response(),
    };
    let query = RunSummaryListQuery {
        repository: Some(project.repository),
        ..params.summary_query()
    };
    runs::run_summary_page_response(&state, &query).await
}

/// Load a project by its path id: `400` for an id that cannot be one, `404`
/// for an unknown one.
pub(in crate::server) async fn load_project(
    state: &AppState,
    id: String,
) -> Result<Project, ApiError> {
    let id = parse_path_id(id)?;
    state
        .project_store()
        .get(&id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("project not found: {id}")))
}

fn parse_path_id(id: String) -> Result<ProjectId, ApiError> {
    ProjectId::new(id).map_err(|err| ApiError::bad_request(format!("invalid project id: {err}")))
}

fn project_with_etag_response(status: StatusCode, project: Project) -> Response {
    let revision = project.revision.clone();
    json_with_etag_response(status, "project", &revision, project)
}

impl From<ProjectStoreError> for ApiError {
    fn from(err: ProjectStoreError) -> Self {
        match err {
            ProjectStoreError::NotFound { id } => {
                Self::not_found(format!("project not found: {id}"))
            }
            ProjectStoreError::AlreadyExists { id } => Self::with_code(
                StatusCode::CONFLICT,
                format!("project already exists: {id}"),
                "project_exists",
            ),
            ProjectStoreError::RepositoryTaken { repository } => Self::with_code(
                StatusCode::CONFLICT,
                format!("repository {repository} is already a project"),
                "project_repository_exists",
            ),
            ProjectStoreError::StaleRevision { id, .. } => Self::new(
                StatusCode::CONFLICT,
                format!("project revision is stale: {id}"),
            ),
            ProjectStoreError::Validation { source } => {
                Self::new(StatusCode::UNPROCESSABLE_ENTITY, source.to_string())
            }
            err => {
                tracing::error!(error = ?err, "Project store operation failed");
                Self::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "project store operation failed",
                )
            }
        }
    }
}
