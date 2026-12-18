//! A multi-turn session with an ACP agent.
//!
//! [`AcpSession::start`] spawns the agent through a [`Transport`], runs
//! `initialize` (recording what the agent can do), then `session/load` with
//! a stored session id when one is given and the agent can load sessions,
//! else `session/new`. An agent that answers either with `auth_required` is
//! authenticated with the API-key method it advertised, as Petri's ACP
//! client does, and asked again. Each [`AcpSession::prompt`] is one
//! `session/prompt` turn whose progress arrives as [`AcpEvent`]s from
//! [`Turn::next`]; [`AcpCanceller`] sends `session/cancel` from another task
//! while a turn runs.
//!
//! The client advertises no file system and no terminal capability, so the
//! agent uses its own tools. Every `session/request_permission` the agent
//! sends is put to the caller's [`PermissionPolicy`] with the tool call's
//! kind, title and options; any other request from the agent is answered
//! with "method not found". The agent decides which of its tool calls ask:
//! a policy only answers what it is asked.
//!
//! MCP servers are given at `session/new` (or `session/load`): the
//! [`SessionConfig`]'s own, and those its [`McpProvider`] offers once
//! `initialize` says which transports the agent takes. An HTTP or SSE server
//! the agent does not take is dropped by name. The values the servers carry
//! that are secret (a token) are masked, as are the config's `sensitive`
//! values, in everything the session reports: its events, its errors (the
//! agent's stderr included) and its logs.
//!
//! An agent may offer a choice of model and of reasoning effort: as session
//! config options (`configOptions` on the `session/new` or `session/load`
//! answer, set with `session/set_config_option`), or, an older agent, as
//! `models` (set with `session/set_model`, no effort). [`AgentInfo`] carries
//! what is offered and what is current, kept up to date by every answer and
//! every `config_option_update` the agent sends;
//! [`AcpSession::select_model`] and [`AcpSession::select_effort`] choose.
//!
//! One reader task owns the agent's stdout. It answers responses to their
//! requests, queues `session/update` notifications for the turn, and serves
//! permission requests on their own tasks so a slow policy (a terminal
//! prompt) does not stall the stream. When stdout ends, every outstanding
//! request fails with how the process exited and the tail of its stderr.
//! Dropping the session stops the agent process.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader};
use tokio::runtime::Handle;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time;

use crate::command::AcpCommand;
use crate::error::AcpError;
use crate::mask::{Masker, StreamMask};
use crate::transport::{ProcessControl, Transport};

/// The protocol version this client speaks.
pub const PROTOCOL_VERSION: u64 = 1;

/// The JSON-RPC error code ACP reserves for `auth_required`.
const AUTH_REQUIRED: i64 = -32000;

/// How long the reader waits for an exited agent's status.
const EXIT_STATUS_WAIT: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// Vocabulary
// ---------------------------------------------------------------------------

/// What a tool call does, as ACP classifies it.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    strum::Display,
    strum::EnumString,
    strum::IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    SwitchMode,
    Other,
}

impl ToolKind {
    /// The kind an agent named, `other` when it named none or one this
    /// client does not know.
    #[must_use]
    pub fn from_wire(kind: Option<&str>) -> Self {
        kind.and_then(|kind| kind.parse().ok())
            .unwrap_or(Self::Other)
    }
}

/// One option an agent offers on a permission request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PermissionOption {
    pub id:   String,
    pub name: String,
    /// `allow_once`, `allow_always`, `reject_once` or `reject_always`.
    pub kind: String,
}

/// A `session/request_permission` as a policy sees it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PermissionRequest {
    pub tool_call_id: Option<String>,
    pub title:        Option<String>,
    pub kind:         ToolKind,
    pub raw_input:    Option<Value>,
    pub options:      Vec<PermissionOption>,
    /// The tool call's `_meta`, where an agent may name the tool it is
    /// about to call (Claude Code's adapter puts `toolName` there).
    pub meta:         Option<Value>,
}

impl PermissionRequest {
    fn from_params(params: &Value) -> Self {
        let call = params.get("toolCall").cloned().unwrap_or(Value::Null);
        let options = params
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|option| {
                Some(PermissionOption {
                    id:   option.get("optionId").and_then(Value::as_str)?.to_string(),
                    name: option
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    kind: option
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                })
            })
            .collect();
        Self {
            tool_call_id: string_at(&call, "toolCallId"),
            title: string_at(&call, "title"),
            kind: ToolKind::from_wire(call.get("kind").and_then(Value::as_str)),
            raw_input: call.get("rawInput").cloned(),
            options,
            meta: call.get("_meta").cloned(),
        }
    }

    /// The MCP tool the request is for, as the qualified name
    /// `mcp__<server>__<tool>` the agent gave it: the call's title when it is
    /// exactly one (a name, no spaces), else the `toolName` an agent puts in
    /// its `_meta` (Claude Code's adapter: `_meta.claudeCode.toolName`; or
    /// `_meta.toolName`). A title that only starts with the prefix (a
    /// description such as `mcp__fabro__fabro_run_get (run_id=…)`) does not
    /// hide the `_meta` name. `None` when the request names no MCP tool in
    /// either place.
    #[must_use]
    pub fn mcp_tool_name(&self) -> Option<&str> {
        let qualified =
            |name: &&str| name.starts_with(MCP_TOOL_PREFIX) && !name.contains(char::is_whitespace);
        let meta = self.meta.as_ref().and_then(|meta| {
            META_TOOL_NAME_POINTERS
                .iter()
                .filter_map(|pointer| meta.pointer(pointer).and_then(Value::as_str))
                .find(qualified)
        });
        self.title.as_deref().filter(qualified).or(meta)
    }

    /// The option `decision` selects, `None` when the agent offered none
    /// that fits (answered as `cancelled`, which the agent treats as a
    /// rejection).
    fn option_for(&self, decision: PermissionDecision) -> Option<&PermissionOption> {
        let pick = |kind: &str| self.options.iter().find(|option| option.kind == kind);
        match decision {
            PermissionDecision::AllowOnce => pick("allow_once").or_else(|| pick("allow_always")),
            PermissionDecision::AllowAlways => pick("allow_always").or_else(|| pick("allow_once")),
            PermissionDecision::Reject => pick("reject_once").or_else(|| pick("reject_always")),
        }
    }
}

/// A policy's answer to a permission request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum PermissionDecision {
    AllowOnce,
    AllowAlways,
    Reject,
}

impl PermissionDecision {
    #[must_use]
    pub fn allows(self) -> bool {
        !matches!(self, Self::Reject)
    }
}

/// Answers the agent's permission requests. Asked once per request; may
/// take as long as it likes (a terminal prompt), unless the turn is
/// cancelled, which answers the request `cancelled`.
#[async_trait]
pub trait PermissionPolicy: Send + Sync {
    async fn decide(&self, request: &PermissionRequest) -> PermissionDecision;
}

/// Rejects every request: a tool-free session.
#[derive(Clone, Copy, Debug, Default)]
pub struct RejectAll;

#[async_trait]
impl PermissionPolicy for RejectAll {
    async fn decide(&self, _request: &PermissionRequest) -> PermissionDecision {
        PermissionDecision::Reject
    }
}

/// Allows, once, the tool kinds it names and rejects the rest.
#[derive(Clone, Debug)]
pub struct AllowKinds {
    allowed:   Vec<ToolKind>,
    /// MCP tools allowed by name, as `mcp__<server>__<tool>`.
    mcp_tools: Vec<String>,
}

/// The prefix of an MCP tool's qualified name.
const MCP_TOOL_PREFIX: &str = "mcp__";

/// Where in a tool call's `_meta` an agent names the tool it calls: Claude
/// Code's adapter under `claudeCode`, or at the top.
const META_TOOL_NAME_POINTERS: [&str; 2] = ["/claudeCode/toolName", "/toolName"];

/// The kinds an allowed MCP tool may carry: an MCP tool call is `other` (or
/// unclassified) unless the agent says it reads, searches or thinks. A
/// request that names an allowed tool under any other kind (an edit, an
/// execution, a mode switch, a fetch from the network) is about something
/// else, and is decided by its kind.
const MCP_TOOL_KINDS: [ToolKind; 4] = [
    ToolKind::Other,
    ToolKind::Read,
    ToolKind::Search,
    ToolKind::Think,
];

impl AllowKinds {
    #[must_use]
    pub fn new(allowed: impl IntoIterator<Item = ToolKind>) -> Self {
        Self {
            allowed:   allowed.into_iter().collect(),
            mcp_tools: Vec::new(),
        }
    }

    /// Also allow `tools` of the MCP server named `server`, recognised by
    /// the qualified name `mcp__<server>__<tool>` the request carries
    /// ([`PermissionRequest::mcp_tool_name`]) and a kind an MCP call has
    /// (`other`, or one that reads). Best effort: an agent that names its
    /// MCP calls some other way is not recognised, and its request is decided
    /// by kind alone.
    #[must_use]
    pub fn with_mcp_tools<'a>(
        mut self,
        server: &str,
        tools: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        self.mcp_tools.extend(
            tools
                .into_iter()
                .map(|tool| format!("{MCP_TOOL_PREFIX}{server}__{tool}")),
        );
        self
    }

    #[must_use]
    pub fn allows(&self, kind: ToolKind) -> bool {
        self.allowed.contains(&kind)
    }

    /// Whether `request` is allowed: by its kind, or as one of the allowed
    /// MCP tools.
    #[must_use]
    pub fn allows_request(&self, request: &PermissionRequest) -> bool {
        self.allows(request.kind)
            || (MCP_TOOL_KINDS.contains(&request.kind)
                && request
                    .mcp_tool_name()
                    .is_some_and(|name| self.mcp_tools.iter().any(|tool| tool == name)))
    }
}

#[async_trait]
impl PermissionPolicy for AllowKinds {
    async fn decide(&self, request: &PermissionRequest) -> PermissionDecision {
        if self.allows_request(request) {
            PermissionDecision::AllowOnce
        } else {
            PermissionDecision::Reject
        }
    }
}

/// Why a turn ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    /// A reason this client does not know, as the agent named it.
    Other(String),
}

impl StopReason {
    fn from_wire(reason: Option<&str>) -> Self {
        match reason.unwrap_or("end_turn") {
            "end_turn" => Self::EndTurn,
            "max_tokens" => Self::MaxTokens,
            "max_turn_requests" => Self::MaxTurnRequests,
            "refusal" => Self::Refusal,
            "cancelled" => Self::Cancelled,
            other => Self::Other(other.to_string()),
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::EndTurn => "end_turn",
            Self::MaxTokens => "max_tokens",
            Self::MaxTurnRequests => "max_turn_requests",
            Self::Refusal => "refusal",
            Self::Cancelled => "cancelled",
            Self::Other(other) => other,
        }
    }
}

impl fmt::Display for StopReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for StopReason {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The tokens a turn used, from the session usage extension (the `usage` a
/// `session/prompt` response carries). An agent that does not report usage
/// reports none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AcpUsage {
    pub input_tokens:        u64,
    pub output_tokens:       u64,
    pub thought_tokens:      u64,
    pub cached_read_tokens:  u64,
    pub cached_write_tokens: u64,
    pub total_tokens:        u64,
}

impl AcpUsage {
    fn from_wire(result: &Value) -> Option<Self> {
        let usage = result.get("usage").filter(|usage| usage.is_object())?;
        let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
        let mut parsed = Self {
            input_tokens:        count("inputTokens"),
            output_tokens:       count("outputTokens"),
            thought_tokens:      count("thoughtTokens"),
            cached_read_tokens:  count("cachedReadTokens"),
            cached_write_tokens: count("cachedWriteTokens"),
            total_tokens:        count("totalTokens"),
        };
        if parsed.total_tokens == 0 {
            parsed.total_tokens =
                parsed.input_tokens + parsed.output_tokens + parsed.thought_tokens;
        }
        Some(parsed)
    }
}

/// How a tool call finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum ToolCallStatus {
    Completed,
    Failed,
}

/// What a turn reports while it runs.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcpEvent {
    /// A piece of the agent's answer as it streams.
    TextDelta { text: String },
    /// A piece of the agent's reasoning, when it shares it.
    ThoughtDelta { text: String },
    /// The agent's text since the turn began or since its last tool call,
    /// once a tool call or the end of the turn closes it. The turn's last
    /// message carries the turn's usage when the agent reports it.
    AssistantMessage {
        text:  String,
        #[serde(skip_serializing_if = "Option::is_none")]
        usage: Option<AcpUsage>,
    },
    /// The agent started a tool call (it runs its own tools).
    ToolCallStarted {
        id:        String,
        title:     String,
        kind:      ToolKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        raw_input: Option<Value>,
    },
    /// A tool call finished.
    ToolCallFinished {
        id:     String,
        title:  String,
        kind:   ToolKind,
        status: ToolCallStatus,
        output: String,
    },
    /// The agent's plan, as it sent it.
    Plan { entries: Value },
    /// The client answered a permission request.
    PermissionDecided {
        #[serde(skip_serializing_if = "Option::is_none")]
        tool_call_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        title:        Option<String>,
        kind:         ToolKind,
        decision:     PermissionDecision,
        /// Whether the turn's cancellation answered it, not the policy.
        cancelled:    bool,
    },
    /// The turn ended. Always the turn's last event.
    TurnEnded {
        stop_reason: StopReason,
        #[serde(skip_serializing_if = "Option::is_none")]
        usage:       Option<AcpUsage>,
    },
}

/// An MCP server the agent should connect to, in ACP's `mcpServers` shape.
/// Its `Debug` names it and its transport only: `env` and `headers` may
/// carry tokens.
#[derive(Clone, PartialEq, Eq)]
pub enum McpServer {
    Stdio {
        name:    String,
        command: String,
        args:    Vec<String>,
        env:     Vec<(String, String)>,
    },
    Http {
        name:    String,
        url:     String,
        headers: Vec<(String, String)>,
    },
    Sse {
        name:    String,
        url:     String,
        headers: Vec<(String, String)>,
    },
}

impl McpServer {
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Stdio { name, .. } | Self::Http { name, .. } | Self::Sse { name, .. } => name,
        }
    }

    /// The transport's name: `stdio`, `http` or `sse`.
    #[must_use]
    pub fn transport(&self) -> &'static str {
        match self {
            Self::Stdio { .. } => "stdio",
            Self::Http { .. } => "http",
            Self::Sse { .. } => "sse",
        }
    }

    fn to_wire(&self) -> Value {
        let pairs = |pairs: &[(String, String)]| {
            pairs
                .iter()
                .map(|(name, value)| json!({ "name": name, "value": value }))
                .collect::<Vec<_>>()
        };
        match self {
            Self::Stdio {
                name,
                command,
                args,
                env,
            } => json!({ "name": name, "command": command, "args": args, "env": pairs(env) }),
            Self::Http { name, url, headers } => {
                json!({ "type": "http", "name": name, "url": url, "headers": pairs(headers) })
            }
            Self::Sse { name, url, headers } => {
                json!({ "type": "sse", "name": name, "url": url, "headers": pairs(headers) })
            }
        }
    }
}

impl fmt::Debug for McpServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpServer")
            .field("name", &self.name())
            .field("transport", &self.transport())
            .finish_non_exhaustive()
    }
}

/// A session mode an agent offers (`session/set_mode`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SessionMode {
    pub id:   String,
    pub name: String,
}

/// One value an agent offers for a session option (a model, a reasoning
/// effort).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct OptionValue {
    /// The value to select.
    pub value:       String,
    /// The agent's label for it.
    pub name:        String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The agent's label for the group the value is in, when it groups them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group:       Option<String>,
}

/// How a session option is set on the agent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Selector {
    /// The agent offers no such option.
    #[default]
    None,
    /// `session/set_config_option` with this config id.
    ConfigOption(String),
    /// `session/set_model`: an agent that predates config options.
    LegacyModel,
}

/// Which of a session's options a selection is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::Display)]
#[strum(serialize_all = "snake_case")]
enum OptionKind {
    Model,
    #[strum(serialize = "reasoning effort")]
    Effort,
}

/// The config option categories and ids that carry the model and the
/// reasoning effort. The category decides; the ids are the fallback for an
/// agent that sets none (Claude's agent: `model` in category `model`,
/// `effort` in category `thought_level`).
const MODEL_CATEGORY: &str = "model";
const MODEL_IDS: [&str; 1] = ["model"];
const EFFORT_CATEGORY: &str = "thought_level";
const EFFORT_IDS: [&str; 3] = ["effort", "thought_level", "reasoning_effort"];

/// What became of selecting a model or a reasoning effort.
#[derive(Debug)]
pub enum OptionOutcome {
    /// The agent took the value; `value` is the agent's own spelling of it.
    Applied { value: String },
    /// The value was the session's already; nothing was sent.
    AlreadyCurrent { value: String },
    /// The agent does not offer the value. `offered` is what it does offer:
    /// empty when it offers no choice of the option at all.
    Unavailable {
        requested: String,
        offered:   Vec<OptionValue>,
    },
    /// The agent offers the value and refused to set it, or went away.
    AgentError {
        requested: String,
        error:     AcpError,
    },
}

impl OptionOutcome {
    /// Whether the session now runs on the requested value.
    #[must_use]
    pub fn is_in_effect(&self) -> bool {
        matches!(self, Self::Applied { .. } | Self::AlreadyCurrent { .. })
    }

    /// Why the requested value is not in effect, for a person: `None` when
    /// it is. `what` names the option (`model`, `reasoning effort`).
    #[must_use]
    pub fn note(&self, what: &str) -> Option<String> {
        match self {
            Self::Applied { .. } | Self::AlreadyCurrent { .. } => None,
            Self::Unavailable { requested, offered } if offered.is_empty() => Some(format!(
                "The agent offers no choice of {what}, so `{requested}` was not selected; it \
                 runs on its own."
            )),
            Self::Unavailable { requested, offered } => Some(format!(
                "The agent does not offer the {what} `{requested}` (it offers: {}); it runs on \
                 its own.",
                offered
                    .iter()
                    .map(|value| value.value.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            Self::AgentError { requested, error } => Some(format!(
                "The agent did not take the {what} `{requested}` ({error}); it runs on its own."
            )),
        }
    }
}

/// What the agent said it can do at `initialize`, and the modes, models and
/// reasoning efforts its session offers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentInfo {
    /// The protocol version the agent answered `initialize` with.
    pub protocol_version:        Option<u64>,
    pub load_session:            bool,
    pub mcp_http:                bool,
    pub mcp_sse:                 bool,
    pub prompt_image:            bool,
    pub prompt_audio:            bool,
    pub prompt_embedded_context: bool,
    pub auth_methods:            Vec<Value>,
    pub modes:                   Vec<SessionMode>,
    pub current_mode:            Option<String>,
    /// The models the session offers; empty when the agent offers no choice.
    pub models:                  Vec<OptionValue>,
    /// The model the session is on, when the agent says.
    pub current_model:           Option<String>,
    /// The reasoning efforts the session offers on its current model;
    /// another model may offer others. Empty when the agent offers none.
    pub efforts:                 Vec<OptionValue>,
    /// The reasoning effort the session is on, when the agent says.
    pub current_effort:          Option<String>,
    model_selector:              Selector,
    effort_selector:             Selector,
}

impl AgentInfo {
    fn from_initialize(result: &Value) -> Self {
        let caps = result.get("agentCapabilities").unwrap_or(&Value::Null);
        let flag = |pointer: &str| caps.pointer(pointer).and_then(Value::as_bool) == Some(true);
        Self {
            protocol_version: result.get("protocolVersion").and_then(Value::as_u64),
            load_session: flag("/loadSession"),
            mcp_http: flag("/mcpCapabilities/http"),
            mcp_sse: flag("/mcpCapabilities/sse"),
            prompt_image: flag("/promptCapabilities/image"),
            prompt_audio: flag("/promptCapabilities/audio"),
            prompt_embedded_context: flag("/promptCapabilities/embeddedContext"),
            auth_methods: result
                .get("authMethods")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            ..Self::default()
        }
    }

    /// Read what a `session/new` or `session/load` answer says the session
    /// offers: its modes, and its models and efforts (config options, or
    /// the older `models`).
    fn read_session(&mut self, session: &Value) {
        self.read_modes(session);
        if let Some(models) = session.get("models") {
            self.read_legacy_models(models);
        }
        if let Some(options) = session.get("configOptions") {
            self.read_config_options(options);
        }
    }

    fn read_modes(&mut self, session: &Value) {
        let Some(modes) = session.get("modes") else {
            return;
        };
        self.current_mode = string_at(modes, "currentModeId");
        self.modes = modes
            .get("availableModes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|mode| {
                Some(SessionMode {
                    id:   string_at(mode, "id")?,
                    name: string_at(mode, "name").unwrap_or_default(),
                })
            })
            .collect();
    }

    /// The models of an agent that predates config options:
    /// `{ availableModels: [{ modelId, name, description? }], currentModelId
    /// }`.
    fn read_legacy_models(&mut self, models: &Value) {
        let offered: Vec<OptionValue> = models
            .get("availableModels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|model| {
                let value = string_at(model, "modelId")?;
                Some(OptionValue {
                    name: string_at(model, "name").unwrap_or_else(|| value.clone()),
                    value,
                    description: string_at(model, "description"),
                    group: None,
                })
            })
            .collect();
        if offered.is_empty() {
            return;
        }
        self.models = offered;
        self.current_model = string_at(models, "currentModelId");
        self.model_selector = Selector::LegacyModel;
    }

    /// Replace the session's config options with `options` (the full list,
    /// as every answer and update carries it): the model option and the
    /// effort option among them, with their values and current value. An
    /// option the list no longer carries is no longer offered. A model the
    /// agent offers the older way stays when the list has no model option.
    fn read_config_options(&mut self, options: &Value) {
        let Some(options) = options.as_array() else {
            return;
        };
        let find = |category: &str, ids: &[&str]| {
            let select = |option: &&Value| {
                option
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("select")
                    == "select"
            };
            options
                .iter()
                .filter(select)
                .find(|option| option.get("category").and_then(Value::as_str) == Some(category))
                .or_else(|| {
                    options.iter().filter(select).find(|option| {
                        option
                            .get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| ids.contains(&id))
                    })
                })
                .and_then(|option| Some((string_at(option, "id")?, option)))
        };
        match find(MODEL_CATEGORY, &MODEL_IDS) {
            Some((id, option)) => {
                self.models = option_values(option);
                self.current_model = string_at(option, "currentValue");
                self.model_selector = Selector::ConfigOption(id);
            }
            None if matches!(self.model_selector, Selector::ConfigOption(_)) => {
                self.models.clear();
                self.current_model = None;
                self.model_selector = Selector::None;
            }
            None => {}
        }
        if let Some((id, option)) = find(EFFORT_CATEGORY, &EFFORT_IDS) {
            self.efforts = option_values(option);
            self.current_effort = string_at(option, "currentValue");
            self.effort_selector = Selector::ConfigOption(id);
        } else {
            self.efforts.clear();
            self.current_effort = None;
            self.effort_selector = Selector::None;
        }
    }

    /// Whether the session offers the mode `id`.
    #[must_use]
    pub fn has_mode(&self, id: &str) -> bool {
        self.modes.iter().any(|mode| mode.id == id)
    }

    /// The offered model `requested` names, if any: by its value exactly,
    /// else by its value whatever the case, else by its name whatever the
    /// case.
    #[must_use]
    pub fn find_model(&self, requested: &str) -> Option<&OptionValue> {
        find_value(&self.models, requested)
    }

    /// The offered reasoning effort `requested` names, matched as
    /// [`Self::find_model`] matches.
    #[must_use]
    pub fn find_effort(&self, requested: &str) -> Option<&OptionValue> {
        find_value(&self.efforts, requested)
    }

    fn option(&self, kind: OptionKind) -> (&Selector, &[OptionValue], Option<&str>) {
        match kind {
            OptionKind::Model => (
                &self.model_selector,
                &self.models,
                self.current_model.as_deref(),
            ),
            OptionKind::Effort => (
                &self.effort_selector,
                &self.efforts,
                self.current_effort.as_deref(),
            ),
        }
    }

    fn set_current(&mut self, kind: OptionKind, value: &str) {
        let current = match kind {
            OptionKind::Model => &mut self.current_model,
            OptionKind::Effort => &mut self.current_effort,
        };
        *current = Some(value.to_string());
    }
}

/// A select option's values, flat or grouped (`{ group, name, options }`),
/// each grouped value carrying its group's label.
fn option_values(option: &Value) -> Vec<OptionValue> {
    let value_of = |item: &Value, group: Option<&str>| {
        let value = string_at(item, "value")?;
        Some(OptionValue {
            name: string_at(item, "name").unwrap_or_else(|| value.clone()),
            value,
            description: string_at(item, "description"),
            group: group.map(str::to_string),
        })
    };
    let mut values = Vec::new();
    for item in option
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match item.get("options").and_then(Value::as_array) {
            Some(grouped) => {
                let label = string_at(item, "name").or_else(|| string_at(item, "group"));
                values.extend(
                    grouped
                        .iter()
                        .filter_map(|value| value_of(value, label.as_deref())),
                );
            }
            None => values.extend(value_of(item, None)),
        }
    }
    values
}

/// The offered value `requested` names: by its value exactly, else by its
/// value whatever the case, else by its name whatever the case.
fn find_value<'a>(offered: &'a [OptionValue], requested: &str) -> Option<&'a OptionValue> {
    let requested = requested.trim();
    offered
        .iter()
        .find(|value| value.value == requested)
        .or_else(|| {
            offered
                .iter()
                .find(|value| value.value.eq_ignore_ascii_case(requested))
        })
        .or_else(|| {
            offered
                .iter()
                .find(|value| value.name.eq_ignore_ascii_case(requested))
        })
}

/// How a started session came to be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionOrigin {
    /// `session/new`: the agent remembers nothing.
    New,
    /// `session/load` of the stored id: the agent has the conversation.
    Loaded,
    /// A stored id was given but could not be loaded (the agent cannot load
    /// sessions, or refused this one), so the session is new.
    NotLoaded { reason: String },
}

/// The MCP servers a caller offers once it knows what the agent takes, and
/// the values in them the session must mask.
#[derive(Clone, Debug, Default)]
pub struct McpOffer {
    pub servers:   Vec<McpServer>,
    /// The secret values the servers carry (a token in a header or env):
    /// masked in everything the session reports.
    pub sensitive: Vec<String>,
}

/// Offers MCP servers after `initialize`, when the agent's [`AgentInfo`]
/// says which transports it takes: so a caller can pick a transport (and
/// skip work, such as a probe for a program, that the agent's choice makes
/// moot) before `session/new`.
#[async_trait]
pub trait McpProvider: Send + Sync {
    async fn offer(&self, info: &AgentInfo) -> McpOffer;
}

/// What [`AcpSession::start`] needs besides the agent.
pub struct SessionConfig {
    pub mcp_servers:       Vec<McpServer>,
    /// More servers, chosen once the agent has said what it takes; offered
    /// after [`Self::mcp_servers`].
    pub mcp_provider:      Option<Arc<dyn McpProvider>>,
    /// Values the session masks in everything it reports (its events, its
    /// errors and the agent's stderr in them, its logs), beside the ones the
    /// provider's offer names.
    pub sensitive:         Vec<String>,
    pub permissions:       Arc<dyn PermissionPolicy>,
    /// A session id from an earlier process to `session/load`.
    pub resume:            Option<String>,
    /// The limit on starting the agent and opening its session.
    pub handshake_timeout: Duration,
}

impl SessionConfig {
    #[must_use]
    pub fn new(permissions: Arc<dyn PermissionPolicy>) -> Self {
        Self {
            mcp_servers: Vec::new(),
            mcp_provider: None,
            sensitive: Vec::new(),
            permissions,
            resume: None,
            handshake_timeout: Duration::from_mins(1),
        }
    }
}

impl fmt::Debug for SessionConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionConfig")
            .field("mcp_servers", &self.mcp_servers.len())
            .field("mcp_provider", &self.mcp_provider.is_some())
            .field("sensitive", &self.sensitive.len())
            .field("resume", &self.resume)
            .field("handshake_timeout", &self.handshake_timeout)
            .finish_non_exhaustive()
    }
}

// ---------------------------------------------------------------------------
// Connection
// ---------------------------------------------------------------------------

type RpcReply = Result<Value, RpcError>;

struct RpcError {
    code:    Option<i64>,
    message: String,
}

impl RpcError {
    fn from_wire(error: &Value, masker: &Masker) -> Self {
        Self {
            code:    error.get("code").and_then(Value::as_i64),
            message: masker.mask(
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("no message"),
            ),
        }
    }

    fn into_refusal(self, method: &str) -> AcpError {
        AcpError::Refused {
            method:  method.to_string(),
            message: self.message,
            code:    self.code,
        }
    }
}

#[derive(Default)]
struct ConnState {
    pending: HashMap<u64, oneshot::Sender<RpcReply>>,
    /// Set once the agent's stdout ended: how the process ended.
    closed:  Option<String>,
}

/// The writing half of the agent's stdio, the requests awaiting answers,
/// and the turn's cancellation generation.
struct Connection {
    writer: AsyncMutex<Pin<Box<dyn AsyncWrite + Send>>>,
    state:  Mutex<ConnState>,
    /// The session's sensitive values; grows once the MCP provider has
    /// offered its servers.
    masker: Mutex<Masker>,
    next:   AtomicU64,
    /// Bumped by every cancel, so permission requests in flight are
    /// answered `cancelled`.
    cancel: watch::Sender<u64>,
}

impl Connection {
    fn state(&self) -> std::sync::MutexGuard<'_, ConnState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn masker(&self) -> Masker {
        self.masker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn add_sensitive(&self, values: Vec<String>) {
        let mut masker = self.masker.lock().unwrap_or_else(PoisonError::into_inner);
        *masker = masker.with(values);
    }

    async fn write(&self, message: &Value) -> Result<(), AcpError> {
        let mut bytes = serde_json::to_vec(message)?;
        bytes.push(b'\n');
        let mut writer = self.writer.lock().await;
        writer.write_all(&bytes).await?;
        writer.flush().await?;
        Ok(())
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), AcpError> {
        self.write(&json!({ "jsonrpc": "2.0", "method": method, "params": params }))
            .await
    }

    /// Send a request; the receiver resolves with its answer.
    async fn send_request(
        &self,
        method: &str,
        params: Value,
    ) -> Result<oneshot::Receiver<RpcReply>, AcpError> {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let (sender, receiver) = oneshot::channel();
        {
            let mut state = self.state();
            if let Some(detail) = &state.closed {
                return Err(AcpError::Exited {
                    during: method.to_string(),
                    detail: detail.clone(),
                });
            }
            state.pending.insert(id, sender);
        }
        let sent = self
            .write(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await;
        if let Err(error) = sent {
            self.state().pending.remove(&id);
            return Err(self.exited_or(method, error));
        }
        Ok(receiver)
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, AcpError> {
        let receiver = self.send_request(method, params).await?;
        self.reply(method, receiver).await
    }

    async fn reply(
        &self,
        method: &str,
        receiver: oneshot::Receiver<RpcReply>,
    ) -> Result<Value, AcpError> {
        match receiver.await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(error.into_refusal(method)),
            Err(_) => Err(self.exited(method)),
        }
    }

    fn exited(&self, during: &str) -> AcpError {
        AcpError::Exited {
            during: during.to_string(),
            detail: self.state().closed.clone().unwrap_or_default(),
        }
    }

    /// A write failure is the process going away when stdout has closed
    /// too; otherwise it is the I/O error itself.
    fn exited_or(&self, during: &str, error: AcpError) -> AcpError {
        if self.state().closed.is_some() {
            self.exited(during)
        } else {
            error
        }
    }

    fn is_closed(&self) -> bool {
        self.state().closed.is_some()
    }
}

/// What the reader hands the session.
enum Inbound {
    Update(Value),
    Event(AcpEvent),
    Closed,
}

/// The reader task: one line per message from the agent's stdout.
async fn read_loop(
    stdout: Pin<Box<dyn AsyncRead + Send>>,
    connection: Arc<Connection>,
    inbound: mpsc::UnboundedSender<Inbound>,
    policy: Arc<dyn PermissionPolicy>,
    control: Arc<dyn ProcessControl>,
) {
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            let line = connection.masker().mask(line);
            tracing::debug!(line = %line, "ACP agent wrote a line that is not JSON-RPC");
            continue;
        };
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        match (method, id) {
            (None, Some(id)) => {
                let Some(id) = id.as_u64() else {
                    continue;
                };
                let reply = match message.get("error") {
                    Some(error) => Err(RpcError::from_wire(error, &connection.masker())),
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                };
                let sender = connection.state().pending.remove(&id);
                if let Some(sender) = sender {
                    let _ = sender.send(reply);
                }
            }
            (Some("session/update"), None) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let _ = inbound.send(Inbound::Update(params));
            }
            (Some("session/request_permission"), Some(id)) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                tokio::spawn(answer_permission(
                    Arc::clone(&connection),
                    inbound.clone(),
                    Arc::clone(&policy),
                    id,
                    params,
                ));
            }
            (Some(other), Some(id)) => {
                let _ = connection
                    .write(&json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32601, "message": format!("method not found: {other}") },
                    }))
                    .await;
            }
            (Some(_) | None, None) => {}
        }
    }
    // Stdout ended: the agent is gone or going.
    let exit = time::timeout(EXIT_STATUS_WAIT, control.wait()).await;
    let mut detail = match exit {
        Ok(exit) => format!(": {exit}"),
        Err(_) => ": its output closed before the process exited".to_string(),
    };
    let stderr = connection.masker().mask(control.stderr_tail().trim());
    if !stderr.is_empty() {
        detail.push_str("; stderr: ");
        detail.push_str(&stderr);
    }
    let pending = {
        let mut state = connection.state();
        state.closed = Some(detail);
        std::mem::take(&mut state.pending)
    };
    // Dropping the senders fails every request still waiting.
    drop(pending);
    let _ = inbound.send(Inbound::Closed);
}

/// Put one permission request to the policy and answer the agent. A cancel
/// of the turn while the policy decides answers `cancelled`.
async fn answer_permission(
    connection: Arc<Connection>,
    inbound: mpsc::UnboundedSender<Inbound>,
    policy: Arc<dyn PermissionPolicy>,
    id: Value,
    params: Value,
) {
    let request = PermissionRequest::from_params(&params);
    let mut cancel = connection.cancel.subscribe();
    let generation = *cancel.borrow_and_update();
    let decision = tokio::select! {
        decision = policy.decide(&request) => Some(decision),
        _ = cancel.wait_for(|current| *current != generation) => None,
    };
    let (outcome, decision, cancelled) = match decision {
        None => (
            json!({ "outcome": "cancelled" }),
            PermissionDecision::Reject,
            true,
        ),
        Some(decision) => match request.option_for(decision) {
            Some(option) => (
                json!({ "outcome": "selected", "optionId": option.id }),
                decision,
                false,
            ),
            // No option fits: `cancelled`, which the agent reads as no.
            None => (
                json!({ "outcome": "cancelled" }),
                PermissionDecision::Reject,
                false,
            ),
        },
    };
    // Queued before the agent hears the answer, so it precedes whatever the
    // agent does next.
    let masker = connection.masker();
    let _ = inbound.send(Inbound::Event(AcpEvent::PermissionDecided {
        tool_call_id: request.tool_call_id.clone(),
        title: request.title.as_deref().map(|title| masker.mask(title)),
        kind: request.kind,
        decision,
        cancelled,
    }));
    let _ = connection
        .write(&json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } }))
        .await;
}

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

/// One live session with an ACP agent process.
pub struct AcpSession {
    connection:          Arc<Connection>,
    inbound:             mpsc::UnboundedReceiver<Inbound>,
    /// Whether the reader said the agent is gone.
    gone:                bool,
    control:             Arc<dyn ProcessControl>,
    reader:              JoinHandle<()>,
    session_id:          String,
    info:                AgentInfo,
    origin:              SessionOrigin,
    stopped:             bool,
    /// The MCP servers the agent was not given: HTTP or SSE servers it does
    /// not say it takes.
    dropped_mcp_servers: Vec<String>,
    offered_mcp_servers: Vec<(String, &'static str)>,
}

impl fmt::Debug for AcpSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcpSession")
            .field("session_id", &self.session_id)
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

impl AcpSession {
    /// Start `command` through `transport` and open a session in the
    /// transport's directory.
    pub async fn start(
        transport: &dyn Transport,
        command: &AcpCommand,
        config: SessionConfig,
    ) -> Result<Self, AcpError> {
        let process = transport.spawn(command).await?;
        let (cancel, _) = watch::channel(0);
        let connection = Arc::new(Connection {
            writer: AsyncMutex::new(process.stdin),
            state: Mutex::new(ConnState::default()),
            masker: Mutex::new(Masker::new(config.sensitive.iter().cloned())),
            next: AtomicU64::new(0),
            cancel,
        });
        let (inbound_tx, inbound) = mpsc::unbounded_channel();
        let reader = tokio::spawn(read_loop(
            process.stdout,
            Arc::clone(&connection),
            inbound_tx,
            Arc::clone(&config.permissions),
            Arc::clone(&process.control),
        ));
        let mut session = Self {
            connection,
            inbound,
            gone: false,
            control: process.control,
            reader,
            session_id: String::new(),
            info: AgentInfo::default(),
            origin: SessionOrigin::New,
            stopped: false,
            dropped_mcp_servers: Vec::new(),
            offered_mcp_servers: Vec::new(),
        };
        let cwd = transport.cwd();
        let timeout = config.handshake_timeout;
        match time::timeout(timeout, session.open(&cwd, &config)).await {
            Ok(Ok(())) => Ok(session),
            // An agent that ends before it says anything did not start: a
            // sandbox runs the program under a shell, so a missing program
            // is an exit (127) rather than a spawn failure.
            Ok(Err(error @ AcpError::Exited { .. })) if error_during(&error, "initialize") => {
                session.shutdown().await;
                Err(AcpError::Spawn {
                    program: command.program.clone(),
                    source:  Box::new(error),
                })
            }
            Ok(Err(error)) => {
                session.shutdown().await;
                Err(error)
            }
            Err(_) => {
                session.shutdown().await;
                Err(AcpError::Timeout(timeout))
            }
        }
    }

    async fn open(&mut self, cwd: &str, config: &SessionConfig) -> Result<(), AcpError> {
        let initialized = self
            .connection
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "clientCapabilities": {
                        "fs": { "readTextFile": false, "writeTextFile": false },
                        "terminal": false,
                    },
                }),
            )
            .await?;
        self.info = AgentInfo::from_initialize(&initialized);
        let provided = match &config.mcp_provider {
            Some(provider) => provider.offer(&self.info).await,
            None => McpOffer::default(),
        };
        self.connection.add_sensitive(provided.sensitive);
        // Stdio servers every agent takes; HTTP and SSE only an agent that
        // says it does.
        let mut offered = Vec::new();
        for server in config.mcp_servers.iter().chain(&provided.servers) {
            let takes = match server {
                McpServer::Stdio { .. } => true,
                McpServer::Http { .. } => self.info.mcp_http,
                McpServer::Sse { .. } => self.info.mcp_sse,
            };
            if takes {
                offered.push(server);
            } else {
                self.dropped_mcp_servers.push(server.name().to_string());
            }
        }
        self.offered_mcp_servers = offered
            .iter()
            .map(|server| (server.name().to_string(), server.transport()))
            .collect();
        let mcp_servers: Vec<Value> = offered.into_iter().map(McpServer::to_wire).collect();
        if let Some(stored) = &config.resume {
            if self.info.load_session {
                let params = json!({ "sessionId": stored, "cwd": cwd, "mcpServers": mcp_servers });
                match self.authenticated("session/load", params).await {
                    Ok(result) => {
                        self.session_id.clone_from(stored);
                        self.origin = SessionOrigin::Loaded;
                        // A load replays the conversation as updates; they
                        // are history, not this session's news. The answer
                        // is read after them: it is the newer word on what
                        // the session offers.
                        self.drain_inbound();
                        self.info.read_session(&result);
                        return Ok(());
                    }
                    Err(AcpError::Refused { message, .. }) => {
                        self.drain_inbound();
                        self.origin = SessionOrigin::NotLoaded { reason: message };
                    }
                    Err(error) => return Err(error),
                }
            } else {
                self.origin = SessionOrigin::NotLoaded {
                    reason: "the agent cannot load sessions".to_string(),
                };
            }
        }
        let result = self
            .authenticated(
                "session/new",
                json!({ "cwd": cwd, "mcpServers": mcp_servers }),
            )
            .await?;
        self.session_id = string_at(&result, "sessionId").ok_or_else(|| AcpError::Refused {
            method:  "session/new".to_string(),
            message: "the answer names no sessionId".to_string(),
            code:    None,
        })?;
        self.drain_inbound();
        self.info.read_session(&result);
        Ok(())
    }

    /// `method`, retried once after `authenticate` when the agent answers
    /// `auth_required` and advertised an API-key method.
    async fn authenticated(&mut self, method: &str, params: Value) -> Result<Value, AcpError> {
        match self.connection.request(method, params.clone()).await {
            Err(AcpError::Refused {
                code: Some(AUTH_REQUIRED),
                message,
                ..
            }) => {
                let Some(auth) = api_key_method(&self.info.auth_methods) else {
                    return Err(AcpError::Refused {
                        method:  method.to_string(),
                        message: format!(
                            "{message} (the agent requires authentication and advertises no \
                             API-key method)"
                        ),
                        code:    Some(AUTH_REQUIRED),
                    });
                };
                tracing::info!(method = %auth, "authenticating with the ACP agent");
                self.connection
                    .request("authenticate", json!({ "methodId": auth }))
                    .await?;
                self.connection.request(method, params).await
            }
            other => other,
        }
    }

    /// The agent's session id, to store and `session/load` later.
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// What the agent said it can do.
    #[must_use]
    pub fn info(&self) -> &AgentInfo {
        &self.info
    }

    /// How this session was opened.
    #[must_use]
    pub fn origin(&self) -> &SessionOrigin {
        &self.origin
    }

    /// The configured MCP servers the agent was not given, by name: HTTP or
    /// SSE servers when the agent does not advertise that transport.
    #[must_use]
    pub fn dropped_mcp_servers(&self) -> &[String] {
        &self.dropped_mcp_servers
    }

    /// The MCP servers the agent was given, by name and transport (`stdio`,
    /// `http`, `sse`).
    #[must_use]
    pub fn offered_mcp_servers(&self) -> &[(String, &'static str)] {
        &self.offered_mcp_servers
    }

    /// Whether the agent process is still there to talk to.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        !self.stopped && !self.connection.is_closed()
    }

    /// Switch the session to mode `id` (`session/set_mode`).
    pub async fn set_mode(&mut self, id: &str) -> Result<(), AcpError> {
        self.connection
            .request(
                "session/set_mode",
                json!({ "sessionId": self.session_id, "modeId": id }),
            )
            .await?;
        self.info.current_mode = Some(id.to_string());
        Ok(())
    }

    /// Put the session on the model `requested` names among those the agent
    /// offers ([`AgentInfo::find_model`]). Never fails: the outcome says
    /// whether the model is in effect, and why not. Selecting a model may
    /// change the reasoning efforts on offer, so select the model first.
    pub async fn select_model(&mut self, requested: &str) -> OptionOutcome {
        self.select(OptionKind::Model, requested).await
    }

    /// Put the session on the reasoning effort `requested` names among those
    /// the agent offers on its current model ([`AgentInfo::find_effort`]).
    /// Never fails: the outcome says whether the effort is in effect.
    pub async fn select_effort(&mut self, requested: &str) -> OptionOutcome {
        self.select(OptionKind::Effort, requested).await
    }

    /// Select the agent's default `model`, then its default
    /// `reasoning_effort` (the model first: it decides which efforts there
    /// are), and return a note for each that is not in effect. The session
    /// goes on either way, on the agent's own value.
    pub async fn apply_defaults(
        &mut self,
        model: Option<&str>,
        reasoning_effort: Option<&str>,
    ) -> Vec<String> {
        let mut notes = Vec::new();
        if let Some(model) = model {
            notes.extend(self.select_model(model).await.note("model"));
        }
        if let Some(effort) = reasoning_effort {
            notes.extend(self.select_effort(effort).await.note("reasoning effort"));
        }
        notes
    }

    async fn select(&mut self, kind: OptionKind, requested: &str) -> OptionOutcome {
        // A `config_option_update` the agent sent since the last turn is
        // the newer word on what it offers.
        self.drain_inbound();
        let (selector, offered, current) = self.info.option(kind);
        let Some(value) = find_value(offered, requested).map(|value| value.value.clone()) else {
            return OptionOutcome::Unavailable {
                requested: requested.to_string(),
                offered:   offered.to_vec(),
            };
        };
        if current == Some(value.as_str()) {
            return OptionOutcome::AlreadyCurrent { value };
        }
        let sent = match selector.clone() {
            Selector::ConfigOption(config_id) => self
                .connection
                .request(
                    "session/set_config_option",
                    json!({ "sessionId": self.session_id, "configId": config_id, "value": value }),
                )
                .await,
            Selector::LegacyModel => {
                self.connection
                    .request(
                        "session/set_model",
                        json!({ "sessionId": self.session_id, "modelId": value }),
                    )
                    .await
            }
            // Unreachable: with no selector nothing is offered, so nothing
            // matched above.
            Selector::None => Ok(Value::Null),
        };
        match sent {
            Ok(result) => {
                self.info.set_current(kind, &value);
                // The answer carries the full list as it now stands: another
                // model's efforts, say.
                if let Some(options) = result.get("configOptions") {
                    self.info.read_config_options(options);
                }
                tracing::debug!(option = %kind, value = %value, "ACP session option selected");
                OptionOutcome::Applied { value }
            }
            Err(error) => OptionOutcome::AgentError {
                requested: requested.to_string(),
                error,
            },
        }
    }

    /// A handle that cancels this session's running turn from elsewhere.
    #[must_use]
    pub fn canceller(&self) -> AcpCanceller {
        AcpCanceller {
            connection: Arc::clone(&self.connection),
            session_id: self.session_id.clone(),
        }
    }

    /// Send `text` as one turn.
    pub async fn prompt(&mut self, text: &str) -> Result<Turn<'_>, AcpError> {
        // Whatever arrived since the last turn ended (a late update) is not
        // this turn's.
        self.drain_inbound();
        let reply = self
            .connection
            .send_request(
                "session/prompt",
                json!({
                    "sessionId": self.session_id,
                    "prompt": [{ "type": "text", "text": text }],
                }),
            )
            .await?;
        let masker = self.connection.masker();
        Ok(Turn {
            session: self,
            reply: Some(reply),
            queue: VecDeque::new(),
            text: String::new(),
            tools: HashMap::new(),
            done: false,
            masker,
            deltas: StreamMask::default(),
        })
    }

    fn drain_inbound(&mut self) {
        while let Ok(message) = self.inbound.try_recv() {
            match message {
                Inbound::Closed => self.gone = true,
                // What the session offers is state, not a turn's news.
                Inbound::Update(params) => self.on_config_update(&params),
                Inbound::Event(_) => {}
            }
        }
    }

    /// Take a `config_option_update`: the full list of config options as it
    /// now stands. Any other update is left alone.
    fn on_config_update(&mut self, params: &Value) {
        let update = params.get("update").unwrap_or(&Value::Null);
        if update.get("sessionUpdate").and_then(Value::as_str) == Some("config_option_update") {
            if let Some(options) = update.get("configOptions") {
                self.info.read_config_options(options);
            }
        }
    }

    /// Stop the agent process. Idempotent.
    pub async fn shutdown(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.control.terminate().await;
        self.reader.abort();
    }
}

impl Drop for AcpSession {
    fn drop(&mut self) {
        self.reader.abort();
        if self.stopped {
            return;
        }
        let control = Arc::clone(&self.control);
        if let Ok(runtime) = Handle::try_current() {
            runtime.spawn(async move { control.terminate().await });
        }
    }
}

/// Cancels the running turn of a session (`session/cancel`). The turn ends
/// with stop reason `cancelled` once the agent winds it down; permission
/// requests still waiting are answered `cancelled`.
#[derive(Clone)]
pub struct AcpCanceller {
    connection: Arc<Connection>,
    session_id: String,
}

impl fmt::Debug for AcpCanceller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcpCanceller")
            .field("session_id", &self.session_id)
            .finish_non_exhaustive()
    }
}

impl AcpCanceller {
    pub async fn cancel(&self) -> Result<(), AcpError> {
        self.connection
            .cancel
            .send_modify(|generation| *generation += 1);
        self.connection
            .notify("session/cancel", json!({ "sessionId": self.session_id }))
            .await
    }
}

/// A tool call as the turn has seen it so far.
#[derive(Default)]
struct ToolState {
    title:     String,
    kind:      Option<ToolKind>,
    raw_input: Option<Value>,
    started:   bool,
    finished:  bool,
}

/// One running turn. Read its events with [`Turn::next`] until it returns
/// `None`; the last event is [`AcpEvent::TurnEnded`].
pub struct Turn<'a> {
    session: &'a mut AcpSession,
    reply:   Option<oneshot::Receiver<RpcReply>>,
    queue:   VecDeque<AcpEvent>,
    text:    String,
    tools:   HashMap<String, ToolState>,
    done:    bool,
    masker:  Masker,
    /// The answer's chunks as they stream, masked.
    deltas:  StreamMask,
}

impl Turn<'_> {
    /// The turn's next event; `None` once it has ended. An error means the
    /// turn could not finish: the agent refused the prompt or exited.
    pub async fn next(&mut self) -> Result<Option<AcpEvent>, AcpError> {
        loop {
            if let Some(event) = self.queue.pop_front() {
                return Ok(Some(event));
            }
            if self.done {
                return Ok(None);
            }
            let Some(reply) = self.reply.as_mut() else {
                return Ok(None);
            };
            let gone = self.session.gone;
            tokio::select! {
                biased;
                message = self.session.inbound.recv(), if !gone => match message {
                    Some(Inbound::Update(params)) => self.on_update(&params),
                    Some(Inbound::Event(event)) => self.queue.push_back(event),
                    Some(Inbound::Closed) | None => self.session.gone = true,
                },
                reply = reply => {
                    self.reply = None;
                    // Everything the agent sent before its answer is queued.
                    while let Ok(message) = self.session.inbound.try_recv() {
                        match message {
                            Inbound::Update(params) => self.on_update(&params),
                            Inbound::Event(event) => self.queue.push_back(event),
                            Inbound::Closed => self.session.gone = true,
                        }
                    }
                    let result = match reply {
                        Ok(Ok(value)) => value,
                        Ok(Err(error)) => {
                            self.done = true;
                            return Err(error.into_refusal("session/prompt"));
                        }
                        Err(_) => {
                            self.done = true;
                            return Err(self.session.connection.exited("session/prompt"));
                        }
                    };
                    self.finish(&result);
                }
            }
        }
    }

    /// Ask the agent to stop this turn (`session/cancel`). Keep reading:
    /// the turn ends with [`StopReason::Cancelled`].
    pub async fn cancel(&self) -> Result<(), AcpError> {
        self.session.canceller().cancel().await
    }

    fn finish(&mut self, result: &Value) {
        let usage = AcpUsage::from_wire(result);
        self.flush_message(usage);
        self.queue.push_back(AcpEvent::TurnEnded {
            stop_reason: StopReason::from_wire(result.get("stopReason").and_then(Value::as_str)),
            usage,
        });
        self.done = true;
    }

    fn flush_message(&mut self, usage: Option<AcpUsage>) {
        let rest = self.deltas.finish(&self.masker);
        if !rest.is_empty() {
            self.queue.push_back(AcpEvent::TextDelta { text: rest });
        }
        if self.text.is_empty() {
            return;
        }
        self.queue.push_back(AcpEvent::AssistantMessage {
            text: self.masker.mask(&std::mem::take(&mut self.text)),
            usage,
        });
    }

    fn on_update(&mut self, params: &Value) {
        let update = params.get("update").unwrap_or(&Value::Null);
        match update.get("sessionUpdate").and_then(Value::as_str) {
            Some("agent_message_chunk") => {
                if let Some(text) = text_content(update) {
                    self.text.push_str(&text);
                    let text = self.deltas.push(&self.masker, &text);
                    if !text.is_empty() {
                        self.queue.push_back(AcpEvent::TextDelta { text });
                    }
                }
            }
            Some("agent_thought_chunk") => {
                if let Some(text) = text_content(update) {
                    self.queue.push_back(AcpEvent::ThoughtDelta {
                        text: self.masker.mask(&text),
                    });
                }
            }
            Some("plan") => self.queue.push_back(AcpEvent::Plan {
                entries: self
                    .masker
                    .mask_value(update.get("entries").unwrap_or(&Value::Null)),
            }),
            Some("tool_call" | "tool_call_update") => self.on_tool_call(update),
            Some("config_option_update") => self.session.on_config_update(params),
            _ => {}
        }
    }

    fn on_tool_call(&mut self, update: &Value) {
        let Some(id) = string_at(update, "toolCallId") else {
            return;
        };
        let state = self.tools.entry(id.clone()).or_default();
        if let Some(title) = string_at(update, "title") {
            state.title = self.masker.mask(&title);
        }
        if let Some(kind) = update.get("kind").and_then(Value::as_str) {
            state.kind = Some(ToolKind::from_wire(Some(kind)));
        }
        if let Some(input) = update.get("rawInput") {
            state.raw_input = Some(self.masker.mask_value(input));
        }
        let status = update.get("status").and_then(Value::as_str);
        let mut events = Vec::new();
        if !state.started {
            state.started = true;
            events.push(AcpEvent::ToolCallStarted {
                id:        id.clone(),
                title:     state.title.clone(),
                kind:      state.kind.unwrap_or(ToolKind::Other),
                raw_input: state.raw_input.clone(),
            });
        }
        let finished = match status {
            Some("completed") => Some(ToolCallStatus::Completed),
            Some("failed") => Some(ToolCallStatus::Failed),
            _ => None,
        };
        if let Some(status) = finished.filter(|_| !state.finished) {
            state.finished = true;
            events.push(AcpEvent::ToolCallFinished {
                id,
                title: state.title.clone(),
                kind: state.kind.unwrap_or(ToolKind::Other),
                status,
                output: self.masker.mask(&tool_output(update)),
            });
        }
        if matches!(events.first(), Some(AcpEvent::ToolCallStarted { .. })) {
            // A tool call closes the message before it.
            self.flush_message(None);
        }
        self.queue.extend(events);
    }
}

/// The text of a chunk update's `content`, when it is text.
fn text_content(update: &Value) -> Option<String> {
    let content = update.get("content")?;
    if content.get("type").and_then(Value::as_str) != Some("text") {
        return None;
    }
    string_at(content, "text")
}

/// A finished tool call's output as text: its text content, a note per diff
/// or terminal, else its raw output.
fn tool_output(update: &Value) -> String {
    let mut parts = Vec::new();
    for item in update
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match item.get("type").and_then(Value::as_str) {
            Some("content") => {
                if let Some(text) = item.pointer("/content/text").and_then(Value::as_str) {
                    parts.push(text.to_string());
                }
            }
            Some("diff") => parts.push(format!(
                "(diff of {})",
                item.get("path").and_then(Value::as_str).unwrap_or("a file")
            )),
            Some("terminal") => parts.push("(terminal output)".to_string()),
            _ => {}
        }
    }
    if parts.is_empty() {
        if let Some(raw) = update.get("rawOutput") {
            return match raw {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
        }
    }
    parts.join("\n")
}

fn error_during(error: &AcpError, method: &str) -> bool {
    matches!(error, AcpError::Exited { during, .. } if during == method)
}

fn string_at(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

/// The API-key authentication method among those the agent advertised: the
/// first marked `_meta.api-key` (Gemini CLI marks `gemini-api-key` so), else
/// the first whose id says so.
fn api_key_method(methods: &[Value]) -> Option<String> {
    let id_of = |method: &Value| string_at(method, "id");
    methods
        .iter()
        .find(|method| method.pointer("/_meta/api-key").is_some())
        .and_then(id_of)
        .or_else(|| {
            methods.iter().find_map(|method| {
                let id = id_of(method)?;
                let lower = id.to_ascii_lowercase();
                (lower.contains("api-key") || lower.contains("api_key") || lower.contains("apikey"))
                    .then_some(id)
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_api_key_method_is_the_marked_one_else_the_named_one() {
        let gemini = json!([
            { "id": "oauth-personal" },
            { "id": "gemini-api-key", "_meta": { "api-key": { "provider": "google" } } },
        ]);
        assert_eq!(
            api_key_method(gemini.as_array().unwrap()).as_deref(),
            Some("gemini-api-key")
        );
        let named = json!([{ "id": "login" }, { "id": "my_api_key" }]);
        assert_eq!(
            api_key_method(named.as_array().unwrap()).as_deref(),
            Some("my_api_key")
        );
        assert_eq!(api_key_method(&[json!({ "id": "claude-login" })]), None);
    }

    #[test]
    fn tool_kinds_parse_from_the_wire_and_default_to_other() {
        assert_eq!(ToolKind::from_wire(Some("read")), ToolKind::Read);
        assert_eq!(
            ToolKind::from_wire(Some("switch_mode")),
            ToolKind::SwitchMode
        );
        assert_eq!(ToolKind::from_wire(Some("teleport")), ToolKind::Other);
        assert_eq!(ToolKind::from_wire(None), ToolKind::Other);
    }

    #[test]
    fn a_decision_picks_the_matching_option_or_none() {
        let request = PermissionRequest::from_params(&json!({
            "toolCall": { "toolCallId": "c", "title": "Edit", "kind": "edit" },
            "options": [
                { "optionId": "always", "name": "Always", "kind": "allow_always" },
                { "optionId": "no", "name": "No", "kind": "reject_once" },
            ],
        }));
        assert_eq!(request.kind, ToolKind::Edit);
        let id = |decision| {
            request
                .option_for(decision)
                .map(|option| option.id.as_str())
        };
        assert_eq!(id(PermissionDecision::AllowOnce), Some("always"));
        assert_eq!(id(PermissionDecision::AllowAlways), Some("always"));
        assert_eq!(id(PermissionDecision::Reject), Some("no"));
        let allow_only = PermissionRequest::from_params(&json!({
            "options": [{ "optionId": "yes", "kind": "allow_once" }],
        }));
        assert_eq!(allow_only.option_for(PermissionDecision::Reject), None);
    }

    fn permission(title: Option<&str>, kind: &str, meta: Option<Value>) -> PermissionRequest {
        let mut call = json!({ "toolCallId": "c", "kind": kind });
        if let Some(title) = title {
            call["title"] = json!(title);
        }
        if let Some(meta) = meta {
            call["_meta"] = meta;
        }
        PermissionRequest::from_params(&json!({ "toolCall": call }))
    }

    #[test]
    fn the_mcp_tool_name_is_an_exact_title_else_a_known_meta_field() {
        let exact = permission(Some("mcp__fabro__fabro_run_get"), "other", None);
        assert_eq!(exact.mcp_tool_name(), Some("mcp__fabro__fabro_run_get"));
        // A descriptive title that starts with the prefix does not hide the
        // canonical name in `_meta`.
        let described = permission(
            Some("mcp__fabro__fabro_run_get (run_id=01J)"),
            "other",
            Some(json!({ "claudeCode": { "toolName": "mcp__fabro__fabro_run_get" } })),
        );
        assert_eq!(described.mcp_tool_name(), Some("mcp__fabro__fabro_run_get"));
        let top = permission(
            Some("Read the run"),
            "other",
            Some(json!({ "toolName": "mcp__fabro__fabro_run_events" })),
        );
        assert_eq!(top.mcp_tool_name(), Some("mcp__fabro__fabro_run_events"));
        // Only the known places count: a `toolName` buried elsewhere is not
        // the call's.
        let buried = permission(
            Some("Edit"),
            "other",
            Some(json!({ "history": [{ "toolName": "mcp__fabro__fabro_run_get" }] })),
        );
        assert_eq!(buried.mcp_tool_name(), None);
        assert_eq!(permission(None, "other", None).mcp_tool_name(), None);
        let not_mcp = permission(
            Some("Bash"),
            "other",
            Some(json!({ "claudeCode": { "toolName": "Bash" } })),
        );
        assert_eq!(not_mcp.mcp_tool_name(), None);
    }

    #[test]
    fn an_allowed_mcp_tool_is_allowed_only_under_a_kind_an_mcp_call_has() {
        let policy = AllowKinds::new([ToolKind::Read]).with_mcp_tools("fabro", ["fabro_run_get"]);
        let named = |kind: &str| permission(Some("mcp__fabro__fabro_run_get"), kind, None);
        for kind in ["other", "read", "search", "think", "unknown-kind"] {
            assert!(policy.allows_request(&named(kind)), "{kind}");
        }
        for kind in ["edit", "delete", "move", "execute", "switch_mode", "fetch"] {
            assert!(!policy.allows_request(&named(kind)), "{kind}");
        }
        // Another tool of the server, or the same tool of another server,
        // is not allowed by name.
        assert!(!policy.allows_request(&permission(
            Some("mcp__fabro__fabro_run_create"),
            "other",
            None
        )));
        assert!(!policy.allows_request(&permission(
            Some("mcp__other__fabro_run_get"),
            "other",
            None
        )));
        // A read is allowed by its kind, named or not.
        assert!(policy.allows_request(&permission(Some("Read file"), "read", None)));
        assert!(!policy.allows_request(&permission(Some("Write file"), "edit", None)));
        // Through `_meta` under a descriptive title.
        assert!(policy.allows_request(&permission(
            Some("mcp__fabro__fabro_run_get (run_id=01J)"),
            "other",
            Some(json!({ "claudeCode": { "toolName": "mcp__fabro__fabro_run_get" } })),
        )));
    }

    #[test]
    fn mcp_servers_take_acps_wire_shape() {
        let stdio = McpServer::Stdio {
            name:    "fs".into(),
            command: "mcp-fs".into(),
            args:    vec!["--root".into()],
            env:     vec![("TOKEN".into(), "t".into())],
        };
        assert_eq!(
            stdio.to_wire(),
            json!({ "name": "fs", "command": "mcp-fs", "args": ["--root"], "env": [{ "name": "TOKEN", "value": "t" }] })
        );
        let http = McpServer::Http {
            name:    "api".into(),
            url:     "http://x".into(),
            headers: vec![],
        };
        assert_eq!(http.to_wire()["type"], "http");
    }

    #[test]
    fn usage_folds_from_the_prompt_response() {
        let usage = AcpUsage::from_wire(&json!({
            "stopReason": "end_turn",
            "usage": { "inputTokens": 10, "outputTokens": 5, "thoughtTokens": 2, "cachedReadTokens": 3 },
        }))
        .unwrap();
        assert_eq!(usage.input_tokens, 10);
        assert_eq!(usage.cached_read_tokens, 3);
        assert_eq!(usage.total_tokens, 17);
        assert_eq!(
            AcpUsage::from_wire(&json!({ "stopReason": "end_turn" })),
            None
        );
    }
}
