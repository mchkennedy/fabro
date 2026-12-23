//! Demo projects over the demo runs' repositories. Writes are acknowledged
//! but never stored.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{TimeZone as _, Utc};
use fabro_api::types::{
    CreateProjectRunRequest, ProjectWorkflow, ProjectWorkflowCatalog, ProjectWorkflowInput,
    ProjectWorkflowSetup,
};
use fabro_project::{
    Project, ProjectDraft, ProjectId, ProjectReplace, ProjectRevision, ProjectSettings,
};
use fabro_types::{AuthMethod, IdpIdentity, Principal};
use serde_json::json;

use super::{paginated_response, planned_items, releases, runs};
use crate::error::ApiError;
use crate::principal_middleware::RequiredUser;
use crate::server::{AppState, PaginationParams};

pub(super) fn demo_principal() -> Principal {
    Principal::user(
        IdpIdentity::new("fabro:demo", "demo").expect("demo identity should be valid"),
        "demo".to_string(),
        AuthMethod::DevToken,
    )
}

fn project(id: &str, name: &str, repository: &str) -> Project {
    let at = Utc
        .with_ymd_and_hms(2026, 3, 1, 9, 0, 0)
        .single()
        .expect("demo timestamp is valid");
    Project {
        id:             ProjectId::new(id).expect("demo project id is valid"),
        revision:       ProjectRevision::from_bytes(id.as_bytes()),
        name:           name.to_string(),
        repository:     repository.to_string(),
        default_branch: "main".to_string(),
        environment_id: "default".to_string(),
        settings:       ProjectSettings::default(),
        run_as:         None,
        created_by:     demo_principal(),
        created_at:     at,
        updated_at:     at,
    }
}

pub(crate) fn projects() -> Vec<Project> {
    let mut api = project("api-server", "API server", "demo/api-server");
    api.settings.slack.channel_id = Some("C0DEMO01".to_string());
    api.settings.slack.channel_name = Some("api-server".to_string());
    vec![
        api,
        project("web-dashboard", "Web dashboard", "demo/web-dashboard"),
    ]
}

pub(super) fn find(id: &str) -> Result<Project, ApiError> {
    projects()
        .into_iter()
        .find(|project| project.id.as_str() == id)
        .ok_or_else(|| ApiError::not_found(format!("project not found: {id}")))
}

#[derive(serde::Deserialize)]
pub(crate) struct ListProjectsParams {
    #[serde(default)]
    repository: Option<String>,
}

pub(crate) async fn list_projects(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Query(params): Query<ListProjectsParams>,
) -> Response {
    let data: Vec<Project> = projects()
        .into_iter()
        .filter(|project| {
            params
                .repository
                .as_deref()
                .is_none_or(|repository| repository.eq_ignore_ascii_case(&project.repository))
        })
        .collect();
    Json(json!({ "data": data })).into_response()
}

pub(crate) async fn get_project(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    Ok(Json(find(&id)?).into_response())
}

pub(crate) async fn create_project(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Json(draft): Json<ProjectDraft>,
) -> Result<Response, ApiError> {
    let repository = fabro_project::canonical_repository(&draft.repository)
        .map_err(|err| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, err.to_string()))?;
    let id = draft
        .id
        .unwrap_or_else(|| fabro_project::default_project_id(&repository));
    let mut created = project(
        id.as_str(),
        draft.name.as_deref().unwrap_or(id.as_str()),
        &repository,
    );
    created.default_branch = draft.default_branch;
    created.environment_id = draft.environment_id;
    created.settings = draft.settings.unwrap_or_default();
    Ok((StatusCode::CREATED, Json(created)).into_response())
}

pub(crate) async fn replace_project(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(replace): Json<ProjectReplace>,
) -> Result<Response, ApiError> {
    let mut project = find(&id)?;
    project.name = replace.name;
    project.default_branch = replace.default_branch;
    project.environment_id = replace.environment_id;
    project.settings = replace.settings;
    Ok(Json(project).into_response())
}

pub(crate) async fn delete_project(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    find(&id)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub(crate) async fn list_project_runs(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(pagination): Query<PaginationParams>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let data = runs::summaries()
        .into_iter()
        .filter(|run| {
            run.repository
                .as_ref()
                .is_some_and(|repository| repository.name.eq_ignore_ascii_case(&project.repository))
        })
        .collect();
    Ok(paginated_response(data, &pagination))
}

fn input(name: &str, default: serde_json::Value, required: bool) -> ProjectWorkflowInput {
    ProjectWorkflowInput {
        name: name.to_string(),
        default,
        required,
    }
}

fn demo_catalog(project: &Project) -> ProjectWorkflowCatalog {
    let request_inputs = || {
        vec![
            input("issue_number", json!(""), false),
            input("request", serde_json::Value::Null, true),
        ]
    };
    ProjectWorkflowCatalog {
        setup:     ProjectWorkflowSetup::Ready,
        branch:    project.default_branch.clone(),
        commit:    "4f1c2a9e8b7d6c5f4e3d2c1b0a9f8e7d6c5b4a39".to_string(),
        workflows: vec![
            ProjectWorkflow {
                slug:         "brief".to_string(),
                description:  Some(
                    "Investigate a request and report findings, assumptions and unknowns"
                        .to_string(),
                ),
                inputs:       request_inputs(),
                pull_request: None,
            },
            ProjectWorkflow {
                slug:         "explore".to_string(),
                description:  Some(
                    "Compare options with cheap spikes and write up the decision".to_string(),
                ),
                inputs:       request_inputs(),
                pull_request: None,
            },
            ProjectWorkflow {
                slug:         "implement".to_string(),
                description:  Some("Implement an approved plan".to_string()),
                inputs:       vec![input("slug", serde_json::Value::Null, true)],
                pull_request: None,
            },
        ],
    }
}

pub(crate) async fn list_project_workflows(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    Ok(Json(demo_catalog(&project)).into_response())
}

pub(crate) async fn create_project_run(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(mut request): Json<CreateProjectRunRequest>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    if let Some(reference) = &request.planned_item {
        let item = planned_items::find_item(&project, &reference.key)?;
        let inputs = &mut request.inputs;
        inputs.entry("request").or_insert_with(|| json!(item.title));
        if let Some(slug) = item.slug {
            inputs.entry("slug").or_insert_with(|| json!(slug));
        }
    }
    let catalog = demo_catalog(&project);
    let Some(workflow) = catalog
        .workflows
        .iter()
        .find(|workflow| workflow.slug == request.workflow)
    else {
        return Err(ApiError::with_code(
            StatusCode::NOT_FOUND,
            format!("workflow {} is not on the default branch", request.workflow),
            "workflow_not_found",
        ));
    };
    let missing = crate::project_catalog::missing_inputs(workflow, &request.inputs);
    if !missing.is_empty() {
        return Err(ApiError::with_code(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("missing required input: {}", missing.join(", ")),
            "missing_input",
        ));
    }
    Ok((
        StatusCode::CREATED,
        Json(json!({"id": "demo-run-new", "status": "submitted", "created_at": "2026-03-06T14:30:00Z"})),
    )
        .into_response())
}

#[derive(serde::Deserialize)]
pub(crate) struct AttentionParams {
    #[serde(default)]
    mine: bool,
}

fn demo_attention(projects: &[Project], mine: bool) -> Vec<fabro_api::types::AttentionItem> {
    if mine {
        // Demo runs are not started by the demo caller.
        return Vec::new();
    }
    let runs = [runs::summaries(), releases::run_summaries()].concat();
    let mut items = crate::project_attention::attention_items(&runs, projects, None, Utc::now());
    for item in &mut items {
        let release = item.run_id.as_deref().and_then(|run| {
            projects
                .iter()
                .find_map(|project| releases::release_of_run(project, run))
        });
        if let Some((release_id, rollback)) = release {
            item.release_id = Some(release_id);
            item.rollback = rollback;
        }
    }
    items.extend(projects.iter().filter_map(releases::due_release));
    items.extend(projects.iter().filter_map(releases::approved_release));
    items.sort_by_key(|item| std::cmp::Reverse(item.at));
    items
}

pub(crate) async fn list_project_attention(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(params): Query<AttentionParams>,
) -> Result<Response, ApiError> {
    let project = find(&id)?;
    let data = demo_attention(&[project], params.mine);
    Ok(Json(fabro_api::types::AttentionListResponse { data }).into_response())
}

pub(crate) async fn list_attention(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Query(params): Query<AttentionParams>,
) -> Result<Response, ApiError> {
    let data = demo_attention(&projects(), params.mine);
    Ok(Json(fabro_api::types::AttentionListResponse { data }).into_response())
}
