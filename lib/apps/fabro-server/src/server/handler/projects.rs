//! Team projects: a GitHub repository registered with the server, and the
//! runs on it.

use std::collections::HashMap;
use std::sync::Arc;

use axum::http::HeaderMap;
use axum::routing::put;
use axum_extra::extract::Query as ExtraQuery;
use chrono::Utc;
use fabro_api::types::{
    AttentionItem, AttentionListResponse, CreateProjectRunRequest, ProjectRunTrigger,
    ProjectWorkflowCatalog,
};
use fabro_project::{
    Project, ProjectDraft, ProjectId, ProjectReplace, ProjectRevision, ProjectStoreError,
};
use fabro_store::platform_records::ActingUserChange;
use fabro_store::{RunSummaryListQuery, RunSummaryVisibility};
use fabro_types::{
    ActingUser, GitHubRepositorySlug, GitRunTarget, RunId, RunIntent, RunIntentArgs,
};
use fabro_util::error as error_util;
use serde::Serialize;
use tokio::task;

use super::super::releases::attention as release_attention;
use super::super::{
    ApiError, AppState, IntoResponse, Json, Path, RequiredUser, Response, Router, State,
    StatusCode, get, project_integrations,
};
use super::automations::resolve_git_environment;
use super::project_setup::github_host;
use super::{json_with_etag_response, lifecycle, parse_required_if_match, planned_items, runs};
use crate::auth::permissions;
use crate::automation_materializer::{AutomationRunMaterializeInput, RunMaterializeError};
use crate::principal_middleware::RequiredRunManagementActor;
use crate::server::acting_user;
use crate::{project_attention, project_catalog};

#[derive(Serialize)]
struct ProjectListResponse {
    data: Vec<Project>,
}

#[derive(serde::Deserialize)]
struct ListProjectWorkflowsParams {
    #[serde(default)]
    refresh: bool,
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
        .route(
            "/projects/{id}/runs",
            get(list_project_runs).post(create_project_run),
        )
        .route(
            "/projects/{id}/run-as",
            put(take_project_run_as).delete(clear_project_run_as),
        )
        .route("/projects/{id}/workflows", get(list_project_workflows))
        .route("/projects/{id}/attention", get(list_project_attention))
        .route("/projects/{id}/integrations", get(get_project_integrations))
        .route("/attention", get(list_attention))
}

async fn get_project_integrations(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let project = load_project(&state, id).await?;
    let vault = state.stores.vault.snapshot().await.map_err(|err| {
        tracing::error!(error = %err, "Loading integration secrets failed");
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "secret store operation failed",
        )
    })?;
    let integrations = project_integrations::project_integrations(&state, &project, &vault)
        .await
        .map_err(|err| {
            tracing::error!(error = %err, project = %project.id, "Reading project integrations failed");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "reading the project's integrations failed",
            )
        })?;
    Ok(Json(integrations).into_response())
}

#[derive(serde::Deserialize)]
struct AttentionParams {
    #[serde(default)]
    mine: bool,
}

async fn list_project_attention(
    RequiredRunManagementActor(actor): RequiredRunManagementActor,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    ExtraQuery(params): ExtraQuery<AttentionParams>,
) -> Result<Response, ApiError> {
    let project = load_project(&state, id).await?;
    let repository = project.repository.clone();
    let data = attention(&state, &[project], Some(repository), &actor, params.mine).await?;
    Ok(Json(AttentionListResponse { data }).into_response())
}

async fn list_attention(
    RequiredRunManagementActor(actor): RequiredRunManagementActor,
    State(state): State<Arc<AppState>>,
    ExtraQuery(params): ExtraQuery<AttentionParams>,
) -> Result<Response, ApiError> {
    let projects = state.project_store().list().await?;
    let data = attention(&state, &projects, None, &actor, params.mine).await?;
    Ok(Json(AttentionListResponse { data }).into_response())
}

/// Bounds the runs read for attention; newest first, so only runs created
/// long ago past this many waiting runs could be missed.
const ATTENTION_SCAN_LIMIT: u32 = 1000;

/// The attention items on `projects`, from runs on `repository` when given.
pub(in crate::server) async fn attention(
    state: &AppState,
    projects: &[Project],
    repository: Option<String>,
    actor: &fabro_types::Principal,
    mine: bool,
) -> Result<Vec<AttentionItem>, ApiError> {
    if projects.is_empty() {
        return Ok(Vec::new());
    }
    let identity = match (mine, actor) {
        (false, _) => None,
        (true, fabro_types::Principal::User(user)) => Some(&user.identity),
        // Only a person has runs of their own.
        (true, _) => return Ok(Vec::new()),
    };
    let query = RunSummaryListQuery {
        repository,
        visibility: RunSummaryVisibility::Selected {
            statuses: project_attention::ATTENTION_STATUSES.to_vec(),
            archived: false,
        },
        limit: ATTENTION_SCAN_LIMIT,
        ..RunSummaryListQuery::default()
    };
    let now = Utc::now();
    let page = state
        .stores
        .run_summaries
        .list(&query, now)
        .await
        .map_err(|err| {
            tracing::error!(error = %err, "Listing runs for attention failed");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "runs could not be listed",
            )
        })?;
    let mut items = project_attention::attention_items(&page.data, projects, identity, now);
    release_attention::add_releases(state, projects, identity, now, &mut items).await?;
    items.sort_by_key(|item| std::cmp::Reverse(item.at));
    Ok(items)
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
    RequiredUser(user): RequiredUser,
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
        .replace(
            &id,
            &expected,
            replacement,
            Some(&user.identity),
            Utc::now(),
        )
        .await?;
    Ok(project_with_etag_response(StatusCode::OK, project))
}

/// The caller becomes the user the project's GitHub-started runs act for
/// when the sender is not a Fabro user. Nobody can name someone else.
async fn take_project_run_as(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let id = parse_path_id(id)?;
    let run_as = ActingUser::new(user.identity.clone(), user.login.clone());
    let project = state.project_store().set_run_as(&id, Some(&run_as)).await?;
    Ok(project_with_etag_response(StatusCode::OK, project))
}

/// Clear the project's run-as user, for that user or an admin.
async fn clear_project_run_as(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let id = parse_path_id(id)?;
    let Some(current) = state.project_store().get(&id).await? else {
        return Err(ApiError::not_found(format!("project not found: {id}")));
    };
    let is_run_as = current
        .run_as
        .as_ref()
        .is_none_or(|run_as| run_as.identity == user.identity);
    if !is_run_as && !permissions::is_admin(&state, &user).await? {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "only the project's run-as user or an admin can clear it",
            "project_run_as_forbidden",
        ));
    }
    let project = state.project_store().set_run_as(&id, None).await?;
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
    state.project_catalogs.forget(&id);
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

async fn list_project_workflows(
    _auth: RequiredRunManagementActor,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    ExtraQuery(params): ExtraQuery<ListProjectWorkflowsParams>,
) -> Result<Response, ApiError> {
    let project = load_project(&state, id).await?;
    let catalog = load_catalog(&state, &project, params.refresh).await?;
    Ok(Json(catalog).into_response())
}

/// The project's workflow catalog: the cached one while it is fresh, else
/// the default branch read again (and its analysis reused when the head has
/// not moved).
pub(in crate::server) async fn load_catalog(
    state: &AppState,
    project: &Project,
    refresh: bool,
) -> Result<ProjectWorkflowCatalog, ApiError> {
    let cache = &state.project_catalogs;
    if !refresh {
        if let Some(catalog) = cache.fresh(&project.id, &project.default_branch) {
            return Ok(catalog);
        }
    }
    let slug = GitHubRepositorySlug::try_new(&project.repository).ok_or_else(|| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "stored project repository is not owner/name",
        )
    })?;
    let (host, _) = github_host(state).await?;
    let (checkout, commit) = state
        .project_setup
        .checkout(host.as_ref(), &slug, &project.default_branch)
        .await?;
    if !refresh {
        if let Some(catalog) = cache.at_commit(&project.id, &project.default_branch, &commit) {
            return Ok(catalog);
        }
    }
    let root = checkout.path().join("repo");
    let defaults = project_catalog::CatalogRunDefaults {
        run:               state.manifest_run_defaults().as_ref().clone(),
        environments:      state.environment_store().catalog_layer().as_ref().clone(),
        mcp_catalog:       state.mcp_server_store().catalog_settings(),
        acp_agent_catalog: state.acp_agent_store().catalog_settings(),
        environment_id:    project.environment_id.clone(),
    };
    let (setup, workflows) = task::spawn_blocking(move || {
        let read = project_catalog::read_catalog(&root, &defaults);
        drop(checkout);
        read
    })
    .await
    .map_err(|err| {
        tracing::error!(error = %err, "Reading a project workflow catalog panicked");
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the workflow catalog could not be read",
        )
    })?;
    let catalog = ProjectWorkflowCatalog {
        setup,
        branch: project.default_branch.clone(),
        commit,
        workflows,
    };
    cache.store(project.id.clone(), catalog.clone());
    Ok(catalog)
}

async fn create_project_run(
    RequiredRunManagementActor(actor): RequiredRunManagementActor,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(request): Json<CreateProjectRunRequest>,
) -> Result<Response, ApiError> {
    let project = load_project(&state, id).await?;
    let trigger = request.trigger.map_or("api", |trigger| match trigger {
        ProjectRunTrigger::Web => "web",
        ProjectRunTrigger::Api => "api",
        ProjectRunTrigger::Mcp => "mcp",
    });
    let mut launch = ProjectLaunch {
        workflow: request.workflow,
        inputs: request.inputs,
        goal: request.goal,
        title: request.title,
        branch: request.branch,
        sha: None,
        trigger,
    };
    let Some(reference) = request.planned_item else {
        let acting_user = acting_user::start_change(&state, &actor).await;
        return Ok(
            launch_project_run(state, &project, launch, actor, acting_user, headers)
                .await
                .1,
        );
    };
    let item =
        planned_items::prepare_launch(&state, &project, &actor, reference, &mut launch).await?;
    // On its own task: a client that goes away must not leave a run that was
    // started and not linked.
    let acting_user = acting_user::start_change(&state, &actor).await;
    let starting = tokio::spawn(async move {
        let (run_id, response) = Box::pin(launch_project_run(
            Arc::clone(&state),
            &project,
            launch,
            actor,
            acting_user,
            headers,
        ))
        .await;
        if let Some(run_id) = run_id {
            item.started(&state, &project, run_id).await;
        }
        response
    });
    starting.await.map_err(|err| {
        tracing::error!(error = %err, "Starting a run for a planned item panicked");
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the run could not be started",
        )
    })
}

/// What to start on a project, from any entry point.
pub(in crate::server) struct ProjectLaunch {
    pub(in crate::server) workflow: String,
    pub(in crate::server) inputs:   serde_json::Map<String, serde_json::Value>,
    pub(in crate::server) goal:     Option<String>,
    pub(in crate::server) title:    Option<String>,
    pub(in crate::server) branch:   Option<String>,
    /// The commit of `branch` to run on; `None` for its head.
    pub(in crate::server) sha:      Option<String>,
    /// The `fabro.trigger` label: `web`, `api`, `mcp`, `github` or `slack`.
    pub(in crate::server) trigger:  &'static str,
}

/// Start `launch` on `project`: check the workflow and its inputs against the
/// catalog, materialize it with the workflow files pinned to the default
/// branch commit the catalog was read at, create the run and queue it to
/// start, acting for `acting_user`.
pub(in crate::server) async fn launch_project_run(
    state: Arc<AppState>,
    project: &Project,
    launch: ProjectLaunch,
    actor: fabro_types::Principal,
    acting_user: ActingUserChange,
    headers: HeaderMap,
) -> (Option<RunId>, Response) {
    match prepare_project_run(&state, project, launch).await {
        Ok((run_id, intent)) => {
            let response = Box::pin(runs::create_run_from_intent(
                Arc::clone(&state),
                runs::CreateRunFromIntentRequest {
                    intent,
                    explicit_run_id: Some(run_id),
                    actor: actor.clone(),
                    headers,
                    automation: None,
                },
            ))
            .await;
            if response.status().is_success() {
                if let Err(err) =
                    lifecycle::queue_run_start(state.as_ref(), run_id, false, actor, acting_user)
                        .await
                {
                    tracing::warn!(
                        %run_id,
                        project = %project.id,
                        error = ?err,
                        "Created project run but failed to start it",
                    );
                } else {
                    tracing::info!(%run_id, project = %project.id, "Project run started");
                }
                return (Some(run_id), response);
            }
            (None, response)
        }
        Err(err) => (None, err.into_response()),
    }
}

async fn prepare_project_run(
    state: &AppState,
    project: &Project,
    launch: ProjectLaunch,
) -> Result<(RunId, RunIntent), ApiError> {
    let catalog = load_catalog(state, project, false).await?;
    let Some(workflow) = catalog
        .workflows
        .iter()
        .find(|workflow| workflow.slug == launch.workflow)
    else {
        return Err(ApiError::with_code(
            StatusCode::NOT_FOUND,
            format!(
                "workflow {} is not on the default branch of {}",
                launch.workflow, project.repository
            ),
            "workflow_not_found",
        ));
    };
    let missing = project_catalog::missing_inputs(workflow, &launch.inputs);
    if !missing.is_empty() {
        return Err(ApiError::with_code(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("missing required input: {}", missing.join(", ")),
            "missing_input",
        ));
    }
    let environment_id = resolve_git_environment(
        state,
        Some(&project.environment_id),
        StatusCode::CONFLICT,
        "project",
    )?;
    let branch = launch
        .branch
        .map(|branch| branch.trim().to_string())
        .filter(|branch| !branch.is_empty())
        .unwrap_or_else(|| project.default_branch.clone());
    let run_id = RunId::new();
    let materialized = state
        .materialize_project_run(AutomationRunMaterializeInput {
            label: format!("project-{}", project.id),
            target: GitRunTarget {
                repo: project.repository.clone(),
                branch,
                tag: None,
                sha: launch.sha,
            },
            workflow_source: Some(GitRunTarget {
                repo:   project.repository.clone(),
                branch: catalog.branch.clone(),
                tag:    None,
                sha:    Some(catalog.commit.clone()),
            }),
            workflow: launch.workflow,
            run_id,
            temp_root: state.automation_temp_root(),
        })
        .await
        .map_err(|err| match err {
            RunMaterializeError::InvalidTarget { .. } => ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "the branch name is not valid",
                "invalid_branch",
            ),
            RunMaterializeError::WorkflowNotFound { .. } => ApiError::with_code(
                StatusCode::NOT_FOUND,
                "the workflow is not on the default branch",
                "workflow_not_found",
            ),
            err => {
                let message = error_util::collect_chain(&err).join(": ");
                ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
            }
        })?;
    let labels = HashMap::from([
        ("fabro.project".to_string(), project.id.to_string()),
        ("fabro.trigger".to_string(), launch.trigger.to_string()),
    ]);
    let mut intent = materialized.into_run_intent(environment_id, RunIntentArgs {
        inputs: launch.inputs.into_iter().collect(),
        labels,
        ..RunIntentArgs::default()
    });
    intent.goal = launch.goal.filter(|goal| !goal.trim().is_empty());
    intent.title = launch.title.filter(|title| !title.trim().is_empty());
    Ok((run_id, intent))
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

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, header};
    use fabro_static::EnvVars;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;
    use crate::project_setup::test_support::{FakeRepoHost, empty_upstream, push_commit};
    use crate::test_support::{
        TestAppStateBuilder, TestAutomationRunMaterializer, build_test_router,
    };

    const BRIEF_TOML: &str = r#"_version = 1
[workflow]
graph = "workflow.fabro"
description = "Investigate a question"
[run.inputs]
issue_number = ""
"#;

    const BRIEF_GRAPH: &str = r#"digraph Brief {
        graph [goal="Answer the request"]
        start [shape=Mdiamond]
        work [prompt="Look into {{ inputs.request }} (issue {{ inputs.issue_number }})"]
        exit [shape=Msquare]
        start -> work -> exit
    }"#;

    struct Fixture {
        app:          axum::Router,
        materializer: TestAutomationRunMaterializer,
        head:         String,
        _dir:         tempfile::TempDir,
    }

    async fn fixture(files: &[(&str, &str)]) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let upstream = empty_upstream(dir.path());
        let head = push_commit(&upstream, files, &[]);
        let materializer = TestAutomationRunMaterializer::succeed(GitRunTarget {
            repo:   "acme/app".to_string(),
            branch: "main".to_string(),
            tag:    None,
            sha:    Some(head.clone()),
        });
        let state = TestAppStateBuilder::new()
            .active_config_path(dir.path().join("settings.toml"))
            .vault_path(dir.path().join("secrets.json"))
            .vault_entries([(EnvVars::OPENAI_API_KEY, "test-openai-api-key")])
            .automation_materializer(materializer.clone())
            .build();
        state
            .project_setup
            .set_host_override(Arc::new(FakeRepoHost::new(upstream)));
        let app = build_test_router(state);
        let response = app
            .clone()
            .oneshot(json_request(
                "POST",
                "/api/v1/projects",
                &json!({"repository": "acme/app", "default_branch": "main", "environment_id": "default"}),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        Fixture {
            app,
            materializer,
            head,
            _dir: dir,
        }
    }

    fn json_request(method: &str, uri: &str, body: &Value) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    async fn get(app: &axum::Router, uri: &str) -> Value {
        let response = app
            .clone()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        fabro_test::expect_axum_json(response, StatusCode::OK, uri).await
    }

    async fn launch(app: &axum::Router, body: &Value, expected: StatusCode) -> Value {
        let response = app
            .clone()
            .oneshot(json_request("POST", "/api/v1/projects/app/runs", body))
            .await
            .unwrap();
        fabro_test::expect_axum_json(response, expected, "POST /api/v1/projects/app/runs").await
    }

    #[tokio::test]
    async fn the_catalog_is_read_from_the_default_branch() {
        let fixture = fixture(&[
            (".fabro/workflows/brief/workflow.toml", BRIEF_TOML),
            (".fabro/workflows/brief/workflow.fabro", BRIEF_GRAPH),
            (".fabro/workflows/_shared/workflow.toml", "_version = 1\n"),
        ])
        .await;

        let catalog = get(&fixture.app, "/api/v1/projects/app/workflows").await;

        assert_eq!(catalog["setup"], "ready");
        assert_eq!(catalog["branch"], "main");
        assert_eq!(catalog["commit"], fixture.head.as_str());
        assert_eq!(
            catalog["workflows"],
            json!([{
                "slug": "brief",
                "description": "Investigate a question",
                "inputs": [
                    {"name": "request", "default": null, "required": true},
                    {"name": "issue_number", "default": "", "required": false},
                ],
            }])
        );
        let refreshed = get(&fixture.app, "/api/v1/projects/app/workflows?refresh=true").await;
        assert_eq!(refreshed, catalog);
    }

    #[tokio::test]
    async fn a_branch_without_workflows_is_not_set_up() {
        let fixture = fixture(&[("README.md", "hello\n")]).await;

        let catalog = get(&fixture.app, "/api/v1/projects/app/workflows").await;

        assert_eq!(catalog["setup"], "not_set_up");
        assert_eq!(catalog["workflows"], json!([]));
    }

    #[tokio::test]
    async fn unknown_workflows_and_missing_inputs_are_refused() {
        let fixture = fixture(&[
            (".fabro/workflows/brief/workflow.toml", BRIEF_TOML),
            (".fabro/workflows/brief/workflow.fabro", BRIEF_GRAPH),
        ])
        .await;

        let unknown = launch(
            &fixture.app,
            &json!({"workflow": "deploy"}),
            StatusCode::NOT_FOUND,
        )
        .await;
        assert_eq!(unknown["errors"][0]["code"], "workflow_not_found");

        let missing = launch(
            &fixture.app,
            &json!({"workflow": "brief", "inputs": {"issue_number": "7"}}),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
        assert_eq!(missing["errors"][0]["code"], "missing_input");
        assert!(fixture.materializer.captured_inputs().is_empty());
    }

    #[tokio::test]
    async fn a_launch_carries_inputs_and_labels_pins_the_workflow_and_starts() {
        let fixture = fixture(&[
            (".fabro/workflows/brief/workflow.toml", BRIEF_TOML),
            (".fabro/workflows/brief/workflow.fabro", BRIEF_GRAPH),
        ])
        .await;

        let run = launch(
            &fixture.app,
            &json!({
                "workflow": "brief",
                "inputs": {"request": "Why is the build slow?"},
                "branch": "feature/speed",
                "trigger": "web",
            }),
            StatusCode::CREATED,
        )
        .await;

        let captured = fixture.materializer.captured_inputs();
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].label, "project-app");
        assert_eq!(captured[0].workflow, "brief");
        assert_eq!(captured[0].target.repo, "acme/app");
        assert_eq!(captured[0].target.branch, "feature/speed");
        assert_eq!(
            captured[0].workflow_source,
            Some(GitRunTarget {
                repo:   "acme/app".to_string(),
                branch: "main".to_string(),
                tag:    None,
                sha:    Some(fixture.head.clone()),
            })
        );
        assert_eq!(run["labels"]["fabro.project"], "app", "{run}");
        assert_eq!(run["labels"]["fabro.trigger"], "web");
        let run_id = run["id"].as_str().unwrap();
        let settings = get(&fixture.app, &format!("/api/v1/runs/{run_id}/settings")).await;
        assert_eq!(
            settings["run"]["inputs"]["request"], "Why is the build slow?",
            "{settings}"
        );
        let status = get(&fixture.app, &format!("/api/v1/runs/{run_id}")).await;
        assert_ne!(status["status"], "submitted", "{status}");
    }
}
