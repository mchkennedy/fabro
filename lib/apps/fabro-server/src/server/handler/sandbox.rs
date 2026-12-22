use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::Context as _;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use chrono::{DateTime, Utc};
use fabro_api::types::{SandboxMetricPoint, SandboxMetrics, SandboxMetricsRange};
use fabro_redact::SecretRedactor;
use fabro_store::RunProjection;
use fabro_types::settings::Size;
use fabro_types::settings::run::EnvironmentResourcesSettings;
use fabro_types::{RunSandboxInstance, RunStreamItem, SandboxProviderKind};
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use pebble_coding_agent::sandbox_driver::{display_for_log, resolve_path};
use sandbox_driver::{
    FileKind, Isolation, ListeningPort, PtyOptions, PtySize, Resources, Sandbox, SandboxState,
    SandboxStatus, Services as _,
};
use sandbox_driver_boat::BoatClient;
use sandbox_driver_boat::client::{MetricsRange, SandboxMetrics as BoatMetrics};

use super::super::{
    ApiError, AppState, Bytes, HeaderMap, IntoResponse, Json, NamedTempFile, Path,
    PreviewUrlRequest, PreviewUrlResponse, Query, RequiredUser, Response, Router, RunId,
    SandboxDetails, SandboxFileEntry, SandboxFileListResponse, SandboxService,
    SandboxServiceListResponse, SshAccessRequest, SshAccessResponse, State, StatusCode,
    VncPreviewResponse, fs, get, octet_stream_response, parse_run_id_path, post,
    reject_if_archived,
};
use crate::server::sandbox_idle::{self, IDLE_STOP_AFTER};

const MAX_TERMINAL_CONTROL_BYTES: usize = 4096;
const DEFAULT_VNC_NO_VNC_PORT: u16 = 6080;
const DEFAULT_VNC_TTL_SECS: i32 = 3600;
/// [`DEFAULT_VNC_TTL_SECS`] as the time the desktop's sandbox stays up.
const DEFAULT_VNC_TTL: Duration = Duration::from_hours(1);
/// Header a Daytona unsigned preview needs; surfaced as the response token.
const PREVIEW_TOKEN_HEADER: &str = "x-daytona-preview-token";
const LIST_SANDBOX_SERVICES_FAILURE_LABEL: &str = "sandbox service discovery";
/// How much of a run's stream is read for the acquisition of its sandbox,
/// which is among its first records.
const ACQUISITION_SCAN_PAGE: usize = 200;
const ACQUISITION_SCAN_PAGES: usize = 5;

/// The provider-side steps behind a VNC preview, so the response shaping can
/// be tested without a sandbox.
trait VncSandbox {
    /// Starts the desktop and returns the signed viewer URL the provider
    /// hands out for it.
    fn vnc_viewer_url(&self) -> BoxFuture<'_, anyhow::Result<String>>;
}

impl VncSandbox for Arc<dyn Sandbox> {
    fn vnc_viewer_url(&self) -> BoxFuture<'_, anyhow::Result<String>> {
        async move {
            let vnc = self.vnc().ok_or_else(|| {
                anyhow::anyhow!("Sandbox provider does not support VNC previews.")
            })?;
            vnc.vnc_connection()
                .await
                .map(|connection| connection.url)
                .context("Failed to open a VNC preview")
        }
        .boxed()
    }
}

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/runs/{id}/preview", post(generate_preview_url))
        .route("/runs/{id}/ssh", post(create_ssh_access))
        .route("/runs/{id}/terminal", get(run_terminal))
        .route("/runs/{id}/sandbox", get(retrieve_run_sandbox))
        .route("/runs/{id}/sandbox/start", post(start_run_sandbox))
        .route("/runs/{id}/sandbox/vnc", post(create_sandbox_vnc_preview))
        .route("/runs/{id}/sandbox/services", get(list_sandbox_services))
        .route(
            "/runs/{id}/sandbox/metrics",
            get(retrieve_run_sandbox_metrics),
        )
        .route("/runs/{id}/sandbox/files", get(list_sandbox_files))
        .route(
            "/runs/{id}/sandbox/file",
            get(get_sandbox_file).put(put_sandbox_file),
        )
}

async fn retrieve_run_sandbox(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let (projection, record) = match load_run_sandbox(&state, &id).await {
        Ok(loaded) => loaded,
        Err(response) => return response,
    };
    // Whatever state the sandbox is in: a stopped one is described, not
    // started.
    let sandbox = match state.attach_run_sandbox(&record, id).await {
        Ok(sandbox) => sandbox,
        Err(err) => return ApiError::from(err).into_response(),
    };
    match describe_run_sandbox(&state, &projection, record, sandbox.as_ref()).await {
        Ok(details) => {
            if details.status.state == SandboxState::Running {
                sandbox_idle::note_seen(&state, &projection);
            }
            Json::<SandboxDetails>(details).into_response()
        }
        Err(err) => err.into_response(),
    }
}

const METRICS_UNAVAILABLE_CODE: &str = "metrics_unavailable";

#[derive(serde::Deserialize)]
struct SandboxMetricsParams {
    #[serde(default)]
    range: Option<String>,
}

/// The run sandbox's load over time, as its provider samples it. Only Boat
/// keeps a series; a deleted Boat sandbox answers an empty one.
async fn retrieve_run_sandbox_metrics(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(params): Query<SandboxMetricsParams>,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let range = match params
        .range
        .as_deref()
        .unwrap_or("1h")
        .parse::<MetricsRange>()
    {
        Ok(range) => range,
        Err(_) => return ApiError::bad_request("range must be 1h, 24h or 1w").into_response(),
    };
    let (_projection, record) = match load_run_sandbox(&state, &id).await {
        Ok(loaded) => loaded,
        Err(response) => return response,
    };
    match run_sandbox_metrics(&state, &record, range).await {
        Ok(metrics) => Json(metrics).into_response(),
        Err(err) => err.into_response(),
    }
}

fn metrics_unavailable(detail: impl Into<String>) -> ApiError {
    ApiError::with_code(StatusCode::CONFLICT, detail, METRICS_UNAVAILABLE_CODE)
}

async fn run_sandbox_metrics(
    state: &AppState,
    record: &RunSandboxInstance,
    range: MetricsRange,
) -> Result<SandboxMetrics, ApiError> {
    if record.provider != SandboxProviderKind::BOAT {
        return Err(metrics_unavailable(format!(
            "The {} sandbox provider keeps no load series.",
            record.provider
        )));
    }
    let access = state
        .provider_access()
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
    let Some(credentials) = access.boat else {
        return Err(metrics_unavailable(
            "Boat's metrics need its API key: add BOAT_API_KEY in Settings > Sandboxes.",
        ));
    };
    let client = credentials.client().map_err(|err| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("failed to connect to Boat: {err}"),
        )
    })?;
    boat_sandbox_metrics(&client, &record.runtime.id, range).await
}

async fn boat_sandbox_metrics(
    client: &BoatClient,
    sandbox_id: &str,
    range: MetricsRange,
) -> Result<SandboxMetrics, ApiError> {
    match client.metrics(sandbox_id, range).await {
        Ok(metrics) => Ok(api_metrics(range, &metrics)),
        Err(err) if err.code() == Some("monitoring_off") => Err(metrics_unavailable(
            "This Boat sandbox was created with monitoring off.",
        )),
        Err(err) if err.is_not_found() => {
            Err(metrics_unavailable("Boat no longer knows this sandbox."))
        }
        Err(err) => Err(ApiError::new(StatusCode::BAD_GATEWAY, err.to_string())),
    }
}

fn api_metrics(range: MetricsRange, metrics: &BoatMetrics) -> SandboxMetrics {
    let range = match range {
        MetricsRange::Hour => SandboxMetricsRange::X1h,
        MetricsRange::Day => SandboxMetricsRange::X24h,
        MetricsRange::Week => SandboxMetricsRange::X1w,
    };
    SandboxMetrics {
        range,
        series: metrics
            .series
            .iter()
            .filter_map(|point| {
                Some(SandboxMetricPoint {
                    ts:           DateTime::from_timestamp_millis(point.ts)?,
                    cpu_pct:      point.cpu_pct,
                    mem_pct:      point.mem_pct,
                    disk_pct:     point.disk_pct,
                    mem_used_mb:  point.mem_used_mb,
                    mem_total_mb: point.mem_total_mb,
                })
            })
            .collect(),
    }
}

/// Start the run's retained sandbox because a person asked to. One this
/// starts is stopped again once nobody uses it.
async fn start_run_sandbox(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let (projection, record) = match load_run_sandbox(&state, &id).await {
        Ok(loaded) => loaded,
        Err(response) => return response,
    };
    let sandbox = match state
        .start_run_sandbox(&projection, &record, IDLE_STOP_AFTER)
        .await
    {
        Ok(sandbox) => sandbox,
        Err(err) => return ApiError::from(err).into_response(),
    };
    match describe_run_sandbox(&state, &projection, record, sandbox.as_ref()).await {
        Ok(details) => Json::<SandboxDetails>(details).into_response(),
        Err(err) => err.into_response(),
    }
}

/// Fabro's record of the run's sandbox and the status the driver reports for
/// it, with what the driver leaves out filled in from the run.
async fn describe_run_sandbox(
    state: &AppState,
    projection: &RunProjection,
    mut record: RunSandboxInstance,
    sandbox: &dyn Sandbox,
) -> Result<SandboxDetails, ApiError> {
    let mut status = sandbox.describe().await.map_err(|err| {
        let err = anyhow::Error::new(err).context(format!(
            "Failed to describe {} sandbox '{}'",
            record.provider, record.runtime.id
        ));
        ApiError::new(StatusCode::CONFLICT, format!("{err:#}"))
    })?;
    let acquired_at = if status.created_at.is_none() {
        sandbox_acquired_at(state, projection, &record).await
    } else {
        None
    };
    fill_missing_status(&mut status, projection, &record, acquired_at);
    // The recorded release outcome is missing when the worker died before
    // releasing the sandbox, and stale once a kept sandbox was removed. After
    // the run ended, the sandbox itself says whether it was kept.
    if projection.status.is_terminal() {
        record.retained = Some(status.state != SandboxState::Deleted);
    }
    Ok(SandboxDetails {
        sandbox: record,
        status,
        vnc_supported: sandbox.vnc().is_some(),
    })
}

/// The driver does not read every fact back from every provider: Docker
/// reports no resources and no timestamps. What the run asked for and when
/// its sandbox was acquired stand in for them; what the driver does report
/// always wins.
fn fill_missing_status(
    status: &mut SandboxStatus,
    projection: &RunProjection,
    record: &RunSandboxInstance,
    acquired_at: Option<DateTime<Utc>>,
) {
    // Nothing is allocated to a directory on the host.
    if status.resources.is_none() && record.provider != SandboxProviderKind::LOCAL {
        status.resources =
            configured_resources(&projection.spec.settings.run.environment.resources);
    }
    let acquired_at =
        acquired_at.or_else(|| projection.start.as_ref().map(|start| start.start_time));
    if status.created_at.is_none() {
        status.created_at = acquired_at.map(SystemTime::from);
    }
    if status.updated_at.is_none() {
        // The run last touched its sandbox when it released it at the end.
        status.updated_at = projection
            .conclusion
            .as_ref()
            .map(|conclusion| SystemTime::from(conclusion.timestamp))
            .or(status.created_at);
    }
}

/// The resources the run's environment asks for, or `None` when it leaves
/// them all to the provider.
fn configured_resources(settings: &EnvironmentResourcesSettings) -> Option<Resources> {
    let mebibytes = |size: Size| size.as_bytes().div_ceil(1024 * 1024);
    let mut resources = Resources::default();
    resources.cpu_cores = settings.cpu.and_then(|cpu| u32::try_from(cpu).ok());
    resources.memory_mb = settings.memory.map(mebibytes);
    resources.disk_mb = settings.disk.map(mebibytes);
    (resources != Resources::default()).then_some(resources)
}

/// When the run acquired this sandbox, from the `scope.acquired` record that
/// names it. Best effort: a sandbox whose acquisition cannot be read has no
/// such time.
async fn sandbox_acquired_at(
    state: &AppState,
    projection: &RunProjection,
    record: &RunSandboxInstance,
) -> Option<DateTime<Utc>> {
    let run_id = projection.spec.run_id;
    let mut after = 0;
    for _ in 0..ACQUISITION_SCAN_PAGES {
        let items = state
            .petri_projector
            .stream_after(run_id, after, ACQUISITION_SCAN_PAGE)
            .await
            .inspect_err(|error| {
                tracing::warn!(run_id = %run_id, error = %error, "Failed to read when the run sandbox was acquired");
            })
            .ok()?;
        if let Some(item) = items
            .iter()
            .find(|item| acquires_sandbox(item, &record.runtime.id))
        {
            return i64::try_from(item.recorded_at)
                .ok()
                .and_then(DateTime::from_timestamp_millis);
        }
        after = items.last()?.stream_seq;
    }
    None
}

fn acquires_sandbox(item: &RunStreamItem, sandbox_id: &str) -> bool {
    item.name() == Some("scope.acquired")
        && item
            .item
            .pointer("/record/body/instance")
            .and_then(serde_json::Value::as_str)
            == Some(sandbox_id)
}

#[derive(serde::Deserialize)]
struct SandboxFilesParams {
    path:  String,
    #[serde(default)]
    depth: Option<usize>,
}

#[derive(serde::Deserialize)]
struct SandboxFileParams {
    path: String,
}

#[derive(Debug, PartialEq, Eq)]
enum TerminalClientMessage {
    Resize(PtySize),
    Close,
}

#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TerminalClientControl {
    Resize { cols: u16, rows: u16 },
    Close,
}

fn parse_terminal_control_message(text: &str) -> Result<TerminalClientMessage, &'static str> {
    if text.len() > MAX_TERMINAL_CONTROL_BYTES {
        return Err("Terminal control message is too large.");
    }
    match serde_json::from_str::<TerminalClientControl>(text) {
        Ok(TerminalClientControl::Resize { cols, rows }) if cols > 0 && rows > 0 => {
            Ok(TerminalClientMessage::Resize(PtySize { cols, rows }))
        }
        Ok(TerminalClientControl::Resize { .. }) => {
            Err("Terminal resize dimensions must be greater than zero.")
        }
        Ok(TerminalClientControl::Close) => Ok(TerminalClientMessage::Close),
        Err(_) => Err("Invalid terminal control message."),
    }
}

fn terminal_server_text(message_type: &str, message: Option<&str>) -> WsMessage {
    let payload = match message {
        Some(message) => serde_json::json!({ "type": message_type, "message": message }),
        None => serde_json::json!({ "type": message_type }),
    };
    WsMessage::Text(payload.to_string().into())
}

#[expect(
    clippy::disallowed_types,
    reason = "The Origin header URL is parsed only for same-origin validation and is never logged."
)]
fn origin_allowed(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get("origin").and_then(|value| value.to_str().ok()) else {
        return true;
    };
    let Some(host) = headers.get("host").and_then(|value| value.to_str().ok()) else {
        return false;
    };
    let Ok(origin_url) = url::Url::parse(origin) else {
        return false;
    };
    // Parse the Host header through the origin's scheme so default-port
    // normalization is symmetric: browsers omit the port from Host for default
    // scheme ports (e.g. `Host: example.com` on HTTPS) but always include
    // scheme+host in Origin.
    let Ok(host_url) = url::Url::parse(&format!("{}://{host}", origin_url.scheme())) else {
        return false;
    };
    origin_url.host_str() == host_url.host_str()
        && origin_url.port_or_known_default() == host_url.port_or_known_default()
}

async fn run_terminal(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    if !origin_allowed(&headers) {
        return ApiError::new(StatusCode::FORBIDDEN, "WebSocket origin is not allowed.")
            .into_response();
    }
    ws.on_upgrade(move |socket| terminal_websocket(socket, state, id))
}

async fn terminal_websocket(mut socket: WebSocket, state: Arc<AppState>, id: RunId) {
    let (projection, record) = match load_run_sandbox(&state, &id).await {
        Ok(loaded) => loaded,
        Err(response) => {
            let message = terminal_error_from_status(response.status());
            let _ = socket
                .send(terminal_server_text("error", Some(&message)))
                .await;
            return;
        }
    };
    // An interactive shell in the run's working directory over the
    // driver's Pty facet. A stopped sandbox stays stopped: a terminal that
    // reconnects on its own must not wake it. The session is the driver's
    // own; it is closed below.
    let session = async {
        let sandbox = state
            .read_run_sandbox(&projection, &record, IDLE_STOP_AFTER)
            .await?;
        let pty = sandbox
            .pty()
            .ok_or_else(|| anyhow::anyhow!("Sandbox provider does not support terminals."))?;
        let mut options = PtyOptions::default();
        options.size = PtySize::default();
        options.working_dir = Some(record.runtime.working_directory.clone());
        pty.open(&options)
            .await
            .context("Failed to open sandbox terminal")
    }
    .await;
    let session = match session {
        Ok(session) => session,
        Err(err) => {
            let _ = socket
                .send(terminal_server_text("error", Some(&format!("{err:#}"))))
                .await;
            return;
        }
    };

    if socket
        .send(terminal_server_text("ready", None))
        .await
        .is_err()
    {
        let _ = session.close().await;
        return;
    }

    loop {
        tokio::select! {
            message = socket.recv() => {
                let Some(message) = message else {
                    break;
                };
                // A ping is the connection's, not the person's.
                if !matches!(message, Ok(WsMessage::Ping(_) | WsMessage::Pong(_))) {
                    state.sandbox_idle.extend(id, IDLE_STOP_AFTER);
                }
                match message {
                    Ok(WsMessage::Binary(bytes)) => {
                        if let Err(err) = session.write_input(&bytes).await {
                            let _ = socket
                                .send(terminal_server_text("error", Some(&display_for_log(&err, &SecretRedactor))))
                                .await;
                            break;
                        }
                    }
                    Ok(WsMessage::Text(text)) => {
                        match parse_terminal_control_message(text.as_str()) {
                            Ok(TerminalClientMessage::Resize(size)) => {
                                if let Err(err) = session.resize(size).await {
                                    let _ = socket
                                        .send(terminal_server_text("error", Some(&display_for_log(&err, &SecretRedactor))))
                                        .await;
                                    break;
                                }
                            }
                            Ok(TerminalClientMessage::Close) => {
                                let _ = socket.send(terminal_server_text("closed", None)).await;
                                break;
                            }
                            Err(message) => {
                                let _ = socket.send(terminal_server_text("error", Some(message))).await;
                            }
                        }
                    }
                    Ok(WsMessage::Close(_)) => break,
                    Ok(WsMessage::Ping(_) | WsMessage::Pong(_)) => {}
                    Err(err) => {
                        tracing::debug!(error = %err, run_id = %id, "run terminal websocket closed with error");
                        break;
                    }
                }
            }
            output = session.read_output() => {
                match output {
                    Ok(Some(bytes)) => {
                        state.sandbox_idle.extend(id, IDLE_STOP_AFTER);
                        if socket.send(WsMessage::Binary(bytes.into())).await.is_err() {
                            break;
                        }
                    }
                    Ok(None) => {
                        let _ = socket.send(terminal_server_text("closed", None)).await;
                        break;
                    }
                    Err(err) => {
                        let _ = socket
                            .send(terminal_server_text("error", Some(&display_for_log(&err, &SecretRedactor))))
                            .await;
                        break;
                    }
                }
            }
        }
    }
    if let Err(err) = session.close().await {
        tracing::warn!(error = %display_for_log(&err, &SecretRedactor), run_id = %id, "failed to close run terminal session");
    }
}

fn terminal_error_from_status(status: StatusCode) -> String {
    status
        .canonical_reason()
        .unwrap_or("Terminal unavailable")
        .to_string()
}

async fn generate_preview_url(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(request): Json<PreviewUrlRequest>,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let Ok(port) = u16::try_from(request.port) else {
        return ApiError::bad_request("Port must fit in a u16.").into_response();
    };
    if i32::try_from(request.expires_in_secs.get()).is_err() {
        return ApiError::bad_request("Preview expiry exceeds supported range.").into_response();
    }

    // Requests to the preview do not pass through here, so the sandbox stays
    // up for as long as the URL is good.
    let keep = IDLE_STOP_AFTER.max(Duration::from_secs(request.expires_in_secs.get()));
    let sandbox = match read_run_sandbox(&state, &id, keep).await {
        Ok((_, sandbox)) => sandbox,
        Err(response) => return response,
    };
    let Some(previews) = sandbox.preview_urls() else {
        return ApiError::new(
            StatusCode::CONFLICT,
            "Sandbox provider does not support preview URLs.",
        )
        .into_response();
    };

    let response = if request.signed {
        match previews
            .signed_preview_url(port, Duration::from_secs(request.expires_in_secs.get()))
            .await
        {
            Ok(preview) => PreviewUrlResponse {
                token: None,
                url:   preview.url,
            },
            Err(err) => {
                return ApiError::new(StatusCode::CONFLICT, err.to_string()).into_response();
            }
        }
    } else {
        match previews.preview_url(port).await {
            Ok(preview) => PreviewUrlResponse {
                token: preview.headers.get(PREVIEW_TOKEN_HEADER).cloned(),
                url:   preview.url,
            },
            Err(err) => {
                return ApiError::new(StatusCode::CONFLICT, err.to_string()).into_response();
            }
        }
    };

    (StatusCode::CREATED, Json(response)).into_response()
}

async fn create_ssh_access(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(request): Json<SshAccessRequest>,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let (projection, record) = match load_run_sandbox(&state, &id).await {
        Ok(loaded) => loaded,
        Err(response) => return response,
    };

    // Look for a way in before starting anything: a sandbox with none must
    // not be woken, and billed, only to be refused.
    match state.attach_run_sandbox(&record, id).await {
        Ok(sandbox) => {
            if let Some(message) = no_ssh_access_message(sandbox.as_ref()) {
                return ApiError::new(StatusCode::CONFLICT, message).into_response();
            }
        }
        Err(err) => return ApiError::from(err).into_response(),
    }
    // Asking for a way in starts the sandbox. What happens over the shell is
    // not seen here, so the sandbox stays up for as long as the access lasts.
    let ttl = Duration::from_secs_f64(request.ttl_minutes * 60.0);
    let sandbox = match state
        .start_run_sandbox(&projection, &record, IDLE_STOP_AFTER.max(ttl))
        .await
    {
        Ok(sandbox) => sandbox,
        Err(err) => return ApiError::from(err).into_response(),
    };
    // Providers with a leased SSH gateway honor the requested lifetime;
    // providers with a fixed local command return it as is.
    let result = match (sandbox.ssh(), sandbox.shell_command()) {
        (Some(ssh), _) => ssh
            .ssh_access(Some(ttl))
            .await
            .map(|access| Some(access.command))
            .context("Failed to create SSH access"),
        (None, Some(shell)) => shell
            .shell_command()
            .await
            .map(Some)
            .context("Failed to build sandbox shell command"),
        (None, None) => Ok(None),
    };
    match result {
        Ok(Some(command)) => {
            (StatusCode::CREATED, Json(SshAccessResponse { command })).into_response()
        }
        Ok(None) => ApiError::new(
            StatusCode::CONFLICT,
            "Sandbox provider does not support access commands.",
        )
        .into_response(),
        Err(err) => ApiError::new(StatusCode::CONFLICT, format!("{err:#}")).into_response(),
    }
}

/// Why `fabro ssh` cannot reach a sandbox, or `None` when it can: the driver
/// offers neither SSH nor a shell command. A sandbox with a terminal says to
/// use it. A host directory has a shell command, but nothing to reach.
fn no_ssh_access_message(sandbox: &dyn Sandbox) -> Option<&'static str> {
    let host = sandbox.capabilities().isolation == Isolation::None;
    if !host && (sandbox.ssh().is_some() || sandbox.shell_command().is_some()) {
        return None;
    }
    Some(if !host && sandbox.pty().is_some() {
        "This sandbox has no SSH access; use the terminal on the run's Sandbox tab."
    } else {
        "Sandbox provider does not support access commands."
    })
}

async fn create_sandbox_vnc_preview(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let (projection, record) = match load_run_sandbox(&state, &id).await {
        Ok(loaded) => loaded,
        Err(response) => return response,
    };
    // The driver says whether there is a desktop. Asking a sandbox that has
    // none must not start it.
    match state.attach_run_sandbox(&record, id).await {
        Ok(sandbox) if sandbox.vnc().is_some() => {}
        Ok(_) => {
            return ApiError::new(
                StatusCode::NOT_IMPLEMENTED,
                "Sandbox provider does not support VNC previews.",
            )
            .into_response();
        }
        Err(err) => return ApiError::from(err).into_response(),
    }
    let sandbox = match state
        .read_run_sandbox(&projection, &record, DEFAULT_VNC_TTL)
        .await
    {
        Ok(sandbox) => sandbox,
        Err(err) => return ApiError::from(err).into_response(),
    };
    match build_vnc_preview_response(&record.provider, &sandbox).await {
        Ok(response) => (StatusCode::CREATED, Json(response)).into_response(),
        Err(response) => response,
    }
}

async fn build_vnc_preview_response(
    provider: &SandboxProviderKind,
    sandbox: &impl VncSandbox,
) -> Result<VncPreviewResponse, Response> {
    // Each driver returns the finished viewer URL (Daytona's already points
    // at noVNC's page with autoconnect; Boat's is its own desktop page), so
    // it is passed through as given.
    let url = sandbox
        .vnc_viewer_url()
        .await
        .map_err(|err| ApiError::new(StatusCode::CONFLICT, format!("{err:#}")).into_response())?;
    Ok(VncPreviewResponse {
        expires_in_secs: NonZeroU64::new(
            u64::try_from(DEFAULT_VNC_TTL_SECS).expect("default VNC TTL should fit in u64"),
        )
        .expect("default VNC TTL should be nonzero"),
        port: NonZeroU64::new(u64::from(DEFAULT_VNC_NO_VNC_PORT))
            .expect("default VNC port should be nonzero"),
        provider: provider.to_string(),
        url,
    })
}

async fn list_sandbox_files(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(params): Query<SandboxFilesParams>,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let (record, sandbox) = match read_run_sandbox(&state, &id, IDLE_STOP_AFTER).await {
        Ok(sandbox) => sandbox,
        Err(response) => return response,
    };
    // To `depth` (the immediate children by default), sorted by path, with
    // sizes for files only.
    let path = resolve_path(&params.path, &record.runtime.working_directory);
    match sandbox
        .fs()
        .list_dir(&path, params.depth.unwrap_or(1))
        .await
    {
        Ok(mut entries) => {
            entries.sort_by(|left, right| left.path.cmp(&right.path));
            Json(SandboxFileListResponse {
                data: entries
                    .into_iter()
                    .map(|entry| SandboxFileEntry {
                        is_dir: entry.kind == FileKind::Directory,
                        size:   (entry.kind == FileKind::File)
                            .then_some(entry.size)
                            .flatten()
                            .map(u64::cast_signed),
                        name:   entry.path,
                    })
                    .collect(),
            })
            .into_response()
        }
        Err(err) => ApiError::new(
            StatusCode::NOT_FOUND,
            display_for_log(&err, &SecretRedactor),
        )
        .into_response(),
    }
}

async fn list_sandbox_services(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let (record, sandbox) = match read_run_sandbox(&state, &id, IDLE_STOP_AFTER).await {
        Ok(sandbox) => sandbox,
        Err(response) => return response,
    };
    let provider = record.provider;
    let Some(services) = sandbox.services() else {
        return ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            format!("sandbox provider `{provider}` does not support background services"),
        )
        .into_response();
    };
    let ports = match services.listening_ports().await {
        Ok(ports) => ports,
        Err(err) => {
            return ApiError::new(
                StatusCode::CONFLICT,
                format!("{LIST_SANDBOX_SERVICES_FAILURE_LABEL} failed: {err}"),
            )
            .into_response();
        }
    };
    let signed_previews = sandbox.capabilities().access.signed_preview_urls;
    Json(SandboxServiceListResponse {
        data: services_from_ports(ports, &provider, signed_previews),
    })
    .into_response()
}

/// The driver's listeners grouped by port, previewable ports first.
fn services_from_ports(
    ports: Vec<ListeningPort>,
    provider: &SandboxProviderKind,
    signed_previews: bool,
) -> Vec<SandboxService> {
    let mut services = BTreeMap::<u16, SandboxService>::new();
    for listener in ports {
        push_service(
            &mut services,
            provider,
            signed_previews,
            listener.port,
            listener.address,
            listener.process,
        );
    }
    sorted_services(services)
}

fn sorted_services(services: BTreeMap<u16, SandboxService>) -> Vec<SandboxService> {
    let mut services = services.into_values().collect::<Vec<_>>();
    services.sort_by_key(|service| (!service.preview_supported, service.port));
    services
}

fn push_service(
    services: &mut BTreeMap<u16, SandboxService>,
    provider: &SandboxProviderKind,
    signed_previews: bool,
    port: u16,
    address: String,
    process: Option<String>,
) {
    let service = services.entry(port).or_insert_with(|| SandboxService {
        port,
        addresses: Vec::new(),
        processes: Vec::new(),
        preview_supported: preview_supported(provider, signed_previews, port),
    });
    push_unique(&mut service.addresses, address);
    if let Some(process) = process {
        push_unique(&mut service.processes, process);
    }
}

/// Whether the web app offers a preview for a port: when the driver hands
/// out URLs that open from anywhere (a Docker port forward is only on the
/// server's host), within Daytona's documented port range on Daytona.
fn preview_supported(provider: &SandboxProviderKind, signed_previews: bool, port: u16) -> bool {
    signed_previews && (*provider != SandboxProviderKind::DAYTONA || (3000..=9999).contains(&port))
}

fn push_unique(values: &mut Vec<String>, value: String) {
    if !values.contains(&value) {
        values.push(value);
    }
}

async fn get_sandbox_file(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(params): Query<SandboxFileParams>,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let (record, sandbox) = match read_run_sandbox(&state, &id, IDLE_STOP_AFTER).await {
        Ok(sandbox) => sandbox,
        Err(response) => return response,
    };
    let temp = match NamedTempFile::new() {
        Ok(temp) => temp,
        Err(err) => {
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string())
                .into_response();
        }
    };
    let path = resolve_path(&params.path, &record.runtime.working_directory);
    if let Err(err) = sandbox.fs().download(&path, temp.path()).await {
        return ApiError::new(
            StatusCode::NOT_FOUND,
            display_for_log(&err, &SecretRedactor),
        )
        .into_response();
    }
    match fs::read(temp.path()).await {
        Ok(bytes) => octet_stream_response(bytes.into()),
        Err(err) => {
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response()
        }
    }
}

async fn put_sandbox_file(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(params): Query<SandboxFileParams>,
    body: Bytes,
) -> Response {
    let id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    if let Some(response) = reject_if_archived(state.as_ref(), &id).await {
        return response;
    }
    let (projection, record) = match load_run_sandbox(&state, &id).await {
        Ok(loaded) => loaded,
        Err(response) => return response,
    };
    // An upload is a deliberate change, not a look: it starts the sandbox.
    let sandbox = match state
        .start_run_sandbox(&projection, &record, IDLE_STOP_AFTER)
        .await
    {
        Ok(sandbox) => sandbox,
        Err(err) => return ApiError::from(err).into_response(),
    };
    let temp = match NamedTempFile::new() {
        Ok(temp) => temp,
        Err(err) => {
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string())
                .into_response();
        }
    };
    if let Err(err) = fs::write(temp.path(), &body).await {
        return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response();
    }
    let path = resolve_path(&params.path, &record.runtime.working_directory);
    match sandbox.fs().upload(temp.path(), &path).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            display_for_log(&err, &SecretRedactor),
        )
        .into_response(),
    }
}

/// The run's sandbox record and its handle for a read. A sandbox that is not
/// running is refused with a conflict coded `sandbox_stopped`: reading never
/// starts it.
async fn read_run_sandbox(
    state: &Arc<AppState>,
    run_id: &RunId,
    keep: Duration,
) -> Result<(RunSandboxInstance, Arc<dyn Sandbox>), Response> {
    let (projection, record) = load_run_sandbox(state, run_id).await?;
    let sandbox = state
        .read_run_sandbox(&projection, &record, keep)
        .await
        .map_err(|err| ApiError::from(err).into_response())?;
    Ok((record, sandbox))
}

/// The run's projection and the sandbox record it carries.
async fn load_run_sandbox(
    state: &Arc<AppState>,
    run_id: &RunId,
) -> Result<(Arc<RunProjection>, RunSandboxInstance), Response> {
    let projection = state
        .load_run_projection(run_id)
        .await
        .map_err(IntoResponse::into_response)?;
    let record = projection
        .sandbox
        .as_ref()
        .and_then(fabro_types::RunSandbox::instance)
        .cloned()
        .ok_or_else(|| ApiError::not_found("Run sandbox was not created.").into_response())?;
    Ok((projection, record))
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue};
    use futures_util::FutureExt;

    use super::*;

    async fn a_stopped_boat_sandbox(
        fake: &sandbox_driver_boat::fake_boat::FakeBoat,
    ) -> Arc<dyn Sandbox> {
        use sandbox_driver::SandboxProvider as _;
        let provider = fake.provider();
        let spec = sandbox_driver::SandboxSpec::new(sandbox_driver::SandboxSource::Snapshot {
            id: sandbox_driver::SnapshotId::try_new(sandbox_driver_boat::BASE_SNAPSHOT.to_owned())
                .unwrap(),
        });
        let created = provider.create(&spec, None).await.unwrap();
        created.stop().await.unwrap();
        provider.attach(created.id(), None).await.unwrap()
    }

    #[tokio::test]
    async fn ssh_to_a_stopped_boat_sandbox_points_at_the_terminal_without_starting_it() {
        let fake = sandbox_driver_boat::fake_boat::FakeBoat::start().await;
        let sandbox = a_stopped_boat_sandbox(&fake).await;

        assert_eq!(
            no_ssh_access_message(sandbox.as_ref()),
            Some("This sandbox has no SSH access; use the terminal on the run's Sandbox tab.")
        );
        assert!(fake.requests_to("POST", "/resume").is_empty());
    }

    #[tokio::test]
    async fn boat_metrics_are_the_series_and_monitoring_off_is_a_conflict() {
        use sandbox_driver_boat::fake_boat::InjectedFailure;
        let fake = sandbox_driver_boat::fake_boat::FakeBoat::start().await;
        let sandbox = a_stopped_boat_sandbox(&fake).await;
        let id = sandbox.id().as_str();

        let metrics = boat_sandbox_metrics(&fake.client(), id, MetricsRange::Day)
            .await
            .unwrap();
        assert_eq!(metrics.range, SandboxMetricsRange::X24h);
        assert_eq!(metrics.series.len(), 2);
        assert_eq!(metrics.series[1].cpu_pct, Some(12.5));
        assert_eq!(
            metrics.series[1].ts,
            DateTime::from_timestamp_millis(1_796_558_400_000).unwrap()
        );
        assert_eq!(fake.requests_to("GET", "/metrics")[0].query, "range=24h");

        fake.inject(InjectedFailure::new(
            "GET",
            "/metrics",
            409,
            "monitoring_off",
        ));
        let error = boat_sandbox_metrics(&fake.client(), id, MetricsRange::Hour)
            .await
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::CONFLICT);
        assert_eq!(error.code(), Some(METRICS_UNAVAILABLE_CODE));

        fake.inject(InjectedFailure::new("GET", "/metrics", 500, "internal"));
        let error = boat_sandbox_metrics(&fake.client(), id, MetricsRange::Hour)
            .await
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn a_boat_sandbox_offers_its_desktop() {
        let fake = sandbox_driver_boat::fake_boat::FakeBoat::start().await;
        let sandbox = a_stopped_boat_sandbox(&fake).await;
        assert!(sandbox.vnc().is_some());
        assert!(sandbox.capabilities().access.signed_preview_urls);
    }

    #[test]
    fn terminal_control_accepts_resize_and_close() {
        assert_eq!(
            parse_terminal_control_message(r#"{"type":"resize","cols":120,"rows":32}"#),
            Ok(TerminalClientMessage::Resize(PtySize {
                cols: 120,
                rows: 32,
            }))
        );
        assert_eq!(
            parse_terminal_control_message(r#"{"type":"close"}"#),
            Ok(TerminalClientMessage::Close)
        );
    }

    #[test]
    fn terminal_control_rejects_malformed_oversized_and_zero_resize() {
        assert!(parse_terminal_control_message("{").is_err());
        assert!(parse_terminal_control_message(r#"{"type":"resize","cols":0,"rows":32}"#).is_err());
        assert!(
            parse_terminal_control_message(&"x".repeat(MAX_TERMINAL_CONTROL_BYTES + 1)).is_err()
        );
    }

    #[test]
    fn origin_validation_allows_absent_and_same_origin() {
        assert!(origin_allowed(&HeaderMap::new()));

        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("127.0.0.1:4187"));
        headers.insert("origin", HeaderValue::from_static("http://127.0.0.1:4187"));
        assert!(origin_allowed(&headers));
    }

    #[test]
    fn origin_validation_allows_default_https_port_omitted_from_host() {
        // Browsers omit the port from Host when connecting on default scheme ports.
        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("example.com"));
        headers.insert("origin", HeaderValue::from_static("https://example.com"));
        assert!(origin_allowed(&headers));

        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("100.53.109.177"));
        headers.insert("origin", HeaderValue::from_static("https://100.53.109.177"));
        assert!(origin_allowed(&headers));
    }

    #[test]
    fn origin_validation_allows_default_http_port_omitted_from_host() {
        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("example.com"));
        headers.insert("origin", HeaderValue::from_static("http://example.com"));
        assert!(origin_allowed(&headers));
    }

    #[test]
    fn origin_validation_allows_explicit_default_port_in_host() {
        // RFC-legal but uncommon: client includes the default port explicitly.
        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("example.com:443"));
        headers.insert("origin", HeaderValue::from_static("https://example.com"));
        assert!(origin_allowed(&headers));
    }

    #[test]
    fn origin_validation_rejects_cross_origin_browser_origin() {
        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("127.0.0.1:4187"));
        headers.insert("origin", HeaderValue::from_static("https://evil.example"));
        assert!(!origin_allowed(&headers));
    }

    #[test]
    fn origin_validation_rejects_scheme_mismatch_on_default_port() {
        // Same hostname but Origin uses http (default port 80) while Host carries the
        // HTTPS default port 443 — different effective ports must not match.
        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("example.com:443"));
        headers.insert("origin", HeaderValue::from_static("http://example.com"));
        assert!(!origin_allowed(&headers));
    }

    #[test]
    fn listening_ports_group_by_port_and_sort_previewable_first() {
        let mut node = ListeningPort::new(3000, "127.0.0.1:3000");
        node.process = Some("node".to_string());
        let mut node_v6 = ListeningPort::new(3000, "[::]:3000");
        node_v6.process = Some("node".to_string());
        let mut debug = ListeningPort::new(2500, "[::1]:2500");
        debug.process = Some("pid=168".to_string());
        let services = services_from_ports(
            vec![
                debug,
                node,
                node_v6,
                ListeningPort::new(5173, "0.0.0.0:5173"),
            ],
            &SandboxProviderKind::DAYTONA,
            true,
        );

        assert_eq!(services, vec![
            SandboxService {
                port:              3000,
                addresses:         vec!["127.0.0.1:3000".to_string(), "[::]:3000".to_string()],
                processes:         vec!["node".to_string()],
                preview_supported: true,
            },
            SandboxService {
                port:              5173,
                addresses:         vec!["0.0.0.0:5173".to_string()],
                processes:         vec![],
                preview_supported: true,
            },
            SandboxService {
                port:              2500,
                addresses:         vec!["[::1]:2500".to_string()],
                processes:         vec!["pid=168".to_string()],
                preview_supported: false,
            },
        ]);
    }

    #[test]
    fn preview_support_follows_the_drivers_signed_urls() {
        assert!(!preview_supported(
            &SandboxProviderKind::DAYTONA,
            true,
            2500
        ));
        assert!(preview_supported(&SandboxProviderKind::DAYTONA, true, 3000));
        assert!(preview_supported(&SandboxProviderKind::DAYTONA, true, 9999));
        assert!(!preview_supported(
            &SandboxProviderKind::DAYTONA,
            true,
            10000
        ));
        assert!(!preview_supported(
            &SandboxProviderKind::DOCKER,
            false,
            3000
        ));
        assert!(preview_supported(&SandboxProviderKind::BOAT, true, 80));
        assert!(preview_supported(&SandboxProviderKind::BOAT, true, 12000));
    }

    struct FakeVncSandbox {
        error:      Option<&'static str>,
        viewer_url: &'static str,
    }

    impl VncSandbox for FakeVncSandbox {
        fn vnc_viewer_url(&self) -> futures_util::future::BoxFuture<'_, anyhow::Result<String>> {
            async move {
                match self.error {
                    Some(message) => Err(anyhow::anyhow!("{message}")),
                    None => Ok(self.viewer_url.to_string()),
                }
            }
            .boxed()
        }
    }

    #[tokio::test]
    async fn vnc_preview_response_uses_daytona_defaults() {
        let sandbox = FakeVncSandbox {
            error:      None,
            viewer_url: "https://preview.example.test/vnc.html?autoconnect=true&resize=scale",
        };

        let response = build_vnc_preview_response(&SandboxProviderKind::DAYTONA, &sandbox)
            .await
            .unwrap();

        assert_eq!(
            response.url,
            "https://preview.example.test/vnc.html?autoconnect=true&resize=scale"
        );
        assert_eq!(response.provider, "daytona");
        assert_eq!(response.port.get(), u64::from(DEFAULT_VNC_NO_VNC_PORT));
        assert_eq!(
            response.expires_in_secs.get(),
            u64::try_from(DEFAULT_VNC_TTL_SECS).unwrap()
        );
    }

    #[tokio::test]
    async fn a_boat_desktop_url_is_passed_through_as_boat_gives_it() {
        let sandbox = FakeVncSandbox {
            error:      None,
            viewer_url: "https://desktop.boat.test/s/abc?_token=fake-token",
        };

        let response = build_vnc_preview_response(&SandboxProviderKind::BOAT, &sandbox)
            .await
            .unwrap();

        assert_eq!(
            response.url,
            "https://desktop.boat.test/s/abc?_token=fake-token"
        );
        assert_eq!(response.provider, "boat");
    }

    #[tokio::test]
    async fn vnc_preview_response_maps_provider_failure_to_conflict() {
        let sandbox = FakeVncSandbox {
            error:      Some("computer use failed"),
            viewer_url: "https://preview.example.test/sandbox/6080",
        };

        let response = build_vnc_preview_response(&SandboxProviderKind::DAYTONA, &sandbox)
            .await
            .unwrap_err();

        assert_eq!(response.status(), StatusCode::CONFLICT);
    }
}

#[cfg(test)]
mod retrieve_sandbox_tests {
    use std::collections::BTreeMap;

    use axum::Router;
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use fabro_types::{RunId, WorkflowPath, WorkflowVersion};
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use crate::test_support::{build_test_router, test_app_state, test_register_workflow_version};

    const MINIMAL_DOT: &str = r#"digraph Test {
    graph [goal="Test"]
    start [shape=Mdiamond]
    exit  [shape=Msquare]
    start -> exit
}"#;

    pub(super) fn req_get(uri: &str) -> Request<Body> {
        Request::builder()
            .method("GET")
            .uri(uri)
            .body(Body::empty())
            .expect("sandbox details GET request should build")
    }

    pub(super) async fn body_json(response: axum::response::Response) -> Value {
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body should fit in memory");
        serde_json::from_slice(&bytes).expect("response body should be valid JSON")
    }

    /// Create a run through the API. A run that has not started has a
    /// planned sandbox and nothing else.
    pub(super) async fn create_run(app: &Router) -> RunId {
        let entrypoint = WorkflowPath::new("workflow.fabro").expect("entrypoint should parse");
        let files = BTreeMap::from([(entrypoint.clone(), MINIMAL_DOT.to_string())]);
        let version = WorkflowVersion::new(entrypoint, files, BTreeMap::new())
            .expect("workflow version should build");
        let workflow_version_id = test_register_workflow_version(app, &version, None).await;
        let intent = json!({
            "workflow_version_id": workflow_version_id,
            "target": { "kind": "none" },
            "args": {}
        });
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/runs")
                    .header("content-type", "application/json")
                    .body(Body::from(intent.to_string()))
                    .expect("run creation request should build"),
            )
            .await
            .expect("run creation should route");
        assert_eq!(response.status(), StatusCode::CREATED);
        let body = body_json(response).await;
        body["id"]
            .as_str()
            .expect("run creation response should carry the run id")
            .parse()
            .expect("run id should parse")
    }

    async fn assert_sandbox_not_created_response(response: axum::response::Response) {
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = body_json(response).await;
        assert!(
            body["errors"][0]["detail"]
                .as_str()
                .unwrap_or_default()
                .contains("Run sandbox was not created."),
            "unexpected body: {body}"
        );
    }

    #[tokio::test]
    async fn missing_run_returns_404() {
        let app = build_test_router(test_app_state());
        let absent = RunId::new();
        let response = app
            .oneshot(req_get(&format!("/api/v1/runs/{absent}/sandbox")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = body_json(response).await;
        assert!(
            body["errors"][0]["detail"]
                .as_str()
                .unwrap_or_default()
                .contains("Run not found"),
            "unexpected body: {body}"
        );
    }

    #[tokio::test]
    async fn planned_sandbox_returns_404_from_details_endpoint() {
        let app = build_test_router(test_app_state());
        let run_id = create_run(&app).await;
        let response = app
            .oneshot(req_get(&format!("/api/v1/runs/{run_id}/sandbox")))
            .await
            .unwrap();
        assert_sandbox_not_created_response(response).await;
    }

    #[tokio::test]
    async fn planned_sandbox_rejects_live_operations() {
        let app = build_test_router(test_app_state());
        let run_id = create_run(&app).await;

        for uri in [
            format!("/api/v1/runs/{run_id}/sandbox/services"),
            format!("/api/v1/runs/{run_id}/sandbox/files?path=/workspace"),
            format!("/api/v1/runs/{run_id}/sandbox/file?path=/workspace/README.md"),
        ] {
            let response = app.clone().oneshot(req_get(&uri)).await.unwrap();
            assert_sandbox_not_created_response(response).await;
        }
    }
}

/// A run whose sandbox outlived it: what reads of it answer, and how it is
/// started and stopped again.
#[cfg(test)]
mod retained_sandbox_tests {
    use std::sync::Arc;
    use std::time::Duration;

    use axum::Router;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use chrono::{DateTime, Utc};
    use fabro_store::RunProjection;
    use fabro_types::settings::Size;
    use fabro_types::{
        Checkpoint, CheckpointRecord, Conclusion, DiffSummary, FailureReason, RunDiff, RunId,
        RunSandbox, RunSandboxInstance, RunSandboxPlan, RunSandboxRuntime, RunStatus, RunTiming,
        SandboxProviderKind, StageOutcome, StartRecord, SuccessReason, blob_ref,
    };
    use sandbox_driver::SandboxState;
    use sandbox_driver_testing::{ScriptedProvider, ScriptedSandbox};
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::retrieve_sandbox_tests::{body_json, create_run, req_get};
    use crate::sandbox_access::SandboxInventory;
    use crate::sandbox_access::test_support::petri_scripted_sandbox;
    use crate::server::{AppState, sandbox_idle};
    use crate::test_support::{TestAppStateBuilder, build_test_router};

    const SANDBOX_ID: &str = "retained-1";
    const BASE_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const FIRST_SHA: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const NESTED_SHA: &str = "dddddddddddddddddddddddddddddddddddddddd";
    const LAST_SHA: &str = "cccccccccccccccccccccccccccccccccccccccc";

    struct Harness {
        state:   Arc<AppState>,
        app:     Router,
        run_id:  RunId,
        sandbox: Arc<ScriptedSandbox>,
    }

    impl Harness {
        /// A run that ended successfully, with a Docker sandbox in
        /// `sandbox_state`.
        async fn ended(sandbox_state: SandboxState) -> Self {
            let provider = Arc::new(ScriptedProvider::new("docker"));
            let state = TestAppStateBuilder::new()
                .sandbox_inventory(
                    SandboxInventory::empty()
                        .with_connected(SandboxProviderKind::DOCKER, provider.clone()),
                )
                .build();
            let app = build_test_router(Arc::clone(&state));
            let run_id = create_run(&app).await;
            let sandbox = petri_scripted_sandbox(SANDBOX_ID, &run_id.to_string());
            if sandbox_state == SandboxState::Stopped {
                sandbox_driver::Sandbox::stop(sandbox.as_ref())
                    .await
                    .unwrap();
            }
            provider.register(Arc::clone(&sandbox));
            let harness = Self {
                state,
                app,
                run_id,
                sandbox,
            };
            harness.edit_projection(end_run).await;
            harness
        }

        /// Rewrite the run's stored projection. No pass is pending for the
        /// run, so nothing folds over the edit.
        async fn edit_projection(&self, edit: impl FnOnce(&mut RunProjection)) {
            let mut projection = (*self.projection().await).clone();
            edit(&mut projection);
            let edited =
                sqlx::query("UPDATE petri_projection SET projection_json = ? WHERE run_id = ?")
                    .bind(serde_json::to_string(&projection).unwrap())
                    .bind(self.run_id.to_string())
                    .execute(&self.run_pool())
                    .await
                    .unwrap();
            assert_eq!(edited.rows_affected(), 1);
        }

        /// The database the runs are in.
        fn run_pool(&self) -> sqlx::SqlitePool {
            self.state.store_ref().run_summary_store().pool()
        }

        async fn projection(&self) -> Arc<RunProjection> {
            super::super::super::run_records::projection(&self.state, self.run_id)
                .await
                .unwrap()
                .unwrap()
        }

        async fn blob(&self, text: &str) -> String {
            let hash = self
                .state
                .store_ref()
                .blobs()
                .write(text.as_bytes())
                .await
                .unwrap();
            blob_ref::format_blob_ref(&hash)
        }

        async fn get(&self, path: &str) -> (StatusCode, Value) {
            self.send(req_get(&format!("/api/v1/runs/{}{path}", self.run_id)))
                .await
        }

        async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
            self.send(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/runs/{}{path}", self.run_id))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
        }

        async fn send(&self, request: Request<Body>) -> (StatusCode, Value) {
            let response = self.app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            (status, body_json(response).await)
        }

        fn assert_never_started(&self) {
            assert_eq!(self.sandbox.start_count(), 0);
            assert_eq!(self.sandbox.current_state(), SandboxState::Stopped);
            assert!(!self.state.sandbox_idle.is_armed(self.run_id));
        }
    }

    fn at(rfc3339: &str) -> DateTime<Utc> {
        rfc3339.parse().unwrap()
    }

    fn end_run(projection: &mut RunProjection) {
        let environment = &mut projection.spec.settings.run.environment;
        environment.provider = SandboxProviderKind::DOCKER;
        environment.lifecycle.stop_on_terminal = true;
        environment.resources.cpu = Some(2);
        environment.resources.memory = Some(Size::from_bytes(4 * 1024 * 1024 * 1024));
        environment.resources.disk = None;
        projection.sandbox = Some(RunSandbox::ready(
            RunSandboxPlan {
                provider: SandboxProviderKind::DOCKER,
                image:    None,
                snapshot: None,
            },
            RunSandboxInstance {
                provider:          SandboxProviderKind::DOCKER,
                image:             None,
                snapshot:          None,
                runtime:           RunSandboxRuntime {
                    id:                SANDBOX_ID.to_string(),
                    working_directory: "/workspace".to_string(),
                    repo_cloned:       None,
                    clone_origin_url:  None,
                    clone_branch:      None,
                    workspace_root:    None,
                    repos_root:        None,
                    primary_repo_path: None,
                    primary_repo_link: None,
                },
                ready_duration_ms: None,
                retained:          None,
            },
        ));
        projection.start = Some(StartRecord {
            start_time: at("2026-05-09T12:00:00Z"),
            run_branch: Some("fabro/run/test".to_string()),
            base_sha:   Some(BASE_SHA.to_string()),
        });
        projection.status = RunStatus::Succeeded {
            reason: SuccessReason::Completed,
        };
        projection.conclusion = Some(Conclusion {
            timestamp:            at("2026-05-09T13:00:00Z"),
            status:               StageOutcome::Succeeded,
            timing:               RunTiming::wall_only(1),
            failure:              None,
            final_git_commit_sha: Some(LAST_SHA.to_string()),
            stages:               Vec::new(),
            usage:                None,
            total_retries:        0,
            diff:                 RunDiff::default(),
        });
    }

    fn patch(file: &str) -> String {
        format!(
            "diff --git a/{file} b/{file}\n--- a/{file}\n+++ b/{file}\n@@ -1 +1,2 @@\n old\n+new\n"
        )
    }

    /// A checkpoint of `node`; one on the run branch carries the whole
    /// change so far.
    fn checkpoint(
        seq: u32,
        node: &str,
        sha: &str,
        patch: String,
        files_changed: Option<i64>,
    ) -> CheckpointRecord {
        CheckpointRecord {
            seq,
            checkpoint: Checkpoint {
                timestamp:      at("2026-05-09T12:30:00Z"),
                current_node:   node.to_string(),
                git_commit_sha: Some(sha.to_string()),
            },
            diff: RunDiff {
                patch:   Some(patch),
                summary: None,
            },
            cumulative_diff_summary: files_changed.map(|files_changed| DiffSummary {
                files_changed,
                additions: files_changed,
                deletions: 0,
            }),
        }
    }

    async fn with_checkpoints(harness: &Harness) {
        let first = harness.blob(&patch("first.rs")).await;
        let nested = harness.blob(&patch("nested.rs")).await;
        let last = harness.blob(&patch("last.rs")).await;
        harness
            .edit_projection(|projection| {
                projection.checkpoints = vec![
                    checkpoint(1, "plan", FIRST_SHA, first, Some(1)),
                    checkpoint(2, "child", NESTED_SHA, nested, None),
                    checkpoint(3, "code", LAST_SHA, last, Some(2)),
                ];
            })
            .await;
    }

    fn file_names(body: &Value) -> Vec<&str> {
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["new_file"]["name"].as_str().unwrap())
            .collect()
    }

    #[tokio::test]
    async fn details_describe_a_stopped_sandbox_without_starting_it() {
        let harness = Harness::ended(SandboxState::Stopped).await;

        let (status, body) = harness.get("/sandbox").await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"]["state"], "stopped");
        harness.assert_never_started();
    }

    #[tokio::test]
    async fn details_fill_in_what_docker_does_not_report() {
        let harness = Harness::ended(SandboxState::Stopped).await;

        let (_, body) = harness.get("/sandbox").await;
        let status = &body["status"];
        assert_eq!(status["resources"]["cpu_cores"], 2, "{body}");
        assert_eq!(status["resources"]["memory_mb"], 4096);
        assert_eq!(status["resources"]["disk_mb"], Value::Null);
        // Without the acquisition's record, the run's own start.
        assert_eq!(status["created_at"], "2026-05-09T12:00:00Z");
        assert_eq!(status["updated_at"], "2026-05-09T13:00:00Z");

        // The event as Petri records it.
        let acquired_at = at("2026-05-09T12:00:07Z").timestamp_millis();
        let event = json!({
            "recorded_at": acquired_at,
            "record": {
                "recorded_at": acquired_at,
                "body": { "event": "scope.acquired", "provider": "docker", "instance": SANDBOX_ID },
            },
        });
        sqlx::query(
            "INSERT INTO petri_stream (run_id, stream_seq, item_kind, item_id, event_json) \
             VALUES (?, 100000, 'petri', 'execution 0/4/0', ?)",
        )
        .bind(harness.run_id.to_string())
        .bind(event.to_string())
        .execute(&harness.run_pool())
        .await
        .unwrap();

        let (_, body) = harness.get("/sandbox").await;
        assert_eq!(body["status"]["created_at"], "2026-05-09T12:00:07Z");
    }

    #[tokio::test]
    async fn reads_of_a_stopped_sandbox_are_refused_and_never_start_it() {
        let harness = Harness::ended(SandboxState::Stopped).await;

        let mut answers = Vec::new();
        for path in [
            "/sandbox/files?path=/workspace",
            "/sandbox/file?path=/workspace/README.md",
            "/sandbox/services",
        ] {
            answers.push((path, harness.get(path).await));
        }
        let preview = json!({ "port": 3000, "expires_in_secs": 60 });
        answers.push(("/preview", harness.post("/preview", preview).await));

        for (path, (status, body)) in answers {
            assert_eq!(status, StatusCode::CONFLICT, "{path}: {body}");
            let error = &body["errors"][0];
            assert_eq!(error["code"], "sandbox_stopped", "{path}: {body}");
            assert_eq!(
                error["detail"], "Run sandbox is stopped. Start the sandbox to use it.",
                "{path}"
            );
        }
        // Docker has no desktop to show, running or not.
        let (status, _) = harness.post("/sandbox/vnc", json!({})).await;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
        harness.assert_never_started();
    }

    #[tokio::test]
    async fn run_files_and_commits_of_a_stopped_sandbox_come_from_the_stored_patches() {
        let harness = Harness::ended(SandboxState::Stopped).await;
        with_checkpoints(&harness).await;
        let whole = harness
            .blob(&format!("{}{}", patch("first.rs"), patch("last.rs")))
            .await;
        harness
            .edit_projection(|projection| {
                projection.conclusion.as_mut().unwrap().diff.patch = Some(whole);
            })
            .await;

        let (status, body) = harness.get("/files").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["meta"]["source"], "final_patch");
        assert_eq!(body["meta"]["degraded_reason"], "sandbox_gone");
        assert_eq!(file_names(&body), ["first.rs", "last.rs"]);

        // One checkpoint's own change, and the whole run as a range.
        let (status, body) = harness
            .get(&format!("/files?from_sha={FIRST_SHA}&to_sha={LAST_SHA}"))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["meta"]["scope"], "range");
        assert_eq!(file_names(&body), ["last.rs"]);
        let (_, body) = harness
            .get(&format!("/files?from_sha={BASE_SHA}&to_sha={LAST_SHA}"))
            .await;
        assert_eq!(file_names(&body), ["first.rs", "last.rs"]);
        // Only Git could answer any other range.
        let (status, body) = harness
            .get(&format!("/files?from_sha={LAST_SHA}&to_sha={FIRST_SHA}"))
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["errors"][0]["code"], "sandbox_stopped");

        let (status, body) = harness.get("/commits").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["meta"]["source"], "checkpoints");
        assert_eq!(body["meta"]["base_sha"], BASE_SHA);
        assert_eq!(body["meta"]["head_sha"], LAST_SHA);
        let commits = body["data"].as_array().unwrap();
        // The nested workflow's checkpoint is on no branch of this run.
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[1]["parents"][0]["sha"], FIRST_SHA);
        assert_eq!(
            commits[1]["subject"],
            format!("fabro({}): code (checkpoint)", harness.run_id)
        );

        harness.assert_never_started();
    }

    #[tokio::test]
    async fn run_files_without_a_final_patch_come_from_the_checkpoints() {
        let harness = Harness::ended(SandboxState::Stopped).await;
        with_checkpoints(&harness).await;

        let (status, body) = harness.get("/files").await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(file_names(&body), ["first.rs", "last.rs"]);
        assert_eq!(body["meta"]["to_sha"], LAST_SHA);
        assert_eq!(body["meta"]["total_changed"], 2);
        harness.assert_never_started();
    }

    #[tokio::test]
    async fn an_explicit_start_wakes_the_sandbox_and_arms_its_idle_stop() {
        let harness = Harness::ended(SandboxState::Stopped).await;

        let (status, body) = harness.post("/sandbox/start", json!({})).await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"]["state"], "running");
        assert_eq!(harness.sandbox.start_count(), 1);
        assert!(harness.state.sandbox_idle.is_armed(harness.run_id));

        // Already running: reads work, and a second start changes nothing.
        let (status, body) = harness.get("/sandbox/files?path=/workspace").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, _) = harness.post("/sandbox/start", json!({})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(harness.sandbox.start_count(), 1);
    }

    #[tokio::test]
    async fn a_failed_start_is_reported_and_arms_nothing() {
        let harness = Harness::ended(SandboxState::Stopped).await;
        sandbox_driver::Sandbox::delete(harness.sandbox.as_ref())
            .await
            .unwrap();
        harness
            .edit_projection(|projection| {
                let mut instance = projection.sandbox.clone().unwrap().into_instance().unwrap();
                instance.runtime.id = "missing".to_string();
                let plan = projection.sandbox.as_ref().unwrap().plan().clone();
                projection.sandbox = Some(RunSandbox::ready(plan, instance));
            })
            .await;

        let (status, _) = harness.post("/sandbox/start", json!({})).await;

        assert_eq!(status, StatusCode::CONFLICT);
        assert!(!harness.state.sandbox_idle.is_armed(harness.run_id));
    }

    #[tokio::test]
    async fn an_idle_sandbox_of_an_ended_run_is_stopped() {
        let harness = Harness::ended(SandboxState::Running).await;

        sandbox_idle::arm(&harness.state, harness.run_id, Duration::from_millis(20));

        tokio::time::timeout(Duration::from_secs(5), async {
            while harness.state.sandbox_idle.is_armed(harness.run_id) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the idle stop should run");
        assert_eq!(harness.sandbox.current_state(), SandboxState::Stopped);
        assert_eq!(harness.sandbox.delete_count(), 0);
    }

    #[tokio::test]
    async fn the_idle_stop_leaves_an_active_run_and_a_cancelled_timer_alone() {
        let harness = Harness::ended(SandboxState::Running).await;
        sandbox_idle::arm(&harness.state, harness.run_id, Duration::from_millis(20));
        harness.state.sandbox_idle.cancel(harness.run_id);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(harness.sandbox.stop_count(), 0);

        harness
            .edit_projection(|projection| projection.status = RunStatus::Running)
            .await;
        sandbox_idle::arm(&harness.state, harness.run_id, Duration::from_millis(20));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(harness.sandbox.stop_count(), 0);
    }

    #[tokio::test]
    async fn a_sandbox_stopped_for_a_dead_worker_reads_as_retained() {
        let harness = Harness::ended(SandboxState::Running).await;
        harness
            .edit_projection(|projection| {
                projection.status = RunStatus::Failed {
                    reason: FailureReason::Terminated,
                };
            })
            .await;
        // The worker never recorded the release.
        let projection = harness.projection().await;
        let record = projection.sandbox.as_ref().unwrap().instance().unwrap();
        assert_eq!(record.retained, None);

        harness
            .state
            .stop_exited_worker_sandboxes(&projection.spec.settings.run.environment, harness.run_id)
            .await
            .unwrap();

        let (_, body) = harness.get("/sandbox").await;
        assert_eq!(body["status"]["state"], "stopped", "{body}");
        assert_eq!(body["sandbox"]["retained"], true);
        harness.assert_never_started();
    }

    #[tokio::test]
    async fn an_active_run_has_no_release_outcome_yet() {
        let harness = Harness::ended(SandboxState::Running).await;
        harness
            .edit_projection(|projection| projection.status = RunStatus::Running)
            .await;

        let (status, body) = harness.get("/sandbox").await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["sandbox"]["retained"].is_null(), "{body}");
        assert!(!harness.state.sandbox_idle.is_armed(harness.run_id));
    }
}
