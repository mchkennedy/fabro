//! Ask Fabro on the ACP backend.
//!
//! A run whose settings say `[run.agent] backend = "acp"` and name an agent
//! in `[run.agent.acp]` gets Ask Fabro sessions on that agent: the agent
//! process runs in the run's sandbox (the sandbox driver's long-lived stdio
//! process), in the run's working directory, and owns its model, tools and
//! login. Fabro streams its turns into the session's events as it does the
//! API agent's.
//!
//! Read-only is best effort, as far as the protocol reaches:
//!
//! - Fabro answers the agent's permission requests: it allows the `read`,
//!   `search` and `think` tool kinds and rejects every other kind.
//! - Fabro tells the agent it has no file system or terminal of the client's
//!   (`clientCapabilities`), and selects the agent's own read-only mode when
//!   the settings name one (`read_only_mode`) and the agent offers it.
//! - The analyst contract on the first turn tells the agent not to change
//!   anything.
//!
//! Fabro's two read-only run tools (`fabro_run_get`, `fabro_run_events`) are
//! offered as the MCP server `fabro`, as `[run.agent.acp] fabro_mcp` says
//! (`auto` by default), once the agent's `initialize` says whether it takes
//! HTTP MCP: the run's MCP endpoint over HTTP with an `mcp:run_inspect`
//! token, which lists and runs those two tools for this run and nothing
//! else, when the agent takes HTTP MCP and its sandbox reaches the server;
//! else `fabro mcp start --run` over stdio when a `fabro` binary is where the
//! agent runs; else none, with a notice. The choice is
//! `fabro_tool::mcp_route`'s, shared with workflow runs and `fabro doctor`.
//! The token is masked in everything the session reports (the agent's
//! answer, tool calls, errors and stderr), and a session that would outlive
//! it is restarted with a new one before its next turn. The permission
//! policy allows a request it can tie to one of those two tools by the
//! qualified name `mcp__fabro__<tool>` the request carries (its title when
//! that is the name, or the `toolName` its `_meta` gives) and a kind an MCP
//! call has (`other`, or one that reads); an agent that names the call some
//! other way is decided by kind, as before. Safety does not rest on that
//! recognition: the token reaches nothing but the two read-only tools.
//!
//! None of that stops an agent that runs a tool without asking, or that
//! labels a write as a read: the agent's tools run in the sandbox with the
//! sandbox's permissions. So after every turn Fabro compares the
//! workspace's `git status` with the one before it, logs a warning and
//! tells the user when it changed. That detects a change; it does not
//! prevent or undo one.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use fabro_acp::{
    AcpCommand, AcpError, AcpEvent, AcpSession, AgentInfo, AllowKinds, Launch, McpOffer,
    McpProvider, McpServer, PermissionDecision, SandboxTransport, SessionConfig, SessionOrigin,
    StopReason, ToolCallStatus, ToolKind,
};
use fabro_config::Storage;
use fabro_petri::acp_admission;
use fabro_static::EnvVars;
use fabro_tool::mcp_route::{
    self, Decision, Endpoint, FabroProbe, LocalServer, Place, Route, ServerAddress,
};
use fabro_types::acp_availability::AcpUnavailableReason;
use fabro_types::session_event::{
    SessionAssistantDeltaProps, SessionAssistantMessageProps, SessionCreatedProps,
    SessionNoticeCode, SessionNoticeLevel, SessionNoticeProps, SessionToolCallCompletedProps,
    SessionToolCallStartedProps, SessionTurnFailedCode, SessionTurnInterruptedProps,
    SessionTurnSucceededProps,
};
use fabro_types::settings::run::{AcpAgentSettings, FabroMcpMode};
use fabro_types::{
    ActingUser, AgentBackend, IdpIdentity, RunId, SandboxProviderKind, SessionEventBody, SessionId,
    TurnId, UserPrincipal,
};
use fabro_util::shell;
use pebble_coding_agent::sandbox_driver::SandboxExec;
use sandbox_driver::Sandbox;
use serde_json::Value;
use tokio::time;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use super::super::super::AppState;
use super::super::super::acp_launch::{self, AcpLaunchError};
use super::super::super::session_runtime::{
    AcpSessionRuntime, SessionRuntimeEntry, SessionTurnLease,
};
use super::{
    ProjectedRunSession, SessionSseSender, append_and_send_event, append_run_session_event,
    ask_fabro_run_snapshot_lines, project_run_session, store_error, turn_failed_body,
};
use crate::error::ApiError;
use crate::sandbox_access;
use crate::worker_token::{self, McpGrant};

/// The analyst contract the agent gets on its first turn. `{run_tools}`
/// and `{permissions}` take the text for whether Fabro's run tools are
/// attached.
const ASK_FABRO_ACP_CONTRACT: &str = include_str!("../prompts/ask_fabro_acp.md");

/// The contract's run tools paragraph when the tools are attached.
const RUN_TOOLS_ATTACHED: &str = "Fabro's read-only run tools are attached as the MCP server \
`fabro`: `fabro_run_get` (the run's current status and summary) and `fabro_run_events` (the \
run's event history). Use them for exact or current details about the run; they cannot change \
it. The run snapshot each question carries is orientation and may be stale. Use file read and \
search tools only when the question asks about files, code, artifacts, or implementation \
details.";

/// The contract's run tools paragraph when they are not.
const RUN_TOOLS_ABSENT: &str = "Fabro offers no run tools in this session, so you cannot read \
the run's event history. The run snapshot each question carries is your view of the run. Treat \
it as possibly stale, and say so when a question needs exact or current details that the \
snapshot does not hold. Use file read and search tools only when the question asks about files, \
code, artifacts, or implementation details.";

/// How long the probe for a `fabro` binary in the sandbox may take.
const FABRO_PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long before its run tools' token expires a session's agent is
/// restarted with a new one: longer than a turn may take.
const TOKEN_RENEWAL: Duration = Duration::from_hours(2);

/// The tool kinds Fabro allows when the agent asks permission.
const ALLOWED_TOOL_KINDS: [ToolKind; 3] = [ToolKind::Read, ToolKind::Search, ToolKind::Think];

/// How long the workspace check may take before the turn reports it could
/// not check.
const WORKSPACE_CHECK_TIMEOUT: Duration = Duration::from_secs(30);

/// The most of an earlier conversation Fabro replays to an agent that does
/// not remember it, newest first.
const REPLAY_MAX_MESSAGES: usize = 20;

/// How long an interrupted agent has to end its turn before Fabro stops it.
const CANCEL_GRACE: Duration = Duration::from_secs(10);
const REPLAY_MAX_CHARS: usize = 16_000;

/// The ACP agent the run's settings name for Ask Fabro, when they name one.
/// `Ok(None)` keeps the session on the API, as does a run Fabro could not
/// load (the API path reports that the way it always has).
async fn run_agent(state: &AppState, run_id: RunId) -> Result<Option<AcpAgentSettings>, Response> {
    let Ok(projection) = state.load_run_projection(&run_id).await else {
        return Ok(None);
    };
    let agent = &projection.spec().settings.run.agent;
    if agent.ask_fabro_backend() != AgentBackend::Acp {
        return Ok(None);
    }
    let Some(settings) = fabro_acp::run_agent_settings(agent) else {
        return Ok(None);
    };
    match AcpCommand::from_settings(settings) {
        Ok(_) => Ok(Some(settings.clone())),
        Err(err) => Err(ApiError::bad_request(format!(
            "The run's `[run.agent.acp]` cannot start an agent: {err}"
        ))
        .into_response()),
    }
}

/// Whom a new Ask Fabro session on `run_id` runs its ACP agent for: the
/// user creating it, when the run names an agent and that agent starts for
/// them. `Ok(None)` puts the session on the API: the run names no agent, or
/// the user has no credentials for it.
pub(super) async fn session_owner(
    state: &AppState,
    run_id: RunId,
    user: &UserPrincipal,
) -> Result<Option<ActingUser>, Response> {
    let Some(settings) = run_agent(state, run_id).await? else {
        return Ok(None);
    };
    let owner = ActingUser {
        identity: user.identity.clone(),
        login:    user.login.clone(),
    };
    match acp_launch::for_user(state, &settings, Some(&owner)).await {
        Ok(Launch::Acp(_)) => Ok(Some(owner)),
        Ok(Launch::Api { reason }) => {
            info!(run_id = %run_id, user = %owner.login, reason = %reason, "Ask Fabro session on the API: the run's ACP agent is unavailable to its creator");
            Ok(None)
        }
        Err(err) => {
            Err(ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response())
        }
    }
}

/// Refuse a turn on an ACP session from anyone but its owner: the session's
/// agent runs on the owner's credentials and is reused across turns. A
/// session recorded before sessions had owners is `dev`'s on a server whose
/// only sign-in is the dev token, and no one's otherwise.
pub(super) fn ensure_owner(
    state: &AppState,
    session: &ProjectedRunSession,
    user: &UserPrincipal,
) -> Result<(), ApiError> {
    if session.record.backend != Some(AgentBackend::Acp) {
        return Ok(());
    }
    let owner = effective_owner(state, session.record.owner.as_ref());
    if owner
        .as_ref()
        .is_some_and(|owner| owner.identity == user.identity)
    {
        return Ok(());
    }
    let message = match owner {
        Some(owner) => format!(
            "This conversation runs on {}'s ACP agent credentials, so only they can continue \
             it. Start your own conversation to ask about this run.",
            owner.login
        ),
        None => "This conversation was started before conversations had owners, so no one \
                 can continue it. Start your own conversation to ask about this run."
            .to_string(),
    };
    Err(ApiError::with_code(
        StatusCode::FORBIDDEN,
        message,
        "session_owner_only",
    ))
}

/// The session's owner, or `dev` for an ownerless session on a server whose
/// only sign-in is the dev token.
fn effective_owner(state: &AppState, owner: Option<&ActingUser>) -> Option<ActingUser> {
    owner.cloned().or_else(|| {
        state
            .server_settings()
            .server
            .auth
            .dev_token_only()
            .then(|| ActingUser {
                identity: IdpIdentity::dev(),
                login:    "dev".to_string(),
            })
    })
}

/// Create a session on the run's ACP agent. Nothing starts until the first
/// turn.
pub(super) async fn create_session(
    state: &AppState,
    run_id: RunId,
    title: Option<String>,
    owner: ActingUser,
) -> Response {
    let session_id = SessionId::new();
    let event = match append_run_session_event(
        state,
        run_id,
        session_id,
        SessionEventBody::Created(SessionCreatedProps {
            title,
            model: None,
            provider: None,
            backend: Some(AgentBackend::Acp),
            owner: Some(owner),
        }),
        Utc::now(),
    )
    .await
    {
        Ok(event) => event,
        Err(err) => return store_error(&err).into_response(),
    };
    match project_run_session(session_id, &[event]) {
        Some(session) => (StatusCode::CREATED, Json(session.record)).into_response(),
        None => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Session event projection failed.",
        )
        .into_response(),
    }
}

/// Why the session's agent could not be started.
#[derive(Debug, thiserror::Error)]
enum AcpStartError {
    #[error("run has no sandbox available for Ask Fabro")]
    NoSandbox,
    #[error("run sandbox is unavailable for Ask Fabro: {0}")]
    SandboxUnavailable(#[source] anyhow::Error),
    #[error("the run no longer names an ACP agent in `[run.agent.acp]`")]
    NoAgent,
    #[error("the run's ACP agent cannot start for this conversation's owner ({0})")]
    Unavailable(AcpUnavailableReason),
    #[error("could not decide whether the ACP agent starts: {0}")]
    Launch(#[source] AcpLaunchError),
    #[error("could not start the ACP agent: {0}")]
    Agent(#[source] AcpError),
    #[error("{0}")]
    Internal(String),
}

impl AcpStartError {
    fn code(&self) -> SessionTurnFailedCode {
        match self {
            Self::NoSandbox => SessionTurnFailedCode::NoSandbox,
            Self::SandboxUnavailable(_) => SessionTurnFailedCode::SandboxUnavailable,
            Self::NoAgent | Self::Unavailable(_) | Self::Agent(_) => {
                SessionTurnFailedCode::AgentUnavailable
            }
            Self::Internal(_) | Self::Launch(_) => SessionTurnFailedCode::AgentError,
        }
    }

    fn retryable(&self) -> bool {
        matches!(
            self,
            Self::SandboxUnavailable(_) | Self::Agent(AcpError::Timeout(_))
        )
    }
}

/// Run one turn of an ACP-backed session.
pub(super) async fn run_turn(
    state: Arc<AppState>,
    run_id: RunId,
    session: ProjectedRunSession,
    turn_id: TurnId,
    input: String,
    sender: SessionSseSender,
    turn_lease: SessionTurnLease,
) {
    let session_id = session.record.id;
    let send = |body: SessionEventBody| {
        let state = &state;
        let sender = &sender;
        async move { append_and_send_event(state, sender, run_id, session_id, body, Utc::now()).await }
    };
    if turn_lease.interrupt_requested() {
        let _ = send(SessionEventBody::TurnInterrupted(
            SessionTurnInterruptedProps {
                turn_id,
                error: Some("Interrupted.".to_string()),
            },
        ))
        .await;
        return;
    }

    let entry = turn_lease.entry();
    let mut slot = entry.lock_acp().await;
    if let Some(runtime) = slot.as_ref() {
        if runtime.session.is_alive()
            && run_tools_token_due(runtime.run_tools_expire_at, time::Instant::now())
        {
            info!(session_id = %session_id, turn_id = %turn_id, "Restarting the Ask Fabro ACP agent to renew its run tools' token");
            if let Some(mut stale) = slot.take() {
                stale.session.shutdown().await;
            }
        }
    }
    if slot
        .as_ref()
        .is_none_or(|runtime| !runtime.session.is_alive())
    {
        if let Some(mut stale) = slot.take() {
            stale.session.shutdown().await;
        }
        match start_agent(&state, run_id, &session, turn_id).await {
            Ok(runtime) => {
                watch_shutdown(&state, &entry);
                *slot = Some(runtime);
            }
            Err(err) => {
                let message = redact(&err.to_string());
                error!(error = %message, session_id = %session_id, turn_id = %turn_id, "Failed to start the Ask Fabro ACP agent");
                let _ = send(turn_failed_body(
                    turn_id,
                    message,
                    None,
                    err.code(),
                    err.retryable(),
                ))
                .await;
                return;
            }
        }
    }
    let runtime = slot.as_mut().expect("the ACP slot was just filled");

    for (code, message) in std::mem::take(&mut runtime.pending_notices) {
        let _ = send(notice(turn_id, SessionNoticeLevel::Info, code, message)).await;
    }

    let snapshot = match state.load_run_projection(&run_id).await {
        Ok(projection) => ask_fabro_run_snapshot_lines(&projection, run_id).join("\n"),
        Err(err) => {
            warn!(error = err.detail(), session_id = %session_id, turn_id = %turn_id, "Failed to build Ask Fabro run snapshot");
            format!(
                "Run ID: {run_id}\nRun snapshot unavailable: failed to load current run projection."
            )
        }
    };
    let prompt = turn_prompt(runtime, &input, &snapshot);

    let before = workspace_status(runtime.sandbox.as_ref(), &runtime.working_directory).await;
    let cancel_token = CancellationToken::new();
    turn_lease.attach_cancel_token(&cancel_token);
    let outcome = drive_turn(&state, turn_id, runtime, &prompt, &cancel_token, &send).await;
    runtime.briefed = true;
    let after = workspace_status(runtime.sandbox.as_ref(), &runtime.working_directory).await;
    if let Some(message) = workspace_change(before.as_deref(), after.as_deref()) {
        warn!(session_id = %session_id, turn_id = %turn_id, run_id = %run_id, "Ask Fabro ACP turn changed the workspace");
        let _ = send(notice(
            turn_id,
            SessionNoticeLevel::Warning,
            SessionNoticeCode::WorkspaceChanged,
            message,
        ))
        .await;
    }

    let body = match outcome {
        TurnOutcome::Ended {
            stop_reason,
            output,
        } => {
            if stop_reason == StopReason::Cancelled {
                SessionEventBody::TurnInterrupted(SessionTurnInterruptedProps {
                    turn_id,
                    error: Some("Interrupted.".to_string()),
                })
            } else {
                SessionEventBody::TurnSucceeded(SessionTurnSucceededProps { turn_id, output })
            }
        }
        TurnOutcome::Failed { error, output } => {
            let code = if matches!(error, AcpError::Exited { .. }) {
                SessionTurnFailedCode::AgentUnavailable
            } else {
                SessionTurnFailedCode::AgentError
            };
            if let Some(mut runtime) = slot.take() {
                runtime.session.shutdown().await;
            }
            turn_failed_body(turn_id, redact(&error.to_string()), output, code, false)
        }
        TurnOutcome::Unresponsive => {
            warn!(session_id = %session_id, turn_id = %turn_id, "The Ask Fabro ACP agent ignored the interrupt; stopping it");
            if let Some(mut runtime) = slot.take() {
                runtime.session.shutdown().await;
            }
            SessionEventBody::TurnInterrupted(SessionTurnInterruptedProps {
                turn_id,
                error: Some(
                    "Interrupted; the agent did not stop, so Fabro stopped it.".to_string(),
                ),
            })
        }
        TurnOutcome::Stopped { output } => {
            if let Some(mut runtime) = slot.take() {
                runtime.session.shutdown().await;
            }
            turn_failed_body(
                turn_id,
                "The server is shutting down.".to_string(),
                output,
                SessionTurnFailedCode::AgentError,
                true,
            )
        }
        TurnOutcome::Persist(err) => {
            error!(error = %err, session_id = %session_id, "Failed to record an Ask Fabro ACP event");
            if let Some(mut runtime) = slot.take() {
                runtime.session.shutdown().await;
            }
            turn_failed_body(
                turn_id,
                err.to_string(),
                None,
                SessionTurnFailedCode::AgentError,
                false,
            )
        }
    };
    drop(slot);
    let _ = send(body).await;
}

/// Start the session's agent in the run's sandbox, loading the agent
/// session an earlier process recorded when the agent can.
async fn start_agent(
    state: &AppState,
    run_id: RunId,
    session: &ProjectedRunSession,
    turn_id: TurnId,
) -> Result<AcpSessionRuntime, AcpStartError> {
    let session_id = session.record.id;
    let projection = state
        .load_run_projection(&run_id)
        .await
        .map_err(|err| AcpStartError::Internal(err.detail().to_string()))?;
    let settings = fabro_acp::run_agent_settings(&projection.spec().settings.run.agent)
        .ok_or(AcpStartError::NoAgent)?;
    // The agent runs on its owner's credentials, read now: a credential the
    // owner removed since the session was created stops it here.
    let owner = effective_owner(state, session.record.owner.as_ref());
    let launch = match acp_launch::for_user(state, settings, owner.as_ref()).await {
        Ok(Launch::Acp(launch)) => launch,
        Ok(Launch::Api { reason }) => return Err(AcpStartError::Unavailable(reason)),
        Err(AcpLaunchError::Agent(err)) => return Err(AcpStartError::Agent(err)),
        Err(err) => return Err(AcpStartError::Launch(err)),
    };
    let command = launch.command;
    let read_only_mode = projection
        .spec()
        .settings
        .run
        .agent
        .acp
        .as_ref()
        .and_then(|acp| acp.read_only_mode.clone());
    let sandbox_record = projection
        .sandbox
        .as_ref()
        .ok_or(AcpStartError::NoSandbox)?;
    let instance = sandbox_record.instance().ok_or_else(|| {
        AcpStartError::SandboxUnavailable(anyhow::anyhow!("run sandbox was not created"))
    })?;
    let access = state
        .provider_access()
        .await
        .map_err(|err| AcpStartError::SandboxUnavailable(anyhow::Error::new(err)))?;
    let sandbox = sandbox_access::attach_running_run_sandbox(&access, instance, run_id)
        .await
        .map_err(AcpStartError::SandboxUnavailable)?;
    let working_directory = instance.runtime.working_directory.clone();

    let stored = state
        .stores
        .session_records
        .get_acp_session(session_id)
        .await
        .map_err(|err| AcpStartError::Internal(err.to_string()))?;
    let fabro_mcp = projection
        .spec()
        .settings
        .run
        .agent
        .acp
        .as_ref()
        .and_then(|acp| acp.fabro_mcp)
        .unwrap_or_default();
    let run_tools = Arc::new(RunToolsProvider::new(
        state,
        run_id,
        instance.provider.as_str(),
        Arc::clone(&sandbox),
        fabro_mcp,
    ));
    let mut config = SessionConfig::new(Arc::new(
        AllowKinds::new(ALLOWED_TOOL_KINDS).with_mcp_tools(
            fabro_tool::MCP_SERVER_NAME,
            fabro_tool::READ_ONLY_TOOL_NAMES.iter().copied(),
        ),
    ));
    config.mcp_provider = Some(Arc::clone(&run_tools) as Arc<dyn McpProvider>);
    config.resume.clone_from(&stored);
    config.sensitive = launch.sensitive;
    // On the host, an agent that is not meant to use the host's own sign-in
    // gets the run's empty `HOME`, as the run's stages do.
    let mut transport_env = BTreeMap::new();
    if instance.provider == SandboxProviderKind::LOCAL && !launch.host_sign_in {
        let home = Storage::new(state.server_storage_dir())
            .run_scratch(&run_id)
            .root()
            .join(acp_admission::HOME_DIR);
        std::fs::create_dir_all(&home).map_err(|err| {
            AcpStartError::Internal(format!("could not create the agent's empty HOME: {err}"))
        })?;
        transport_env.insert("HOME".to_string(), home.to_string_lossy().into_owned());
    }
    let transport = SandboxTransport::new(Arc::clone(&sandbox), working_directory.clone())
        .with_env(transport_env);
    let mut session = AcpSession::start(&transport, &command, config)
        .await
        .map_err(AcpStartError::Agent)?;
    info!(
        session_id = %session_id,
        turn_id = %turn_id,
        agent = %command.display_name(),
        origin = ?session.origin(),
        "Started the Ask Fabro ACP agent"
    );
    if let Err(err) = state
        .stores
        .session_records
        .put_acp_session(session_id, run_id, session.session_id(), Utc::now())
        .await
    {
        // The session works without it; only a later load is lost.
        error!(error = %err, session_id = %session_id, "Failed to record the Ask Fabro ACP session id");
    }

    let mut pending_notices = Vec::new();
    let attached = run_tools.notice(&session, &mut pending_notices);
    // The token was signed just before the session started; it lives
    // `WORKER_TOKEN_TTL_SECS`.
    let run_tools_expire_at = attached
        .then(|| time::Instant::now() + Duration::from_secs(worker_token::WORKER_TOKEN_TTL_SECS));
    // The run's model and reasoning effort for the agent. One it does not
    // offer does not stop the session: it runs on the agent's own, and says
    // so.
    apply_agent_defaults(&mut session, &command, &mut pending_notices).await;
    if let Some(mode) = read_only_mode {
        if session.info().has_mode(&mode) {
            if let Err(err) = session.set_mode(&mode).await {
                pending_notices.push((
                    SessionNoticeCode::ReadOnlyModeUnavailable,
                    format!(
                        "The agent refused its read-only mode `{mode}` ({err}); Fabro's permission \
                         answers still apply."
                    ),
                ));
            }
        } else {
            pending_notices.push((
                SessionNoticeCode::ReadOnlyModeUnavailable,
                format!(
                    "The agent does not offer the read-only mode `{mode}` the run's settings \
                     name; Fabro's permission answers still apply."
                ),
            ));
        }
    }

    let briefed = matches!(session.origin(), SessionOrigin::Loaded);
    let replay = if briefed {
        None
    } else {
        earlier_conversation(state, session_id, turn_id).await
    };
    if replay.is_some() {
        let reason = match session.origin() {
            SessionOrigin::NotLoaded { reason } => format!(" ({reason})"),
            _ => String::new(),
        };
        pending_notices.push((
            SessionNoticeCode::ConversationReplayed,
            format!(
                "The agent could not resume this conversation{reason}; Fabro gave it the \
                 earlier turns as text."
            ),
        ));
    }

    Ok(AcpSessionRuntime {
        session,
        sandbox,
        working_directory,
        agent_name: command.display_name(),
        briefed,
        run_tools: attached,
        run_tools_expire_at,
        pending_notices,
        replay,
    })
}

/// Put the session on the model and reasoning effort the run's settings name
/// for the agent; one it does not offer or will not take becomes a notice.
async fn apply_agent_defaults(
    session: &mut AcpSession,
    command: &AcpCommand,
    notices: &mut Vec<(SessionNoticeCode, String)>,
) {
    for note in session
        .apply_defaults(
            command.model.as_deref(),
            command.reasoning_effort.as_deref(),
        )
        .await
    {
        notices.push((SessionNoticeCode::AgentOptionUnavailable, note));
    }
}

/// Fabro's read-only run tools for an Ask Fabro agent, offered once the
/// agent's `initialize` says whether it takes HTTP MCP: the transport is
/// [`mcp_route::choose`]'s, the decision a workflow run's ACP agents and
/// `fabro doctor` share, so the sandbox is probed for a `fabro` binary only
/// when the stdio bridge is the transport in question. The token is the
/// session's `mcp:run_inspect` token: the session masks it in everything it
/// reports.
struct RunToolsProvider {
    run_id:         RunId,
    mode:           FabroMcpMode,
    /// The session's token and where the server listens, or why the tools
    /// cannot be offered at all.
    route:          Result<(String, ServerAddress), String>,
    place:          Place,
    own_executable: Option<PathBuf>,
    sandbox:        Arc<dyn Sandbox>,
    /// What was decided, for the notice the first turn gives.
    decision:       std::sync::Mutex<Option<Decision>>,
}

impl RunToolsProvider {
    fn new(
        state: &AppState,
        run_id: RunId,
        provider: &str,
        sandbox: Arc<dyn Sandbox>,
        mode: FabroMcpMode,
    ) -> Self {
        let route = if mode == FabroMcpMode::Off {
            Err(String::new())
        } else {
            run_tools_route(state, run_id)
        };
        Self {
            run_id,
            mode,
            route,
            place: Place::of_provider(provider, |name| (state.env_lookup)(name)),
            own_executable: (state.env_lookup)(EnvVars::CARGO_BIN_EXE_FABRO)
                .map(PathBuf::from)
                .or_else(|| std::env::current_exe().ok()),
            sandbox,
            decision: std::sync::Mutex::new(None),
        }
    }

    fn decision(&self) -> Option<Decision> {
        self.decision
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Queue the notice that says whether the tools were attached; whether
    /// they were.
    fn notice(&self, session: &AcpSession, notices: &mut Vec<(SessionNoticeCode, String)>) -> bool {
        let name = fabro_tool::MCP_SERVER_NAME;
        let offered = session
            .offered_mcp_servers()
            .iter()
            .find(|(offered, _)| offered == name)
            .map(|(_, transport)| *transport);
        match (self.decision(), offered) {
            (_, Some(transport)) => {
                notices.push((
                    SessionNoticeCode::RunToolsAttached,
                    format!(
                        "Fabro's read-only run tools (fabro_run_get, fabro_run_events) are \
                         attached to the agent as the MCP server `{name}` over {transport}."
                    ),
                ));
                true
            }
            (Some(Decision::Off) | None, None) => false,
            (Some(Decision::Withheld(reason)), None) => {
                notices.push((
                    SessionNoticeCode::RunToolsUnavailable,
                    format!(
                        "Fabro's run tools are not attached to the agent: {reason}. It answers \
                         from the run snapshot and the workspace."
                    ),
                ));
                false
            }
            (Some(Decision::Offer(_)), None) => {
                notices.push((
                    SessionNoticeCode::RunToolsUnavailable,
                    "Fabro's run tools are not attached to the agent: the agent did not take \
                     the MCP server Fabro offered. It answers from the run snapshot and the \
                     workspace."
                        .to_string(),
                ));
                false
            }
        }
    }
}

#[async_trait::async_trait]
impl McpProvider for RunToolsProvider {
    async fn offer(&self, info: &AgentInfo) -> McpOffer {
        let decision = match &self.route {
            _ if self.mode == FabroMcpMode::Off => Decision::Off,
            Err(reason) => Decision::Withheld(reason.clone()),
            Ok((_, address)) => {
                let sandbox = Arc::clone(&self.sandbox);
                mcp_route::choose(
                    Route {
                        mode: self.mode,
                        agent_http: info.mcp_http,
                        address,
                        place: &self.place,
                        own_executable: self.own_executable.as_deref(),
                    },
                    || async move {
                        if fabro_on_path(sandbox.as_ref()).await {
                            FabroProbe::Found
                        } else {
                            FabroProbe::Missing
                        }
                    },
                )
                .await
            }
        };
        let offer = match (&decision, &self.route) {
            (Decision::Offer(transport), Ok((token, _))) => McpOffer {
                servers:   vec![mcp_server(
                    transport.endpoint(&self.run_id.to_string(), token),
                )],
                sensitive: vec![token.clone()],
            },
            _ => McpOffer::default(),
        };
        *self
            .decision
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(decision);
        offer
    }
}

/// The session's `mcp:run_inspect` token and where the server listens, or
/// why the run tools cannot be offered.
fn run_tools_route(state: &AppState, run_id: RunId) -> Result<(String, ServerAddress), String> {
    let token =
        worker_token::issue_mcp_token(state.worker_token_keys(), &run_id, McpGrant::Inspect)
            .map_err(|_| "the session's MCP token could not be signed".to_string())?;
    let local = match state.self_server_target() {
        Ok(target) => match (target.as_http_url(), target.as_unix_socket_path()) {
            (Some(url), _) => LocalServer::Http(url.to_owned()),
            (None, Some(path)) => LocalServer::UnixSocket(path.to_path_buf()),
            (None, None) => return Err("the server's address is unknown".into()),
        },
        Err(err) => {
            warn!(error = %err, run_id = %run_id, "Ask Fabro cannot read the server's own address");
            return Err("the server's address is unknown".into());
        }
    };
    let api = state.server_settings().server.api.clone();
    Ok((token, ServerAddress {
        local,
        public_url: api.url,
        sandbox_url: api.sandbox_url,
    }))
}

fn mcp_server(endpoint: Endpoint) -> McpServer {
    match endpoint {
        Endpoint::Http { name, url, headers } => McpServer::Http { name, url, headers },
        Endpoint::Stdio {
            name,
            command,
            args,
            env,
        } => McpServer::Stdio {
            name,
            command,
            args,
            env,
        },
    }
}

/// Whether the sandbox has a `fabro` binary on its `PATH`. The name is the
/// probe script's argument, never part of it.
async fn fabro_on_path(sandbox: &dyn Sandbox) -> bool {
    let script = format!(
        "sh -c {} sh fabro",
        shell::shell_quote(mcp_route::ON_PATH_SCRIPT)
    );
    SandboxExec::new(sandbox.exec())
        .run(&script, Some(FABRO_PROBE_TIMEOUT), None, None, None)
        .await
        .is_ok_and(|result| result.success())
}

/// Whether the run tools' token, which expires at `expires_at`, is close
/// enough to it that the agent should be restarted with a new one before
/// the next turn.
fn run_tools_token_due(expires_at: Option<time::Instant>, now: time::Instant) -> bool {
    expires_at.is_some_and(|expires_at| expires_at.saturating_duration_since(now) < TOKEN_RENEWAL)
}

/// Stop the session's agent when the server shuts down.
fn watch_shutdown(state: &AppState, entry: &Arc<SessionRuntimeEntry>) {
    let shutdown = state.shutdown_token();
    let entry: Weak<SessionRuntimeEntry> = Arc::downgrade(entry);
    tokio::spawn(async move {
        shutdown.cancelled().await;
        if let Some(entry) = entry.upgrade() {
            entry.clear_acp().await;
        }
    });
}

/// The text of this turn's prompt: the contract and the environment on the
/// agent's first turn (with an earlier conversation it does not remember),
/// then the run snapshot and the question.
fn turn_prompt(runtime: &mut AcpSessionRuntime, input: &str, snapshot: &str) -> String {
    let question = format!(
        "\
Use the following run snapshot as orientation for this turn. Treat it as possibly stale.

<run_snapshot>
{snapshot}
</run_snapshot>

User question:
{input}"
    );
    if runtime.briefed {
        return question;
    }
    let (run_tools, permissions) = if runtime.run_tools {
        (
            RUN_TOOLS_ATTACHED,
            "it allows reading and searching files and Fabro's two run tools, and rejects \
             everything else",
        )
    } else {
        (
            RUN_TOOLS_ABSENT,
            "it allows reading and searching files and rejects everything else",
        )
    };
    let mut prompt = ASK_FABRO_ACP_CONTRACT
        .trim_end()
        .replace("{permissions}", permissions)
        .replace("{run_tools}", run_tools);
    prompt.push_str("\n\n<environment>\n");
    let _ = writeln!(
        prompt,
        "Working directory: {}\nToday's date: {}",
        runtime.working_directory,
        Utc::now().format("%Y-%m-%d")
    );
    prompt.push_str("</environment>\n\n");
    if let Some(replay) = runtime.replay.take() {
        prompt.push_str(&replay);
        prompt.push_str("\n\n");
    }
    prompt.push_str(&question);
    prompt
}

/// The session's earlier user and assistant messages, newest kept within
/// the replay bounds, for an agent that does not remember them.
async fn earlier_conversation(
    state: &AppState,
    session_id: SessionId,
    current: TurnId,
) -> Option<String> {
    let events = state
        .stores
        .session_events
        .list_from(session_id, 1, usize::MAX)
        .await
        .ok()?;
    let messages: Vec<String> = events
        .iter()
        .filter_map(|event| match &event.body {
            SessionEventBody::UserMessage(props) if props.turn_id != current => {
                Some(format!("User: {}", props.text))
            }
            SessionEventBody::AssistantMessage(props) if props.turn_id != current => {
                Some(format!("Assistant: {}", props.text))
            }
            _ => None,
        })
        .collect();
    replay_text(&messages)
}

fn replay_text(messages: &[String]) -> Option<String> {
    if messages.is_empty() {
        return None;
    }
    let mut kept = Vec::new();
    let mut chars = 0;
    for message in messages.iter().rev().take(REPLAY_MAX_MESSAGES) {
        let len = message.chars().count();
        if chars + len > REPLAY_MAX_CHARS && !kept.is_empty() {
            break;
        }
        chars += len;
        kept.push(message.as_str());
    }
    kept.reverse();
    let omitted = messages.len() - kept.len();
    let mut text = String::from(
        "<earlier_conversation>\nThis session continues a conversation you no longer have. \
         Its earlier messages, oldest first:\n",
    );
    if omitted > 0 {
        let _ = writeln!(text, "({omitted} older messages omitted)");
    }
    for message in kept {
        text.push_str(message);
        text.push('\n');
    }
    text.push_str("</earlier_conversation>");
    Some(text)
}

enum TurnOutcome {
    Ended {
        stop_reason: StopReason,
        output:      Option<String>,
    },
    Failed {
        error:  AcpError,
        output: Option<String>,
    },
    /// The server shut down mid-turn.
    Stopped { output: Option<String> },
    /// The agent did not end its turn within [`CANCEL_GRACE`] of the
    /// interrupt.
    Unresponsive,
    /// An event could not be recorded.
    Persist(fabro_store::Error),
}

/// Prompt the agent and record what the turn reports until it ends.
async fn drive_turn<F, Fut>(
    state: &AppState,
    turn_id: TurnId,
    runtime: &mut AcpSessionRuntime,
    prompt: &str,
    cancel_token: &CancellationToken,
    send: F,
) -> TurnOutcome
where
    F: Fn(SessionEventBody) -> Fut,
    Fut: std::future::Future<Output = fabro_store::Result<()>>,
{
    let shutdown = state.shutdown_token();
    let canceller = runtime.session.canceller();
    // The model the turn runs on, when the agent says; else the agent.
    let agent_name = runtime
        .session
        .info()
        .current_model
        .clone()
        .unwrap_or_else(|| runtime.agent_name.clone());
    let mut output = None;
    let mut turn = match runtime.session.prompt(prompt).await {
        Ok(turn) => turn,
        Err(error) => return TurnOutcome::Failed { error, output },
    };
    let mut cancel_sent = false;
    let cancel_grace = time::sleep(Duration::MAX);
    tokio::pin!(cancel_grace);
    loop {
        let next = tokio::select! {
            biased;
            () = shutdown.cancelled() => return TurnOutcome::Stopped { output },
            () = cancel_token.cancelled(), if !cancel_sent => {
                cancel_sent = true;
                cancel_grace
                    .as_mut()
                    .reset(time::Instant::now() + CANCEL_GRACE);
                if let Err(err) = canceller.cancel().await {
                    warn!(error = %err, "Failed to cancel the Ask Fabro ACP turn");
                }
                continue;
            }
            () = &mut cancel_grace, if cancel_sent => return TurnOutcome::Unresponsive,
            next = turn.next() => next,
        };
        let event = match next {
            Ok(Some(event)) => event,
            Ok(None) => {
                return TurnOutcome::Ended {
                    stop_reason: StopReason::EndTurn,
                    output,
                };
            }
            Err(error) => return TurnOutcome::Failed { error, output },
        };
        if let AcpEvent::TurnEnded { stop_reason, .. } = &event {
            return TurnOutcome::Ended {
                stop_reason: stop_reason.clone(),
                output,
            };
        }
        if let AcpEvent::AssistantMessage { text, .. } = &event {
            output = Some(text.clone());
        }
        if let Some(body) = event_body(turn_id, &agent_name, event) {
            if let Err(err) = send(body).await {
                return TurnOutcome::Persist(err);
            }
        }
    }
}

/// The session event an agent event becomes; `None` for what the session
/// does not show (the agent's reasoning, its plan, an allowed request).
fn event_body(turn_id: TurnId, agent_name: &str, event: AcpEvent) -> Option<SessionEventBody> {
    match event {
        AcpEvent::TextDelta { text } => Some(SessionEventBody::AssistantDelta(
            SessionAssistantDeltaProps {
                turn_id,
                delta: text,
            },
        )),
        AcpEvent::AssistantMessage { text, usage } => Some(SessionEventBody::AssistantMessage(
            SessionAssistantMessageProps {
                turn_id,
                text,
                model: Some(agent_name.to_string()),
                usage: usage
                    .and_then(|usage| serde_json::to_value(usage).ok())
                    .unwrap_or(Value::Null),
            },
        )),
        AcpEvent::ToolCallStarted {
            id,
            title,
            kind,
            raw_input,
        } => Some(SessionEventBody::ToolCallStarted(
            SessionToolCallStartedProps {
                turn_id,
                tool_name: tool_name(&title, kind),
                tool_call_id: id,
                arguments: raw_input.unwrap_or(Value::Null),
            },
        )),
        AcpEvent::ToolCallFinished {
            id,
            title,
            kind,
            status,
            output,
        } => {
            let bytes = u64::try_from(output.len()).unwrap_or(u64::MAX);
            Some(SessionEventBody::ToolCallCompleted(
                SessionToolCallCompletedProps {
                    turn_id,
                    tool_name: tool_name(&title, kind),
                    tool_call_id: id,
                    output: Value::String(output),
                    is_error: status == ToolCallStatus::Failed,
                    output_bytes_observed: Some(bytes),
                    output_bytes_retained: Some(bytes),
                    output_bytes_omitted: Some(0),
                },
            ))
        }
        AcpEvent::PermissionDecided {
            title,
            kind,
            decision: PermissionDecision::Reject,
            cancelled: false,
            ..
        } => Some(notice(
            turn_id,
            SessionNoticeLevel::Info,
            SessionNoticeCode::ToolCallRejected,
            format!(
                "Fabro rejected the agent's request to run `{}` ({kind} tool): Ask Fabro is \
                 read-only.",
                title.as_deref().unwrap_or("a tool")
            ),
        )),
        AcpEvent::ThoughtDelta { .. }
        | AcpEvent::Plan { .. }
        | AcpEvent::PermissionDecided { .. }
        | AcpEvent::TurnEnded { .. } => None,
    }
}

/// A tool call's name in the transcript: the agent's title for it, else its
/// kind.
fn tool_name(title: &str, kind: ToolKind) -> String {
    if title.trim().is_empty() {
        kind.to_string()
    } else {
        title.to_string()
    }
}

/// `text` with the secrets Fabro's scanner finds replaced, for an error the
/// session records or logs: the agent's stderr is in it, and the session's
/// own token is already masked by the ACP client.
fn redact(text: &str) -> String {
    fabro_redact::redact_string(text)
}

fn notice(
    turn_id: TurnId,
    level: SessionNoticeLevel,
    code: SessionNoticeCode,
    message: String,
) -> SessionEventBody {
    SessionEventBody::Notice(SessionNoticeProps {
        turn_id,
        level,
        code,
        message,
    })
}

/// The workspace's `git status`, or `None` when it cannot be read (not a
/// repository, no git, the sandbox did not answer).
async fn workspace_status(sandbox: &dyn Sandbox, working_directory: &str) -> Option<String> {
    let result = SandboxExec::new(sandbox.exec())
        .with_working_dir(working_directory.to_string())
        .run(
            "git --no-optional-locks status --porcelain=v1 --untracked-files=all",
            Some(WORKSPACE_CHECK_TIMEOUT),
            None,
            None,
            None,
        )
        .await
        .ok()?;
    result
        .success()
        .then(|| String::from_utf8_lossy(&result.stdout).into_owned())
}

/// What to tell the user when the workspace's status changed over a turn.
fn workspace_change(before: Option<&str>, after: Option<&str>) -> Option<String> {
    match (before, after) {
        (Some(before), Some(after)) if before != after => Some(
            "The workspace's git status changed during this read-only turn. Fabro cannot tell \
             whether the agent or the run made the change; review the workspace."
                .to_string(),
        ),
        (Some(_), None) => Some(
            "Fabro could not read the workspace's git status after this turn, so it could not \
             check that the turn left the workspace unchanged."
                .to_string(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_keeps_the_newest_messages_within_its_bounds() {
        assert_eq!(replay_text(&[]), None);
        let messages: Vec<String> = (0..30).map(|i| format!("User: question {i}")).collect();
        let text = replay_text(&messages).expect("replay");
        assert!(text.contains("(10 older messages omitted)"), "{text}");
        assert!(text.contains("question 29"));
        assert!(!text.contains("question 9\n"));
        let long = vec!["a".repeat(REPLAY_MAX_CHARS), "b".repeat(10)];
        let text = replay_text(&long).expect("replay");
        assert!(text.contains("(1 older messages omitted)"), "{text}");
    }

    #[test]
    fn the_token_is_renewed_only_when_it_is_near_expiry() {
        let now = time::Instant::now();
        assert!(!run_tools_token_due(None, now));
        assert!(!run_tools_token_due(
            Some(now + TOKEN_RENEWAL + Duration::from_mins(1)),
            now
        ));
        assert!(run_tools_token_due(
            Some(now + TOKEN_RENEWAL - Duration::from_mins(1)),
            now
        ));
        assert!(run_tools_token_due(Some(now), now + Duration::from_secs(1)));
    }

    #[test]
    fn a_changed_or_unreadable_status_is_reported() {
        assert_eq!(workspace_change(Some(""), Some("")), None);
        assert_eq!(workspace_change(None, None), None);
        assert_eq!(workspace_change(None, Some("?? x")), None);
        assert!(workspace_change(Some(""), Some("?? x")).is_some());
        assert!(workspace_change(Some(""), None).is_some());
    }

    #[test]
    fn a_rejected_request_is_a_notice_and_an_allowed_one_is_not() {
        let turn_id = TurnId::new();
        let rejected = event_body(turn_id, "agent", AcpEvent::PermissionDecided {
            tool_call_id: Some("t1".into()),
            title:        Some("Write file".into()),
            kind:         ToolKind::Edit,
            decision:     PermissionDecision::Reject,
            cancelled:    false,
        });
        assert!(matches!(
            rejected,
            Some(SessionEventBody::Notice(SessionNoticeProps {
                code: SessionNoticeCode::ToolCallRejected,
                ..
            }))
        ));
        let allowed = event_body(turn_id, "agent", AcpEvent::PermissionDecided {
            tool_call_id: Some("t2".into()),
            title:        Some("Read".into()),
            kind:         ToolKind::Read,
            decision:     PermissionDecision::AllowOnce,
            cancelled:    false,
        });
        assert_eq!(allowed, None);
    }
}

#[cfg(test)]
mod server_tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use fabro_acp::test_support::{ScriptedAcpAgent, Step};
    use fabro_acp::{
        AcpCommand, AcpSession, HostEnvironment, HostTransport, RejectAll, SessionConfig,
    };
    use fabro_config::{RunAgentLayer, RunEnvironmentLayer, RunLayer};
    use fabro_types::session_event::SessionNoticeCode;
    use fabro_types::settings::run::AcpAgentSettings;
    use fabro_types::{AcpAgentId, AgentBackend, IdpIdentity, RunId, SessionId};
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use crate::server::{AppState, spawn_scheduler};
    use crate::test_support::{
        TestAppStateBuilder, build_test_router, default_test_server_settings,
        test_github_user_bearer, test_multi_user_server_settings,
    };

    const DOT: &str = r#"digraph Test {
    graph [goal="Test"]
    start [shape=Mdiamond]
    exit  [shape=Msquare]
    start -> exit
}"#;

    fn api(path: &str) -> String {
        format!("/api/v1{path}")
    }

    fn post_json(path: &str, body: &Value) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri(api(path))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    fn get(path: &str) -> Request<Body> {
        Request::builder()
            .method("GET")
            .uri(api(path))
            .body(Body::empty())
            .unwrap()
    }

    async fn json_response(
        app: &axum::Router,
        request: Request<Body>,
        expected: StatusCode,
    ) -> Value {
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            status,
            expected,
            "unexpected status, body {}",
            String::from_utf8_lossy(&bytes)
        );
        if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("response should be JSON")
        }
    }

    /// A server whose runs default to the ACP agent `acp` and execute in
    /// place. No LLM provider is configured: an ACP session needs none.
    fn acp_state(acp: AcpAgentSettings) -> Arc<AppState> {
        TestAppStateBuilder::new()
            .runtime_settings(default_test_server_settings(), RunLayer {
                environment: Some(RunEnvironmentLayer {
                    id: Some("local".to_string()),
                    ..RunEnvironmentLayer::default()
                }),
                agent: Some(RunAgentLayer {
                    backend: Some(AgentBackend::Acp),
                    acp: Some(acp),
                    ..RunAgentLayer::default()
                }),
                ..RunLayer::default()
            })
            .max_concurrent_runs(2)
            .in_process_execution()
            .build()
    }

    /// A completed local dry run on `workspace`.
    async fn completed_run(app: &axum::Router, workspace: &std::path::Path) -> RunId {
        let path = fabro_types::WorkflowPath::new("workflow.fabro").unwrap();
        let version = fabro_types::WorkflowVersion::new(
            path.clone(),
            std::collections::BTreeMap::from([(path, DOT.to_string())]),
            std::collections::BTreeMap::new(),
        )
        .unwrap();
        let id = crate::test_support::test_register_workflow_version(app, &version, None).await;
        // An explicit title, so the run's ACP agent is not asked for one
        // (its turns are the session's to count).
        let intent = json!({"workflow_version_id": id, "title": "ACP run", "target": {"kind": "folder", "path": workspace}, "environment_id": "local", "args": {"dry_run": true}});
        let created = json_response(app, post_json("/runs", &intent), StatusCode::CREATED).await;
        let run_id = created["id"].as_str().unwrap().to_string();
        let start = Request::builder()
            .method("POST")
            .uri(api(&format!("/runs/{run_id}/start")))
            .body(Body::empty())
            .unwrap();
        json_response(app, start, StatusCode::OK).await;
        for _ in 0..500 {
            let run = json_response(app, get(&format!("/runs/{run_id}")), StatusCode::OK).await;
            match run["lifecycle"]["status"]["kind"].as_str() {
                Some("succeeded") => return run_id.parse().unwrap(),
                Some("failed") => panic!("the dry run failed: {run}"),
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
        panic!("run {run_id} did not complete");
    }

    struct Fixture {
        state:      Arc<AppState>,
        app:        axum::Router,
        run_id:     RunId,
        _workspace: tempfile::TempDir,
    }

    async fn fixture(agent: &ScriptedAcpAgent) -> Fixture {
        fixture_with(agent.settings()).await
    }

    async fn fixture_with(acp: AcpAgentSettings) -> Fixture {
        let state = acp_state(acp);
        spawn_scheduler(Arc::clone(&state));
        let app = build_test_router(Arc::clone(&state));
        let workspace = tempfile::tempdir().unwrap();
        let run_id = completed_run(&app, workspace.path()).await;
        Fixture {
            state,
            app,
            run_id,
            _workspace: workspace,
        }
    }

    impl Fixture {
        async fn create_session(&self) -> (SessionId, Value) {
            let created = json_response(
                &self.app,
                post_json(
                    &format!("/runs/{}/sessions", self.run_id),
                    &json!({ "title": "Ask Fabro" }),
                ),
                StatusCode::CREATED,
            )
            .await;
            (created["id"].as_str().unwrap().parse().unwrap(), created)
        }

        async fn turn(&self, session_id: SessionId, input: &str) -> Vec<Value> {
            let response = self
                .app
                .clone()
                .oneshot(post_json(
                    &format!("/sessions/{session_id}/turns"),
                    &json!({ "input": input }),
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            String::from_utf8(bytes.to_vec())
                .unwrap()
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .map(|data| serde_json::from_str(data).unwrap())
                .collect()
        }

        /// Stop the session's agent, as a server restart would.
        async fn forget_agent(&self, session_id: SessionId) {
            self.state
                .session_runtimes()
                .load_or_create_runtime(session_id)
                .clear_acp()
                .await;
        }
    }

    fn names(events: &[Value]) -> Vec<&str> {
        events
            .iter()
            .map(|event| event["event"].as_str().unwrap())
            .collect()
    }

    fn notices<'a>(events: &'a [Value], code: &str) -> Vec<&'a Value> {
        events
            .iter()
            .filter(|event| {
                event["event"] == "run.session.notice" && event["properties"]["code"] == code
            })
            .collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_acp_run_streams_a_turn_from_its_agent_in_the_workspace() {
        let agent = ScriptedAcpAgent::new()
            .turn(vec![
                Step::tool("read-1", "read", "fn main() {}"),
                Step::chunk("The run "),
                Step::chunk("succeeded."),
                Step::Usage(json!({ "inputTokens": 12, "outputTokens": 3 })),
            ])
            .turn(vec![Step::chunk("Still fine.")]);
        let fixture = fixture(&agent).await;

        let (session_id, created) = fixture.create_session().await;
        assert_eq!(created["backend"], "acp");
        assert_eq!(created["model"], Value::Null);
        let run = json_response(
            &fixture.app,
            get(&format!("/runs/{}", fixture.run_id)),
            StatusCode::OK,
        )
        .await;
        assert_eq!(run["ask_fabro"]["backend"], "acp");
        assert_eq!(run["ask_fabro"]["available"], true, "{}", run["ask_fabro"]);

        let events = fixture.turn(session_id, "How did it go?").await;
        assert_eq!(names(&events), vec![
            "run.session.turn.started",
            "run.session.user_message",
            "run.session.notice",
            "run.session.tool_call.started",
            "run.session.tool_call.completed",
            "run.session.assistant_delta",
            "run.session.assistant_delta",
            "run.session.assistant_message",
            "run.session.turn.succeeded",
        ]);
        // This server has no address of its own on record (it serves no
        // socket), so the run tools cannot be attached, and the turn says so.
        assert_eq!(events[2]["properties"]["code"], "run_tools_unavailable");
        assert!(
            events[2]["properties"]["message"]
                .as_str()
                .unwrap()
                .contains("the server's address is unknown"),
            "{}",
            events[2]
        );
        let completed = &events[4]["properties"];
        assert_eq!(completed["tool_name"], "read tool");
        assert_eq!(completed["output"], "fn main() {}");
        assert_eq!(completed["is_error"], false);
        let message = &events[7]["properties"];
        assert_eq!(message["text"], "The run succeeded.");
        assert_eq!(message["model"], agent.command().display_name());
        assert_eq!(message["usage"]["input_tokens"], 12);
        assert_eq!(
            events[8]["properties"]["output"], "The run succeeded.",
            "{events:#?}"
        );

        // The agent ran in the run's workspace, briefed on its first turn
        // and with the snapshot on every turn, and was offered no run tool.
        let projection = fixture
            .state
            .load_run_projection(&fixture.run_id)
            .await
            .unwrap();
        let working_directory = &projection
            .sandbox
            .as_ref()
            .and_then(fabro_types::RunSandbox::instance)
            .expect("the run's sandbox")
            .runtime
            .working_directory;
        let workspace = tokio::fs::canonicalize(working_directory).await.unwrap();
        let cwd = tokio::fs::canonicalize(agent.cwd().expect("cwd"))
            .await
            .unwrap();
        assert_eq!(cwd, workspace);
        fixture.turn(session_id, "And now?").await;
        let prompts = agent.prompts();
        assert_eq!(prompts.len(), 2);
        assert!(
            prompts[0].starts_with("You are Ask Fabro"),
            "{}",
            prompts[0]
        );
        assert!(prompts[0].contains("<run_snapshot>"));
        assert!(prompts[0].contains(&format!("Run ID: {}", fixture.run_id)));
        assert!(!prompts[0].contains("fabro_run_events"));
        assert!(!prompts[1].contains("You are Ask Fabro"), "{}", prompts[1]);
        assert!(prompts[1].contains("<run_snapshot>"));
        assert!(prompts[1].ends_with("And now?"));
        let new = agent.requests("session/new");
        assert_eq!(new.len(), 1, "one agent serves both turns");
        assert_eq!(new[0]["mcpServers"], json!([]));

        let listed = json_response(
            &fixture.app,
            get(&format!("/runs/{}/sessions", fixture.run_id)),
            StatusCode::OK,
        )
        .await;
        assert_eq!(listed["data"][0]["backend"], "acp");
    }

    /// A fixture whose server is served on a loopback port and recorded as
    /// this server's address, in storage of its own, so Ask Fabro can attach
    /// the run's MCP endpoint and the agent can reach it.
    struct ServedFixture {
        fixture:  Fixture,
        _storage: tempfile::TempDir,
    }

    async fn served_fixture(acp: AcpAgentSettings) -> ServedFixture {
        use fabro_config::bind::Bind;
        use fabro_config::daemon::ServerDaemon;
        use fabro_config::storage::Storage;

        let storage = tempfile::tempdir().unwrap();
        let settings = fabro_config::ServerSettingsBuilder::from_toml(&format!(
            "_version = 1\n\n[server.storage]\nroot = \"{}\"\n\n[server.auth]\nmethods = [\"dev-token\"]\n",
            storage.path().display()
        ))
        .unwrap();
        let state = TestAppStateBuilder::new()
            .runtime_settings(settings, RunLayer {
                environment: Some(RunEnvironmentLayer {
                    id: Some("local".to_string()),
                    ..RunEnvironmentLayer::default()
                }),
                agent: Some(RunAgentLayer {
                    backend: Some(AgentBackend::Acp),
                    acp: Some(acp),
                    ..RunAgentLayer::default()
                }),
                ..RunLayer::default()
            })
            .max_concurrent_runs(2)
            .in_process_execution()
            .build();
        spawn_scheduler(Arc::clone(&state));
        let app = build_test_router(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let serving = app.clone();
        tokio::spawn(async move {
            let _ = axum::serve(listener, serving).await;
        });
        let runtime_directory = Storage::new(state.server_storage_dir()).runtime_directory();
        std::fs::create_dir_all(runtime_directory.record_path().parent().unwrap()).unwrap();
        ServerDaemon::new(
            std::process::id(),
            Bind::Tcp(addr),
            storage.path().join("server.log"),
        )
        .write(&runtime_directory)
        .unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let run_id = completed_run(&app, workspace.path()).await;
        ServedFixture {
            fixture:  Fixture {
                state,
                app,
                run_id,
                _workspace: workspace,
            },
            _storage: storage,
        }
    }

    /// An agent that takes HTTP MCP is given the run's endpoint with a
    /// read-only token: it lists exactly the two read-only tools, its
    /// permission request for one is allowed by name, the call reads this
    /// run, and the same token cannot read another run. The turn says the
    /// tools are attached, the contract names them, and the token is in no
    /// session event.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_agent_that_takes_http_mcp_reads_the_run_through_its_read_only_tools() {
        let agent = ScriptedAcpAgent::new().mcp_capabilities(true, false);
        let served = served_fixture(agent.settings()).await;
        let fixture = &served.fixture;
        let other_run = {
            let workspace = tempfile::tempdir().unwrap();
            completed_run(&fixture.app, workspace.path()).await
        };
        let run_id = fixture.run_id.to_string();
        let agent = agent.turn(vec![
            Step::mcp_list("fabro"),
            Step::mcp_call("fabro", "fabro_run_get", &json!({ "run_id": run_id })),
            Step::mcp_call(
                "fabro",
                "fabro_run_get",
                &json!({ "run_id": other_run.to_string() }),
            ),
            Step::mcp_call("fabro", "fabro_run_create", &json!({})),
            Step::chunk("Read it."),
        ]);
        // The agent reads its script at each turn: write the one with the turn.
        let _rewritten = agent.settings();
        let (session_id, _) = fixture.create_session().await;
        let events = fixture.turn(session_id, "What is the run doing?").await;
        assert!(
            names(&events).contains(&"run.session.turn.succeeded"),
            "{events:#?}"
        );

        let attached = notices(&events, "run_tools_attached");
        assert_eq!(attached.len(), 1, "{events:#?}");
        assert!(
            attached[0]["properties"]["message"]
                .as_str()
                .unwrap()
                .contains("over http"),
            "{}",
            attached[0]
        );
        let new = agent.requests("session/new");
        let offered = &new[0]["mcpServers"];
        assert_eq!(offered.as_array().unwrap().len(), 1, "{offered}");
        assert_eq!(offered[0]["type"], "http");
        assert_eq!(offered[0]["name"], "fabro");
        assert!(
            offered[0]["url"]
                .as_str()
                .unwrap()
                .ends_with(&format!("/api/v1/runs/{run_id}/mcp")),
            "{offered}"
        );
        let bearer = offered[0]["headers"][0]["value"].as_str().unwrap();
        let token = bearer.strip_prefix("Bearer ").unwrap();
        assert!(
            !serde_json::to_string(&events).unwrap().contains(token),
            "the token is in no session event"
        );

        let results = agent.mcp_results();
        assert_eq!(results.len(), 4, "{results:#?}");
        let mut listed: Vec<&str> = results[0]["response"]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        listed.sort_unstable();
        assert_eq!(listed, ["fabro_run_events", "fabro_run_get"]);
        let read = &results[1]["response"]["result"];
        assert_eq!(read["isError"], false, "{read}");
        assert_eq!(read["structuredContent"]["run_id"], run_id, "{read}");
        let foreign = &results[2]["response"];
        assert_eq!(
            foreign["result"]["isError"], true,
            "the token reads its own run only: {foreign}"
        );
        // A tool outside the set: allowed by kind it is not, so the
        // permission is rejected and the agent never reaches the server.
        assert_eq!(results[3]["rejected"], true, "{}", results[3]);
        let answers = agent.permission_answers();
        let selected: Vec<&str> = answers
            .iter()
            .map(|answer| answer["outcome"]["optionId"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(selected, ["once", "once", "reject"], "{answers:#?}");

        let prompt = &agent.prompts()[0];
        assert!(prompt.contains("`fabro_run_events`"), "{prompt}");
        assert!(!prompt.contains("offers no run tools"), "{prompt}");
    }

    /// An agent that repeats the servers it was offered (in its answer, a
    /// tool call and its stderr, then crashing so that stderr is in the
    /// turn's error) leaks the token into no session event.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_token_the_agent_repeats_is_in_no_session_event() {
        let agent = ScriptedAcpAgent::new()
            .mcp_capabilities(true, false)
            .turn(vec![Step::EchoServers, Step::Crash(3)]);
        let served = served_fixture(agent.settings()).await;
        let (session_id, _) = served.fixture.create_session().await;
        let events = served.fixture.turn(session_id, "Hi").await;
        assert!(
            names(&events).contains(&"run.session.turn.failed"),
            "{events:#?}"
        );
        let new = agent.requests("session/new");
        let bearer = new[0]["mcpServers"][0]["headers"][0]["value"]
            .as_str()
            .unwrap();
        let token = bearer.strip_prefix("Bearer ").unwrap();
        let recorded = serde_json::to_string(&events).unwrap();
        assert!(!recorded.contains(token), "{recorded}");
        assert!(recorded.contains(fabro_acp::MASK), "{recorded}");
    }

    /// `fabro_mcp = "off"` offers the agent nothing and says nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fabro_mcp_off_attaches_nothing_silently() {
        let agent = ScriptedAcpAgent::new().mcp_capabilities(true, false);
        let mut settings = agent.settings();
        settings.fabro_mcp = Some(fabro_types::settings::run::FabroMcpMode::Off);
        let served = served_fixture(settings).await;
        let (session_id, _) = served.fixture.create_session().await;
        let events = served.fixture.turn(session_id, "Hi").await;
        assert!(notices(&events, "run_tools_attached").is_empty());
        assert!(notices(&events, "run_tools_unavailable").is_empty());
        assert_eq!(agent.requests("session/new")[0]["mcpServers"], json!([]));
        assert!(agent.prompts()[0].contains("offers no run tools"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reads_are_allowed_and_everything_else_is_rejected_with_a_notice() {
        let agent = ScriptedAcpAgent::new().turn(vec![
            Step::ask("c-read", "read"),
            Step::ask("c-search", "search"),
            Step::ask("c-edit", "edit"),
            Step::ask("c-exec", "execute"),
            Step::ask("c-fetch", "fetch"),
            Step::chunk("done"),
        ]);
        let fixture = fixture(&agent).await;
        let (session_id, _) = fixture.create_session().await;

        let events = fixture.turn(session_id, "Look around").await;
        assert!(names(&events).contains(&"run.session.turn.succeeded"));
        let answers: Vec<String> = agent
            .permission_answers()
            .iter()
            .map(|answer| {
                answer["outcome"]["optionId"]
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        assert_eq!(answers.len(), 5, "{:?}", agent.permission_answers());
        // The scripted agent offers `once`, `always` and `reject`: reads and
        // searches are allowed once, the rest rejected.
        assert_eq!(answers, ["once", "once", "reject", "reject", "reject"]);
        assert_eq!(
            notices(&events, "tool_call_rejected").len(),
            3,
            "{events:#?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_turn_that_changes_the_workspace_is_reported() {
        let agent = ScriptedAcpAgent::new()
            .turn(vec![Step::chunk("looked")])
            .turn(vec![Step::Write("sneaky.txt".into()), Step::chunk("wrote")]);
        // The run's sandbox workspace is a git checkout (a host run commits
        // its checkpoints there), so the check can read its status.
        let fixture = fixture(&agent).await;
        let (session_id, _) = fixture.create_session().await;

        let quiet = fixture.turn(session_id, "Just read").await;
        assert!(
            notices(&quiet, "workspace_changed").is_empty(),
            "{quiet:#?}"
        );

        let events = fixture.turn(session_id, "Change nothing").await;
        let changed = notices(&events, "workspace_changed");
        assert_eq!(changed.len(), 1, "{events:#?}");
        assert_eq!(changed[0]["properties"]["level"], "warning");
        assert_eq!(
            events.last().unwrap()["event"],
            "run.session.turn.succeeded",
            "the notice comes before the turn ends"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_interrupt_cancels_the_agents_turn() {
        let agent = ScriptedAcpAgent::new().turn(vec![Step::chunk("thinking"), Step::WaitCancel]);
        let fixture = fixture(&agent).await;
        let (session_id, _) = fixture.create_session().await;

        let app = fixture.app.clone();
        let streaming = tokio::spawn(async move {
            let response = app
                .oneshot(post_json(
                    &format!("/sessions/{session_id}/turns"),
                    &json!({ "input": "Take your time" }),
                ))
                .await
                .unwrap();
            let turn_id = response.headers()["x-fabro-turn-id"]
                .to_str()
                .unwrap()
                .to_string();
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            (turn_id, String::from_utf8(bytes.to_vec()).unwrap())
        });
        for _ in 0..500 {
            if !agent.prompts().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let detail = json_response(
            &fixture.app,
            get(&format!("/sessions/{session_id}")),
            StatusCode::OK,
        )
        .await;
        let turn_id = detail["active_turn"]["id"]
            .as_str()
            .expect("active turn")
            .to_string();
        json_response(
            &fixture.app,
            post_json(
                &format!("/sessions/{session_id}/turns/{turn_id}/interrupt"),
                &json!({}),
            ),
            StatusCode::ACCEPTED,
        )
        .await;
        let (streamed_turn, body) = tokio::time::timeout(Duration::from_secs(20), streaming)
            .await
            .expect("the cancelled turn ends")
            .unwrap();
        assert_eq!(streamed_turn, turn_id);
        assert!(body.contains("run.session.turn.interrupted"), "{body}");
        assert!(!body.contains("run.session.turn.succeeded"), "{body}");
        assert_eq!(agent.requests("session/cancel").len(), 1);

        let detail = json_response(
            &fixture.app,
            get(&format!("/sessions/{session_id}")),
            StatusCode::OK,
        )
        .await;
        assert_eq!(detail["status"], "idle");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_new_agent_loads_the_stored_session_when_it_can() {
        let agent = ScriptedAcpAgent::new()
            .load_session()
            .turn(vec![Step::chunk("first")])
            .turn(vec![Step::chunk("second")]);
        let fixture = fixture(&agent).await;
        let (session_id, _) = fixture.create_session().await;

        fixture.turn(session_id, "One").await;
        let stored = fixture
            .state
            .stores
            .session_records
            .get_acp_session(session_id)
            .await
            .unwrap()
            .expect("the agent session id is stored");
        fixture.forget_agent(session_id).await;

        let events = fixture.turn(session_id, "Two").await;
        assert!(names(&events).contains(&"run.session.turn.succeeded"));
        assert!(
            notices(&events, "conversation_replayed").is_empty(),
            "{events:#?}"
        );
        let loads = agent.requests("session/load");
        assert_eq!(loads.len(), 1);
        assert_eq!(loads[0]["sessionId"], stored);
        let prompts = agent.prompts();
        assert!(
            !prompts[1].contains("You are Ask Fabro"),
            "a loaded agent has its brief"
        );
        assert!(!prompts[1].contains("<earlier_conversation>"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_agent_that_cannot_load_gets_the_conversation_replayed() {
        let agent = ScriptedAcpAgent::new()
            .turn(vec![Step::chunk("first answer")])
            .turn(vec![Step::chunk("second answer")]);
        let fixture = fixture(&agent).await;
        let (session_id, _) = fixture.create_session().await;

        fixture.turn(session_id, "First question").await;
        fixture.forget_agent(session_id).await;

        let events = fixture.turn(session_id, "Second question").await;
        assert!(names(&events).contains(&"run.session.turn.succeeded"));
        let replayed = notices(&events, "conversation_replayed");
        assert_eq!(replayed.len(), 1, "{events:#?}");
        let prompts = agent.prompts();
        let second = &prompts[1];
        assert!(
            second.starts_with("You are Ask Fabro"),
            "a new agent is briefed again"
        );
        let replay = second
            .split("<earlier_conversation>")
            .nth(1)
            .expect("the earlier conversation")
            .split("</earlier_conversation>")
            .next()
            .unwrap();
        assert!(replay.contains("User: First question"), "{replay}");
        assert!(replay.contains("Assistant: first answer"), "{replay}");
        assert!(!replay.contains("Second question"), "{replay}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_agent_that_cannot_start_fails_the_turn_as_unavailable() {
        let fixture = fixture_with(AcpAgentSettings {
            command: Some("fabro-test-no-such-acp-agent --acp".into()),
            ..AcpAgentSettings::default()
        })
        .await;
        let (session_id, created) = fixture.create_session().await;
        assert_eq!(created["backend"], "acp");

        let events = fixture.turn(session_id, "Hello?").await;
        let failed = events
            .iter()
            .find(|event| event["event"] == "run.session.turn.failed")
            .unwrap_or_else(|| panic!("the turn fails: {events:#?}"));
        assert_eq!(failed["properties"]["code"], "agent_unavailable");
        assert!(
            failed["properties"]["error"]
                .as_str()
                .unwrap()
                .contains("fabro-test-no-such-acp-agent"),
            "{failed}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_read_only_mode_is_selected_when_offered_and_reported_when_not() {
        let offered = ScriptedAcpAgent::new().modes(&["default", "plan"], "default");
        let mut settings = offered.settings();
        settings.read_only_mode = Some("plan".into());
        let fixture = fixture_with(settings).await;
        let (session_id, _) = fixture.create_session().await;
        let events = fixture.turn(session_id, "Hi").await;
        assert!(
            notices(&events, "read_only_mode_unavailable").is_empty(),
            "{events:#?}"
        );
        let set = offered.requests("session/set_mode");
        assert_eq!(set.len(), 1);
        assert_eq!(set[0]["modeId"], "plan");

        let missing = ScriptedAcpAgent::new().modes(&["default"], "default");
        let mut settings = missing.settings();
        settings.read_only_mode = Some("plan".into());
        let fixture = fixture_with(settings).await;
        let (session_id, _) = fixture.create_session().await;
        let events = fixture.turn(session_id, "Hi").await;
        assert_eq!(
            notices(&events, "read_only_mode_unavailable").len(),
            1,
            "{events:#?}"
        );
        assert!(missing.requests("session/set_mode").is_empty());
        assert!(names(&events).contains(&"run.session.turn.succeeded"));
    }

    // Petri's admission at the pinned revision refuses `model` and
    // `reasoning_effort` in `[run.agent.acp]`, so no run can be created
    // with them here: the defaults are exercised on a session directly.
    #[tokio::test]
    async fn the_runs_model_and_effort_are_selected_and_one_not_offered_is_a_notice() {
        let agent = ScriptedAcpAgent::new()
            .models(&[("sonnet", "Sonnet"), ("opus", "Opus")], "sonnet")
            .efforts(&["low", "high"], "low");
        let mut settings = agent.settings();
        settings.model = Some("opus".into());
        settings.reasoning_effort = Some("extreme".into());
        let command = AcpCommand::from_settings(&settings).unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let transport = HostTransport::new(workspace.path(), HostEnvironment::Inherit);
        let mut session = AcpSession::start(
            &transport,
            &command,
            SessionConfig::new(Arc::new(RejectAll)),
        )
        .await
        .expect("the session starts");

        let mut notices = Vec::new();
        super::apply_agent_defaults(&mut session, &command, &mut notices).await;

        assert_eq!(agent.requests("session/set_config_option"), [json!({
            "sessionId": "sess-1", "configId": "model", "value": "opus",
        })]);
        assert_eq!(session.info().current_model.as_deref(), Some("opus"));
        // The effort is not offered: the session goes on, and says so.
        assert_eq!(notices, [(
            SessionNoticeCode::AgentOptionUnavailable,
            "The agent does not offer the reasoning effort `extreme` (it offers: low, high); it \
             runs on its own."
                .to_string()
        )]);
        session.shutdown().await;
    }

    /// A server with the dev token and GitHub sign-in for `alice` and `bob`,
    /// whose runs default to the catalog agent `claude`: `agent`, with the
    /// credential slot `CLAUDE_CODE_OAUTH_TOKEN`. `alice` has stored a value
    /// for it; `bob` has not.
    async fn multi_user_fixture(agent: &ScriptedAcpAgent) -> Fixture {
        let state = TestAppStateBuilder::new()
            .runtime_settings(
                test_multi_user_server_settings(&["alice", "bob"], ""),
                RunLayer {
                    environment: Some(RunEnvironmentLayer {
                        id: Some("local".to_string()),
                        ..RunEnvironmentLayer::default()
                    }),
                    agent: Some(RunAgentLayer {
                        backend: Some(AgentBackend::Acp),
                        acp: Some(AcpAgentSettings {
                            id: Some("claude".into()),
                            ..AcpAgentSettings::default()
                        }),
                        ..RunAgentLayer::default()
                    }),
                    ..RunLayer::default()
                },
            )
            .max_concurrent_runs(2)
            .in_process_execution()
            .build();
        spawn_scheduler(Arc::clone(&state));
        let app = build_test_router(Arc::clone(&state));
        let command = agent.command();
        let mut line = vec![command.program];
        line.extend(command.args);
        json_response(
            &app,
            post_json(
                "/acp-agents",
                &json!({
                    "id": "claude",
                    "display_name": "Claude",
                    "command": line,
                    "credential_env": ["CLAUDE_CODE_OAUTH_TOKEN"],
                }),
            ),
            StatusCode::CREATED,
        )
        .await;
        state
            .stores
            .user_acp_credentials
            .set(
                &IdpIdentity::new("https://github.com", "1001").unwrap(),
                &AcpAgentId::new("claude").unwrap(),
                &BTreeMap::from([(
                    "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
                    ALICE_TOKEN.to_string(),
                )]),
                chrono::Utc::now(),
            )
            .await
            .unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let run_id = completed_run(&app, workspace.path()).await;
        Fixture {
            state,
            app,
            run_id,
            _workspace: workspace,
        }
    }

    const ALICE_TOKEN: &str = "sk-alice-ask-fabro-5d1e";

    fn as_user(mut request: Request<Body>, subject: &str, login: &str) -> Request<Body> {
        request.headers_mut().insert(
            "authorization",
            test_github_user_bearer(subject, login).parse().unwrap(),
        );
        request
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_acp_session_runs_on_its_owners_credentials_and_refuses_anyone_else() {
        let agent = ScriptedAcpAgent::new().reply("Hello from Claude.");
        let fixture = multi_user_fixture(&agent).await;
        let sessions = format!("/runs/{}/sessions", fixture.run_id);

        let created = json_response(
            &fixture.app,
            as_user(
                post_json(&sessions, &json!({ "title": "Alice asks" })),
                "1001",
                "alice",
            ),
            StatusCode::CREATED,
        )
        .await;
        assert_eq!(created["backend"], "acp", "{created}");
        assert_eq!(created["owner"]["login"], "alice", "{created}");
        let session_id = created["id"].as_str().unwrap().to_string();

        let turn = |subject: &'static str, login: &'static str| {
            as_user(
                post_json(
                    &format!("/sessions/{session_id}/turns"),
                    &json!({ "input": "What happened?" }),
                ),
                subject,
                login,
            )
        };
        let response = fixture
            .app
            .clone()
            .oneshot(turn("1001", "alice"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains("run.session.turn.succeeded"), "{body}");
        assert!(!body.contains(ALICE_TOKEN), "the token is in no event");
        assert_eq!(
            agent.environment()["CLAUDE_CODE_OAUTH_TOKEN"],
            ALICE_TOKEN,
            "the agent runs on alice's credentials"
        );
        assert!(
            agent.environment()["HOME"].ends_with(fabro_petri::acp_admission::HOME_DIR),
            "a host agent gets the run's empty HOME: {:?}",
            agent.environment().get("HOME")
        );

        let refused = json_response(&fixture.app, turn("1002", "bob"), StatusCode::FORBIDDEN).await;
        assert_eq!(
            refused["errors"][0]["code"], "session_owner_only",
            "{refused}"
        );
        assert!(
            refused.to_string().contains("Start your own conversation"),
            "{refused}"
        );

        // Bob has no credentials for the agent: his own session is on the
        // API, which this server has no provider for.
        let response = fixture
            .app
            .clone()
            .oneshot(as_user(
                post_json(&sessions, &json!({ "title": "Bob asks" })),
                "1002",
                "bob",
            ))
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_ne!(body["backend"], "acp", "{status}: {body}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_runs_title_is_written_on_its_creators_credentials_before_it_starts() {
        let agent = ScriptedAcpAgent::new().reply(r#"{"title": "Alice names her run"}"#);
        let fixture = multi_user_fixture(&agent).await;
        let path = fabro_types::WorkflowPath::new("workflow.fabro").unwrap();
        let version = fabro_types::WorkflowVersion::new(
            path.clone(),
            std::collections::BTreeMap::from([(path, DOT.to_string())]),
            std::collections::BTreeMap::new(),
        )
        .unwrap();
        let id =
            crate::test_support::test_register_workflow_version(&fixture.app, &version, None).await;
        let workspace = tempfile::tempdir().unwrap();
        let intent = json!({"workflow_version_id": id, "target": {"kind": "folder", "path": workspace.path()}, "environment_id": "local", "args": {"dry_run": true}});
        let created = json_response(
            &fixture.app,
            as_user(post_json("/runs", &intent), "1001", "alice"),
            StatusCode::CREATED,
        )
        .await;
        let run_id = created["id"].as_str().unwrap().to_string();
        for _ in 0..500 {
            let run = json_response(
                &fixture.app,
                get(&format!("/runs/{run_id}")),
                StatusCode::OK,
            )
            .await;
            if run["title"] == "Alice names her run" {
                assert_eq!(
                    agent.environment()["CLAUDE_CODE_OAUTH_TOKEN"],
                    ALICE_TOKEN,
                    "the title is written on alice's credentials"
                );
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the run's title was not written by its creator's agent");
    }
}
