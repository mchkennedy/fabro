//! A run's MCP endpoint: Fabro's run tools over MCP's streamable HTTP
//! transport, for the ACP agents Fabro starts.
//!
//! `POST /api/v1/runs/{id}/mcp` takes one JSON-RPC message (`initialize`,
//! `tools/list`, `tools/call`, a notification) and answers it as JSON; no
//! MCP session is kept, and GET and DELETE are refused. It is a protocol
//! endpoint, not a REST resource, so it is not in the OpenAPI spec, as the
//! run terminal's WebSocket is not.
//!
//! Authentication is an MCP token for this run (`worker_token::McpGrant`):
//! `mcp:run_tools` lists and runs every run tool, as a stage's native agent
//! has them: they reach every run on the server, not only this one, with
//! child runs parented to this run and no approvals; `mcp:run_inspect`
//! lists and runs only the read-only tools, scoped to this run, as Ask
//! Fabro has them. A tool outside the grant is neither listed nor callable.
//! An MCP token reaches no other route of the API, and no other credential
//! reaches this endpoint.
//!
//! The tools themselves are the stdio server's (`fabro_mcp_server`) and
//! the native agent's (`fabro_tool`'s catalog and dispatcher). They run
//! against the API over the server's own address with a worker token the
//! server mints and never hands out, exactly as Ask Fabro's API session
//! reaches the run tools, so every call passes the same route authorization
//! a native call does. That API client is built once per run and grant and
//! kept for [`BACKEND_REFRESH`] ([`McpBackends`]), well inside its worker
//! token's life.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use fabro_manifest::SuppliedWorkflowVersionPackager;
use fabro_mcp_server::{BackendSource, FabroToolServer};
use fabro_tool::fabro_client::ClientBackend;
use fabro_tool::{CallPolicy, FabroToolBackend, ToolError, ToolSet};
use fabro_types::RunId;
use tokio::sync::Mutex as AsyncMutex;
use tokio::task;

use super::super::AppState;
use crate::error::ApiError;
use crate::principal_middleware::RequireMcpGrant;
use crate::worker_token::{self, McpGrant, WorkerScopeSet};

/// The largest JSON-RPC message the endpoint reads: a
/// `fabro_workflow_version_create` call carries a workflow's files.
const MCP_BODY_LIMIT: usize = 16 * 1024 * 1024;

/// How long a run's API client is reused before it is built again, with a
/// new worker token: far less than the token lives.
const BACKEND_REFRESH: Duration = Duration::from_hours(1);

/// The API clients the run tools call through, one per run and grant, so a
/// `tools/call` neither reads the server's record nor builds a client.
#[derive(Default)]
pub(crate) struct McpBackends {
    entries: AsyncMutex<HashMap<(RunId, McpGrant), CachedBackend>>,
}

struct CachedBackend {
    built_at: Instant,
    backend:  Arc<dyn FabroToolBackend>,
}

impl McpBackends {
    /// `run_id`'s backend for `grant`: the one kept, while it is fresh, else
    /// a new one. Stale entries of every run are dropped on the way.
    async fn get(
        &self,
        state: &Arc<AppState>,
        run_id: RunId,
        grant: McpGrant,
    ) -> anyhow::Result<Arc<dyn FabroToolBackend>> {
        let mut entries = self.entries.lock().await;
        let now = Instant::now();
        entries.retain(|_, cached| now.duration_since(cached.built_at) < BACKEND_REFRESH);
        if let Some(cached) = entries.get(&(run_id, grant)) {
            return Ok(Arc::clone(&cached.backend));
        }
        let backend = backend(state, run_id, grant).await?;
        entries.insert((run_id, grant), CachedBackend {
            built_at: now,
            backend:  Arc::clone(&backend),
        });
        Ok(backend)
    }

    #[cfg(test)]
    pub(crate) async fn len(&self) -> usize {
        self.entries.lock().await.len()
    }
}

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/runs/{id}/mcp", any(run_mcp))
}

async fn run_mcp(
    State(state): State<Arc<AppState>>,
    RequireMcpGrant(run_id, grant): RequireMcpGrant,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, MCP_BODY_LIMIT).await else {
        return ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "The MCP message is larger than the endpoint reads.",
        )
        .into_response();
    };
    let mut request = Request::from_parts(parts, Body::from(bytes));
    // The transport refuses a request without a host; the endpoint checks
    // none (see `fabro_mcp_server::http_service`), so a client that sends
    // none is not turned away for it.
    if !request.headers().contains_key(header::HOST) {
        request
            .headers_mut()
            .insert(header::HOST, HeaderValue::from_static("fabro"));
    }
    let server = tool_server(&state, run_id, grant);
    fabro_mcp_server::http_service(server)
        .handle(request)
        .await
        .map(Body::new)
}

/// The tools `grant` reaches on `run_id`, over the backend kept for them,
/// built when a call first needs one.
fn tool_server(state: &Arc<AppState>, run_id: RunId, grant: McpGrant) -> FabroToolServer {
    let (tools, policy) = match grant {
        McpGrant::RunTools => (ToolSet::All, CallPolicy {
            forced_parent_id: Some(run_id),
            user_actions:     false,
        }),
        McpGrant::Inspect => (ToolSet::ReadOnly, CallPolicy::default()),
    };
    let state = Arc::clone(state);
    let backend: BackendSource = Arc::new(move || {
        let state = Arc::clone(&state);
        Box::pin(async move {
            state
                .mcp_backends
                .get(&state, run_id, grant)
                .await
                .map_err(|err| ToolError::from_anyhow(&err))
        })
    });
    FabroToolServer::new(backend, tools, policy)
}

/// The API over the server's own address, as a worker of `run_id` with the
/// scopes `grant` stands for: `agent:run_tools` for the run tools, the
/// plain worker scope, held to this run, for the read-only tools.
async fn backend(
    state: &Arc<AppState>,
    run_id: RunId,
    grant: McpGrant,
) -> anyhow::Result<Arc<dyn FabroToolBackend>> {
    let scopes = match grant {
        McpGrant::RunTools => WorkerScopeSet::run_worker_with_agent_run_tools(),
        McpGrant::Inspect => WorkerScopeSet::run_worker(),
    };
    let token =
        worker_token::issue_worker_token_with_scopes(state.worker_token_keys(), &run_id, scopes)
            .context("failed to sign worker token")?;
    // The server's record is a file: read it off the async workers.
    let reader = Arc::clone(state);
    let target = task::spawn_blocking(move || reader.self_server_target())
        .await
        .context("reading this server's address")??;
    let client = fabro_client::Client::builder()
        .target(target)
        .credential(fabro_client::Credential::Worker(token))
        .connect()
        .await
        .context("connecting to this server's API")?;
    let backend = ClientBackend::new(Arc::new(client));
    Ok(match grant {
        McpGrant::RunTools => Arc::new(
            backend.with_workflow_version_packager(Arc::new(SuppliedWorkflowVersionPackager)),
        ),
        McpGrant::Inspect => Arc::new(backend.with_run_scope(run_id)),
    })
}
