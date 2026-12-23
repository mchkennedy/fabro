//! The ACP agent catalog (`/acp-agents`) and the server's default run agent
//! (`/settings/run-agent`).

use std::sync::Arc;

use axum::body::Bytes;
use axum::http::HeaderMap;
use axum::routing::post;
use chrono::Utc;
use fabro_acp_agent_store::AcpAgentStoreError;
use fabro_api::types::{
    DetectAcpAgentOptionsRequest, RunAgentDefault, RunAgentDefaultSource,
    UpdateRunAgentDefaultRequest,
};
use fabro_types::{
    AcpAgentDefinition, AcpAgentDraft, AcpAgentId, AcpAgentReplace, AcpAgentView, ActingUser,
    AgentBackend, RunAgentDefaultSetting,
};
use serde::Serialize;
use tracing::info;

use super::super::{
    ApiError, AppState, IntoResponse, Json, Path, RequiredUser, Response, Router, State,
    StatusCode, get,
};
use super::{json_with_etag_response, parse_required_if_match};
use crate::acp_agent_detect::{self, DEFAULT_ENVIRONMENT_ID, DetectError};
use crate::auth::permissions::{self, Permission};
use crate::{diagnostics, run_agent_default};

#[derive(Serialize)]
struct AcpAgentListResponse {
    data: Vec<AcpAgentView>,
    meta: AcpAgentListMeta,
}

#[derive(Serialize)]
struct AcpAgentListMeta {
    total: usize,
}

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/acp-agents", get(list_acp_agents).post(create_acp_agent))
        .route(
            "/acp-agents/{id}",
            get(get_acp_agent)
                .put(replace_acp_agent)
                .delete(delete_acp_agent),
        )
        .route("/acp-agents/{id}/detect", post(detect_acp_agent_options))
        .route(
            "/settings/acp-shared-credentials",
            get(check_acp_shared_credentials),
        )
        .route(
            "/settings/run-agent",
            get(get_run_agent_default)
                .put(update_run_agent_default)
                .delete(reset_run_agent_default),
        )
}

async fn list_acp_agents(_auth: RequiredUser, State(state): State<Arc<AppState>>) -> Response {
    let data = state.acp_agent_store().list_views();
    let total = data.len();
    (
        StatusCode::OK,
        Json(AcpAgentListResponse {
            data,
            meta: AcpAgentListMeta { total },
        }),
    )
        .into_response()
}

async fn create_acp_agent(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Json(draft): Json<AcpAgentDraft>,
) -> Result<Response, ApiError> {
    permissions::require(&state, &user, Permission::ServerConfigure).await?;
    // Environment values are stored as written: no `{{ secrets.NAME }}`
    // interpolation is applied to an ACP agent's environment anywhere.
    let definition = state.acp_agent_store().create(draft).await?;
    state.refresh_manifest_run_settings_from_catalogs();
    Ok(acp_agent_with_etag_response(
        StatusCode::CREATED,
        &definition,
    ))
}

async fn get_acp_agent(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let id = parse_path_id(id)?;
    match state.acp_agent_store().get(&id) {
        Some(definition) => Ok(acp_agent_with_etag_response(StatusCode::OK, &definition)),
        None => Err(ApiError::not_found(format!("acp agent not found: {id}"))),
    }
}

async fn replace_acp_agent(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(replacement): Json<AcpAgentReplace>,
) -> Result<Response, ApiError> {
    permissions::require(&state, &user, Permission::ServerConfigure).await?;
    let id = parse_path_id(id)?;
    let expected = parse_required_if_match(&headers, "acp agent", &id)?;
    let definition = state
        .acp_agent_store()
        .replace(&id, &expected, replacement)
        .await?;
    state.refresh_manifest_run_settings_from_catalogs();
    Ok(acp_agent_with_etag_response(StatusCode::OK, &definition))
}

async fn delete_acp_agent(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    permissions::require(&state, &user, Permission::ServerConfigure).await?;
    let id = parse_path_id(id)?;
    let expected = parse_required_if_match(&headers, "acp agent", &id)?;
    state.acp_agent_store().delete(&id, &expected).await?;
    state.refresh_manifest_run_settings_from_catalogs();
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Start the agent in a short-lived sandbox, read what it offers, store it
/// on the agent and return the agent. The body is optional: an empty one
/// uses the `default` environment.
async fn detect_acp_agent_options(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let id = parse_path_id(id)?;
    let request: DetectAcpAgentOptionsRequest = if body.iter().all(u8::is_ascii_whitespace) {
        DetectAcpAgentOptionsRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|err| ApiError::bad_request(format!("invalid request body: {err}")))?
    };
    let environment_id = request
        .environment_id
        .unwrap_or_else(|| DEFAULT_ENVIRONMENT_ID.to_string());
    let Some(agent) = state.acp_agent_store().get(&id) else {
        return Err(ApiError::not_found(format!("acp agent not found: {id}")));
    };
    let requester = ActingUser::new(user.identity.clone(), user.login.clone());
    let options = acp_agent_detect::detect(&state, &agent, &environment_id, &requester)
        .await
        .map_err(|err| match err {
            DetectError::EnvironmentNotFound { .. } => ApiError::not_found(err.to_string()),
            DetectError::NeedsCredential { .. } => ApiError::with_code(
                StatusCode::UNPROCESSABLE_ENTITY,
                err.detail(),
                "acp_detect_needs_credential",
            ),
            DetectError::Environment { .. }
            | DetectError::Sandbox { .. }
            | DetectError::Agent { .. } => {
                ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, err.detail())
            }
        })?;
    // The agent may have been deleted while its sandbox ran: 404 then.
    let definition = state.acp_agent_store().set_detected(&id, options).await?;
    info!(
        acp_agent = %id,
        environment = %environment_id,
        "Detected ACP agent options"
    );
    Ok(acp_agent_with_etag_response(StatusCode::OK, &definition))
}

/// The shared ACP credentials check of the server diagnostics, for
/// Settings → ACP agents.
async fn check_acp_shared_credentials(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
) -> Response {
    Json(diagnostics::check_shared_acp_credentials(&state).await).into_response()
}

async fn get_run_agent_default(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
) -> Response {
    Json(run_agent_default_view(&state)).into_response()
}

async fn update_run_agent_default(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Json(request): Json<UpdateRunAgentDefaultRequest>,
) -> Result<Response, ApiError> {
    permissions::require(&state, &user, Permission::ServerConfigure).await?;
    // An id the catalog cannot hold is an unknown agent, as a well-formed
    // one it does not hold is: 422 either way.
    let acp_agent_id = request
        .acp_agent_id
        .map(|id| {
            AcpAgentId::new(id.as_str()).map_err(|_| {
                ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("unknown acp agent: {id}"),
                )
            })
        })
        .transpose()?;
    state
        .acp_agent_store()
        .set_default_run_agent(
            RunAgentDefaultSetting {
                backend: request.backend,
                acp_agent_id,
            },
            Utc::now(),
        )
        .await?;
    state.refresh_manifest_run_settings_from_catalogs();
    info!(backend = %request.backend, "Default run agent stored");
    Ok(Json(run_agent_default_view(&state)).into_response())
}

async fn reset_run_agent_default(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
) -> Result<Response, ApiError> {
    permissions::require(&state, &user, Permission::ServerConfigure).await?;
    state.acp_agent_store().clear_default_run_agent().await?;
    state.refresh_manifest_run_settings_from_catalogs();
    info!("Default run agent reset to settings.toml");
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// The default run agent: the stored one (`web`), else what `settings.toml`
/// and the built-in default give (`settings_file`). When `settings.toml`
/// declared an inline command that was reconciled into the SQLite catalog,
/// `acp_agent_id` points at that catalog record as well.
fn run_agent_default_view(state: &AppState) -> RunAgentDefault {
    if let Some(stored) = state.acp_agent_store().default_run_agent() {
        return RunAgentDefault {
            backend:      stored.backend,
            acp_agent_id: stored.acp_agent_id.map(|id| id.to_string()),
            acp_command:  None,
            source:       RunAgentDefaultSource::Web,
        };
    }
    let file = run_agent_default::file_default(&state.manifest_run_file_defaults());
    let acp_agent_id = file
        .acp_agent_id
        .or_else(|| state.reconciled_acp_agent_id_if_present());
    RunAgentDefault {
        backend: file.backend,
        acp_agent_id,
        acp_command: file.acp_command,
        source: RunAgentDefaultSource::SettingsFile,
    }
}

fn parse_path_id(id: String) -> Result<AcpAgentId, ApiError> {
    AcpAgentId::new(id).map_err(|err| ApiError::bad_request(format!("invalid acp agent id: {err}")))
}

fn acp_agent_with_etag_response(status: StatusCode, definition: &AcpAgentDefinition) -> Response {
    json_with_etag_response(
        status,
        "acp agent",
        &definition.revision,
        AcpAgentView::from(definition),
    )
}

impl From<AcpAgentStoreError> for ApiError {
    fn from(err: AcpAgentStoreError) -> Self {
        match err {
            AcpAgentStoreError::NotFound { id } => {
                Self::not_found(format!("acp agent not found: {id}"))
            }
            AcpAgentStoreError::AlreadyExists { id } => Self::new(
                StatusCode::CONFLICT,
                format!("acp agent already exists: {id}"),
            ),
            AcpAgentStoreError::StaleRevision { id, .. } => Self::new(
                StatusCode::CONFLICT,
                format!("acp agent revision is stale: {id}"),
            ),
            AcpAgentStoreError::DefaultRunAgent { id } => Self::new(
                StatusCode::CONFLICT,
                format!("acp agent {id} is the default run agent; choose another default first"),
            ),
            AcpAgentStoreError::DefaultAgentRequired => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("the {} backend requires acp_agent_id", AgentBackend::Acp),
            ),
            AcpAgentStoreError::UnknownDefaultAgent { id } => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("unknown acp agent: {id}"),
            ),
            AcpAgentStoreError::Validation { source } => {
                Self::new(StatusCode::UNPROCESSABLE_ENTITY, source.to_string())
            }
            // Remaining variants are persistence faults that indicate an
            // internal problem rather than a client one.
            AcpAgentStoreError::Db { .. }
            | AcpAgentStoreError::StoredRevision { .. }
            | AcpAgentStoreError::StoredDefault { .. }
            | AcpAgentStoreError::JsonEncode { .. }
            | AcpAgentStoreError::JsonDecode { .. } => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "acp agent store operation failed",
            ),
        }
    }
}
