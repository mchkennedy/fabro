//! A step's progress records folded into its stage: a command's log lines,
//! the payloads the Attractor steps emit (the prompt and its completion,
//! the fallback plan, the tools a session was offered, a parallel branch's
//! start), Pebble's coding-agent envelope, an ACP agent's exchanges and the
//! MCP servers its session was offered, and a gate's question (VIEWS.md
//! "Agent activity", "Questions").
//!
//! An ACP agent's `session/update` notifications fold into the same
//! `StageProjection.agent` Pebble's events do, so the stage view reads one
//! shape for both backends: the tools it called and the files they worked
//! on, the subagents it started, its slash commands as skills, the MCP
//! servers it was offered, its context window, and the model it reports.
//! The transcript is not rebuilt here; the stored records carry it.

use std::time::SystemTime;

use chrono::{DateTime, Utc};
use fabro_types::{
    BlockedReason, CodingAgentEvent, CodingEvent, ContextWindowCountMethod, ContextWindowSnapshot,
    ContextWindowStaleness, InterviewOption, InterviewQuestionRecord, ModelRef,
    PendingInterviewRecord, ReviewTarget, ReviewTargetKind, RunStatus, SkillActivationSource,
    SkillSummary, StageBackendFallback, StageInferenceProjection, StageModelUsage, StageProjection,
    ToolCategory, ToolSource, ToolSummary, timing,
};
use lithos_llm::types::{Cost, CostSource, ReasoningEffort, Speed, Usage};
use pebble_coding_agent::events::{ErrorData, ErrorKind};
use pebble_coding_agent::mcp::parse_qualified_name;
use pebble_coding_agent::projection::{
    ActivatedSkill, SessionProjection, SubagentProjection, SubagentStatus,
};
use petri_execution::ExecutionId;
use petri_execution::events::{Parsed, RunEvent};
use petri_runtime::ir::StepEvent;
use petri_runtime::steps::QuestionReference;
use serde::Deserialize;
use serde_json::Value;
use tracing::debug;

use super::model::{acp_model_name, model_ref, set_acp_stage_model, split_model};
use super::{FiringKey, RunView, apply_status};
use crate::interview::question_type;

impl RunView {
    pub(super) fn fold_progress(
        &mut self,
        execution: ExecutionId,
        event: &RunEvent,
        ev: &StepEvent,
        at: DateTime<Utc>,
    ) {
        match ev {
            StepEvent::Log { line, .. } => {
                if let Some(stage) = self.stage_of(execution, event.subject.as_ref()) {
                    let output = stage.output.get_or_insert_default();
                    output.push_str(line);
                    output.push('\n');
                    stage.output_bytes = Some(output.len() as u64);
                    stage.live_streaming = Some(true);
                }
            }
            StepEvent::Artifact { .. } => {}
            StepEvent::Custom(payload) => {
                if let Some(parsed) = event.parsed() {
                    self.fold_parsed(execution, event, parsed, at);
                    return;
                }
                let progress = match Progress::deserialize(payload) {
                    Ok(progress) => progress,
                    Err(error) => {
                        debug!(error = %error, "a progress payload did not decode; skipped");
                        return;
                    }
                };
                match progress {
                    Progress::Pebble { event: envelope } => {
                        self.fold_pebble(execution, event, &envelope, at);
                    }
                    Progress::Prompt {
                        prompt,
                        model,
                        backend,
                        agent,
                    } => {
                        if let Some(stage) = self.stage_of(execution, event.subject.as_ref()) {
                            fold_prompt(
                                stage,
                                prompt,
                                model.as_deref(),
                                backend.as_deref(),
                                agent,
                                at,
                            );
                        }
                    }
                    Progress::PromptCompleted { response, usage } => {
                        if let Some(stage) = self.stage_of(execution, event.subject.as_ref()) {
                            stage.response = response;
                            if let Some(usage) = usage {
                                stage.usage = usage;
                            }
                        }
                    }
                    // `routes[0]` is the original route: what the stage was
                    // asked to run on, with its request controls.
                    Progress::FallbackPlan { routes } => {
                        if let Some(stage) = self.stage_of(execution, event.subject.as_ref()) {
                            if let Some(route) = routes.into_iter().next() {
                                stage.model = model_ref(Some(&route.provider), &route.model);
                                stage.provider_used = Some(route.usage());
                            }
                        }
                    }
                    Progress::AcpModel {
                        model,
                        reasoning_effort,
                    } => {
                        if let Some(stage) = self.stage_of(execution, event.subject.as_ref()) {
                            fold_acp_model(stage, model, reasoning_effort.as_deref());
                        }
                    }
                    // The tools a native session was offered, once per
                    // session (VIEWS.md "Agent activity", tools available):
                    // the stage's list is the union over its sessions, by
                    // name, in the order the sessions listed them.
                    Progress::Tools { tools } => {
                        if let Some(stage) = self.stage_of(execution, event.subject.as_ref()) {
                            for tool in tools {
                                if !stage
                                    .agent_tools
                                    .iter()
                                    .any(|known| known.name == tool.name)
                                {
                                    stage.agent_tools.push(tool.summary());
                                }
                            }
                        }
                    }
                    Progress::Acp { event: exchange } => {
                        if let Some(stage) = self.stage_of(execution, event.subject.as_ref()) {
                            fold_acp(stage, &exchange, at);
                        }
                    }
                    Progress::AcpMcp { offered } => {
                        if let Some(stage) = self.stage_of(execution, event.subject.as_ref()) {
                            fold_acp_mcp(stage, offered);
                        }
                    }
                    // The latest attempt's decision is the stage's: an
                    // admitted retry clears an earlier fallback, and back.
                    Progress::AcpAccount { account } => {
                        if let Some(stage) = self.stage_of(execution, event.subject.as_ref()) {
                            fold_acp_account(stage, account);
                        }
                    }
                    Progress::BackendFallback {
                        agent,
                        reason,
                        model,
                    } => {
                        if let Some(stage) = self.stage_of(execution, event.subject.as_ref()) {
                            fold_backend_fallback(stage, StageBackendFallback {
                                agent,
                                reason,
                                model,
                            });
                        }
                    }
                    Progress::BranchStarted {
                        invocation,
                        index,
                        occurrence,
                    } => {
                        let group = self
                            .state
                            .stages
                            .get(&FiringKey::new(execution.raw(), occurrence.firing))
                            .map(|stage| stage.stage_id.clone());
                        if let Some(group) = group {
                            self.state.invocations.entry(invocation).or_default().branch =
                                Some((group, index));
                        }
                    }
                    Progress::Other => {}
                }
            }
        }
    }

    fn fold_parsed(
        &mut self,
        execution: ExecutionId,
        event: &RunEvent,
        parsed: &Parsed,
        at: DateTime<Utc>,
    ) {
        match parsed {
            Parsed::Question { question } => {
                let Some(subject) = event.subject.as_ref() else {
                    return;
                };
                let Some(firing) = subject.firing else {
                    return;
                };
                let key = FiringKey::new(execution.raw(), firing.raw());
                let label = self.state.stages.get(&key).map_or_else(
                    || subject.node.name.to_string(),
                    |stage| stage.stage_id.to_string(),
                );
                self.state.questions.insert(question.id.clone(), key);
                let Some(projection) = self.projection.as_mut() else {
                    return;
                };
                projection
                    .pending_interviews
                    .insert(question.id.clone(), PendingInterviewRecord {
                        question:   InterviewQuestionRecord {
                            id:              question.id.clone(),
                            text:            question.text.clone(),
                            stage:           label,
                            question_type:   question_type(question),
                            options:         question
                                .options
                                .iter()
                                .map(|option| InterviewOption {
                                    key:         option.key.clone(),
                                    label:       option.label.clone(),
                                    description: option.description.clone(),
                                    preview:     option.preview.clone(),
                                })
                                .collect(),
                            allow_freeform:  question.freeform,
                            timeout_seconds: question
                                .timeout_ms
                                .map(|timeout| timeout as f64 / 1000.0),
                            context_display: question.context.clone(),
                            review_target:   question.reference.as_ref().and_then(review_target),
                        },
                        started_at: at,
                    });
                apply_status(
                    projection,
                    RunStatus::Blocked {
                        blocked_reason: BlockedReason::HumanInputRequired,
                    },
                    at,
                );
            }
            Parsed::QuestionExpired { expired } => {
                self.close_questions(Some(expired.question.as_str()), None, at);
            }
            Parsed::Note { .. } => {}
        }
    }

    /// Close one question by id, or every question of a firing, and unblock
    /// Close one question by id, or every question of a firing, and unblock
    /// the run when none is left.
    pub(super) fn close_questions(
        &mut self,
        question: Option<&str>,
        firing: Option<FiringKey>,
        at: DateTime<Utc>,
    ) {
        let closed: Vec<String> = match (question, firing) {
            (Some(question), _) => vec![question.to_string()],
            (None, Some(firing)) => self
                .state
                .questions
                .iter()
                .filter(|(_, asked_by)| **asked_by == firing)
                .map(|(id, _)| id.clone())
                .collect(),
            (None, None) => Vec::new(),
        };
        for id in &closed {
            self.state.questions.remove(id);
        }
        let Some(projection) = self.projection.as_mut() else {
            return;
        };
        for id in &closed {
            projection.pending_interviews.remove(id);
        }
        if projection.pending_interviews.is_empty()
            && matches!(projection.status, RunStatus::Blocked { .. })
        {
            apply_status(projection, RunStatus::Running, at);
        }
    }

    fn fold_pebble(
        &mut self,
        execution: ExecutionId,
        event: &RunEvent,
        envelope: &CodingAgentEvent,
        at: DateTime<Utc>,
    ) {
        let Some(stage) = self.stage_of(execution, event.subject.as_ref()) else {
            return;
        };
        let agent = stage.agent.get_or_insert_default();
        agent.apply(envelope);
        if stage.completion.is_none() {
            stage.usage = agent
                .totals
                .usage
                .saturating_add(agent.totals.descendant_usage());
        }
        // A tool the stage's list names was called, by any of its sessions.
        if let CodingEvent::ToolCallStarted { tool_name, .. } = &envelope.event {
            if let Some(tool) = stage
                .agent_tools
                .iter_mut()
                .find(|tool| tool.name == *tool_name)
            {
                tool.invoked = true;
            }
        }
        let is_root = envelope.parent_session_id.is_none();
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "pebble's event vocabulary is non-exhaustive and only some events project"
        )]
        match &envelope.event {
            CodingEvent::SessionStarted {
                provider, model, ..
            } if is_root => {
                stage.provider_used = Some(StageModelUsage::new(
                    StageModelUsage::MODE_AGENT,
                    provider.clone(),
                    model.clone(),
                ));
                if let Some(model) = model.as_deref() {
                    stage.model = model_ref(provider.as_deref(), model);
                }
            }
            CodingEvent::LlmRequestStarted { requested_model } if is_root => {
                stage.inference = Some(StageInferenceProjection {
                    session_id:        envelope.session_id.clone(),
                    started_at:        at,
                    requested_model:   requested_model.clone(),
                    first_output_at:   None,
                    first_output_kind: None,
                    retries:           0,
                });
            }
            CodingEvent::LlmFirstOutput { kind } => {
                if let Some(inference) = stage.inference.as_mut() {
                    if inference.session_id == envelope.session_id {
                        inference.first_output_at = Some(at);
                        inference.first_output_kind = Some(*kind);
                    }
                }
            }
            CodingEvent::LlmRetry { .. } => {
                if let Some(inference) = stage.inference.as_mut() {
                    if inference.session_id == envelope.session_id {
                        inference.retries = inference.retries.saturating_add(1);
                        inference.first_output_at = None;
                        inference.first_output_kind = None;
                    }
                }
            }
            CodingEvent::AssistantMessage { model, .. } => {
                if is_root {
                    if let Some(provider) = stage
                        .provider_used
                        .as_ref()
                        .and_then(|used| used.provider.as_deref())
                    {
                        stage.model = model_ref(Some(provider), model);
                    }
                }
                close_inference(stage, &envelope.session_id, at);
            }
            CodingEvent::Error { .. } | CodingEvent::RoundInterrupted { .. } => {
                close_inference(stage, &envelope.session_id, at);
            }
            CodingEvent::SessionEnded => {
                close_inference(stage, &envelope.session_id, at);
                stage.close_tool_batch_for_session(&envelope.session_id, at);
            }
            CodingEvent::ToolCallStarted { tool_call_id, .. } if is_root => {
                stage.open_tool_call(envelope.session_id.clone(), tool_call_id.clone(), at);
            }
            CodingEvent::ToolCallCompleted { tool_call_id, .. } if is_root => {
                stage.close_tool_call(&envelope.session_id, tool_call_id, at);
            }
            _ => {}
        }
    }
}

/// The `StepEvent::Custom` payloads the fold reads, by their `kind`. The
/// kinds are Petri's, and a test holds each literal to the constant the
/// Attractor steps export, so a rename there fails here rather than
/// projecting nothing. A payload of another kind, or of no kind, is
/// `Other`.
#[derive(Deserialize)]
#[serde(tag = "kind")]
enum Progress {
    /// Pebble's coding-agent envelope, forwarded by the agent step.
    #[serde(rename = "pebble")]
    Pebble { event: Box<CodingAgentEvent> },
    /// The prompt step before its first model call: the prompt, and the
    /// `provider/model` selector it runs on, or on ACP (`backend: "acp"`)
    /// the agent's program and a null model.
    #[serde(rename = "attractor.prompt")]
    Prompt {
        #[serde(default)]
        prompt:  Option<String>,
        #[serde(default)]
        model:   Option<String>,
        #[serde(default)]
        backend: Option<String>,
        #[serde(default)]
        agent:   Option<String>,
    },
    /// The prompt step after its last model call.
    #[serde(rename = "attractor.prompt.completed")]
    PromptCompleted {
        #[serde(default)]
        response: Option<String>,
        #[serde(default)]
        usage:    Option<Usage>,
    },
    /// A stage's fallback plan, once per stage: `routes[0]` is the
    /// original route.
    #[serde(rename = "attractor.fallback.plan")]
    FallbackPlan {
        #[serde(default)]
        routes: Vec<PlannedRoute>,
    },
    /// The model and reasoning effort an ACP session is on after selection,
    /// as the agent reports them.
    #[serde(rename = "attractor.acp.model")]
    AcpModel {
        #[serde(default)]
        model:            Option<String>,
        #[serde(default)]
        reasoning_effort: Option<String>,
    },
    /// One ACP exchange, as the agent step records it: `event` is `{
    /// session_id, seq, tool_call_id?, method, update }` for a
    /// `session/update`, and `{ session_id, seq, method, params, .. }` for
    /// any other notification or a permission exchange.
    #[serde(rename = "acp")]
    Acp {
        #[serde(default)]
        event: Value,
    },
    /// The host admitted a stage's ACP agent, on `account`'s credentials
    /// (null for an agent that claims none), once per attempt.
    #[serde(rename = "attractor.acp.account")]
    AcpAccount {
        #[serde(default)]
        account: Option<String>,
    },
    /// The host refused a stage's ACP agent and the stage runs on the API
    /// agent instead, once per attempt.
    #[serde(rename = "agent.backend.fallback")]
    BackendFallback {
        #[serde(default)]
        agent:  Option<String>,
        reason: String,
        #[serde(default)]
        model:  Option<String>,
    },
    /// The MCP servers an ACP session was offered, by name and transport,
    /// once the session opened.
    #[serde(rename = "attractor.acp.mcp")]
    AcpMcp {
        #[serde(default)]
        offered: Vec<AcpMcpServer>,
    },
    /// The tools a native session was offered, once per session.
    #[serde(rename = "attractor.tools")]
    Tools {
        #[serde(default)]
        tools: Vec<OfferedTool>,
    },
    /// A parallel branch's child started: which fork visit it belongs to,
    /// its index, and the child invocation.
    #[serde(rename = "attractor.parallel.branch.started")]
    BranchStarted {
        invocation: u64,
        index:      u32,
        occurrence: ForkOccurrence,
    },
    #[serde(other)]
    Other,
}

/// One route of a fallback plan: the provider and model, with the request
/// controls the route carries.
#[derive(Deserialize)]
struct PlannedRoute {
    provider:         String,
    model:            String,
    #[serde(default)]
    reasoning_effort: Option<ReasoningEffort>,
    #[serde(default)]
    speed:            Option<Speed>,
}

/// One MCP server of an `attractor.acp.mcp` payload, by name.
#[derive(Deserialize)]
struct AcpMcpServer {
    name: String,
}

/// An ACP agent's effort value as Fabro's, when it is one Fabro names
/// (agents spell them their own way, such as `High`); any other is not shown.
fn acp_reasoning_effort(value: &str) -> Option<ReasoningEffort> {
    value.trim().to_ascii_lowercase().parse().ok()
}

impl PlannedRoute {
    /// The route as the stage's model usage: an agent route with its
    /// controls.
    fn usage(self) -> StageModelUsage {
        StageModelUsage {
            reasoning_effort: self.reasoning_effort,
            speed: self.speed,
            ..StageModelUsage::new(
                StageModelUsage::MODE_AGENT,
                Some(self.provider),
                Some(self.model),
            )
        }
    }
}

/// The fork visit a branch belongs to: the fork step's firing in the
/// branch's execution.
#[derive(Deserialize)]
struct ForkOccurrence {
    firing: u64,
}

/// One tool of an `attractor.tools` payload: the name and description as
/// recorded, Pebble's `source` as it is, and Petri's origin category
/// (`builtin`, `mcp`, `host`, `question`, `subagent`).
#[derive(Deserialize)]
struct OfferedTool {
    name:        String,
    #[serde(default)]
    description: String,
    /// Left as recorded: a source Pebble adds later still lists the tool,
    /// under the default source.
    #[serde(default)]
    source:      Value,
    #[serde(default)]
    category:    Option<String>,
}

impl OfferedTool {
    /// The tool as the stage's list carries it. Pebble's behavioural
    /// category is kept where Petri's says which (a sub-agent tool); every
    /// other tool is `other`, because the payload carries Petri's origin
    /// category, not Pebble's permission class. `invoked` starts false and
    /// flips on the session's `ToolCallStarted`.
    fn summary(self) -> ToolSummary {
        let category = match self.category.as_deref() {
            Some("subagent") => ToolCategory::Subagent,
            _ => ToolCategory::Other,
        };
        ToolSummary {
            name: self.name,
            description: self.description,
            source: serde_json::from_value::<ToolSource>(self.source).unwrap_or_default(),
            category,
            invoked: false,
        }
    }
}

/// The question's `reference` as Fabro's review target, when it is one
/// Fabro's validation admits (a `document`, or a reference without a kind,
/// with a label and an absolute HTTP URL within Fabro's limits).
fn review_target(reference: &QuestionReference) -> Option<ReviewTarget> {
    let kind = match reference.kind.as_deref() {
        Some("document") | None => ReviewTargetKind::Document,
        Some(_) => return None,
    };
    ReviewTarget::new(reference.label.clone(), reference.url.clone(), kind).ok()
}

fn close_inference(stage: &mut StageProjection, session_id: &str, at: DateTime<Utc>) {
    let open = stage
        .inference
        .as_ref()
        .is_some_and(|inference| inference.session_id == session_id);
    if !open {
        return;
    }
    if let Some(inference) = stage.inference.take() {
        stage.accumulate_inference_ms(timing::elapsed_ms(inference.started_at, at));
    }
}

/// The host admitted the stage's ACP agent for this attempt. The stage's
/// usage identity follows the attempt: a model an earlier attempt that fell
/// back ran on (an API model) gives way to the agent's, so the usage row,
/// the account and the fallback all describe the last start.
fn fold_acp_account(stage: &mut StageProjection, account: Option<String>) {
    stage.credential_login = account;
    stage.backend_fallback = None;
    if stage.model.as_ref().is_some_and(|model| !model.is_acp()) {
        stage.model = None;
        stage.model = stage.usage_model();
    }
}

/// The host refused the stage's ACP agent for this attempt, which runs on
/// the API agent instead. An ACP identity an earlier attempt (or this
/// attempt's prompt) set gives way: the API session's route names the
/// stage's model from here.
fn fold_backend_fallback(stage: &mut StageProjection, fallback: StageBackendFallback) {
    stage.credential_login = None;
    stage.backend_fallback = Some(fallback);
    if stage.model.as_ref().is_some_and(ModelRef::is_acp) {
        stage.model = None;
    }
    if stage
        .provider_used
        .as_ref()
        .is_some_and(|used| used.mode == StageModelUsage::MODE_ACP)
    {
        stage.provider_used = None;
    }
}

/// The prompt step's prompt onto its stage, with the identity it runs
/// under: the `provider/model` selector, or on ACP (`backend: "acp"`) the
/// backend and the agent's program.
fn fold_prompt(
    stage: &mut StageProjection,
    prompt: Option<String>,
    model: Option<&str>,
    backend: Option<&str>,
    agent: Option<String>,
    at: DateTime<Utc>,
) {
    stage.prompt = prompt;
    // On ACP the agent owns its model: the stage's identity is the backend
    // and the agent's program, and it names no model of its own. A model
    // the session already reported (its selection, or a `usage_update`) is
    // more specific than the program and stays.
    if backend == Some(StageModelUsage::MODE_ACP) {
        let named = stage
            .provider_used
            .as_ref()
            .is_some_and(|used| used.mode == StageModelUsage::MODE_ACP && used.model.is_some());
        // The program is the only name known here: it names the stage's
        // model only while nothing more specific has.
        set_acp_stage_model(stage, agent.as_deref(), false);
        if !named {
            stage.provider_used = Some(StageModelUsage::new(
                StageModelUsage::MODE_ACP,
                Some(StageModelUsage::MODE_ACP.to_string()),
                agent,
            ));
        }
        // The prompt goes to the agent next: it works from here until it
        // answers or hands off to a tool.
        if stage.acp_started_at.is_none() && stage.tool_batch.is_none() {
            stage.open_acp_inference(at);
        }
    } else if let Some(model) = model {
        let (provider, model_id) = split_model(model);
        stage.provider_used = Some(StageModelUsage::new(
            StageModelUsage::MODE_PROMPT,
            provider.map(str::to_string),
            Some(model_id.to_string()),
        ));
        stage.model = model_ref(provider, model_id);
    }
}

/// What an ACP session runs on once its model and effort were selected:
/// the model replaces the agent's program in the stage's identity. An agent
/// that reports no model leaves the identity as it was.
fn fold_acp_model(
    stage: &mut StageProjection,
    model: Option<String>,
    reasoning_effort: Option<&str>,
) {
    if let Some(model) = model {
        // `default` (what Claude Code answers from `session/new`) is not a
        // model name: the program stays the stage's model.
        set_acp_stage_model(stage, Some(&model), true);
        stage.provider_used = Some(StageModelUsage {
            reasoning_effort: reasoning_effort.and_then(acp_reasoning_effort),
            ..StageModelUsage::new(
                StageModelUsage::MODE_ACP,
                Some(StageModelUsage::MODE_ACP.to_string()),
                Some(model),
            )
        });
    }
}

/// The MCP servers an ACP session was offered, once it opened: what the
/// stage's MCP list names. A server dropped before the session opened was
/// not offered and is not listed.
fn fold_acp_mcp(stage: &mut StageProjection, offered: Vec<AcpMcpServer>) {
    let agent = stage.agent.get_or_insert_default();
    for server in offered {
        agent.mcp_servers.entry(server.name).or_default();
    }
}

// ── ACP ─────────────────────────────────────────────────────────────────

/// Tools that read or change a file, by the names ACP agents give them
/// (Claude Code's, then the snake-case names other agents use). A call of
/// one of these, or of an ACP `kind` in [`FILE_KINDS`], names the file it
/// works on.
const FILE_TOOLS: &[&str] = &[
    "Read",
    "Write",
    "Edit",
    "MultiEdit",
    "NotebookRead",
    "NotebookEdit",
    "read_file",
    "write_file",
    "edit_file",
    "create_file",
    "delete_file",
];

/// ACP tool kinds that work on a file.
const FILE_KINDS: &[&str] = &["read", "edit", "delete", "move"];

/// The `rawInput` members a file tool names its file by.
const PATH_KEYS: &[&str] = &[
    "file_path",
    "path",
    "notebook_path",
    "target_file",
    "filePath",
    "Path",
];

/// Tools that start a subagent (Claude Code's, before and after its rename).
const SUBAGENT_TOOLS: &[&str] = &["Task", "Agent"];

/// The tool an agent activates a skill with, its `rawInput.skill` naming it.
const SKILL_TOOL: &str = "Skill";

/// One ACP exchange onto its stage. Only `session/update` notifications
/// project; the rest (`auth/status_update`, `quota/status_update`, a
/// permission exchange, a config change) stay in the stored record.
///
/// Timing follows the agent's work: an inference bracket opens when the
/// agent is prompted, streams a message or a thought, or gets the last of
/// its tools' results back, and closes when it hands off to a tool or
/// reports the answer's usage. Tool calls are bracketed by their
/// `toolCallId` from `tool_call` to the update that completes or fails
/// them, through the same tool batch Pebble's calls use.
pub(super) fn fold_acp(stage: &mut StageProjection, event: &Value, at: DateTime<Utc>) {
    if event.get("method").and_then(Value::as_str) != Some("session/update") {
        return;
    }
    let Some(update) = event.get("update") else {
        return;
    };
    let session_id = event
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "agent_message_chunk" | "agent_thought_chunk"
            if stage.acp_started_at.is_none() && stage.tool_batch.is_none() =>
        {
            stage.open_acp_inference(at);
        }
        "tool_call" => fold_acp_tool_call(stage, session_id, update, at, true),
        "tool_call_update" => fold_acp_tool_call(stage, session_id, update, at, false),
        "usage_update" => {
            // An answer is in: the agent's inference for it is over.
            stage.close_open_acp_inference(at);
            if let Some(model) = acp_reported_model(update) {
                set_acp_model(stage, session_id, model);
            }
            // The session's cost so far, while the stage runs: cumulative,
            // so it replaces. `step.finished` then sets the stage's usage
            // from `acp.usage`.
            if stage.completion.is_none() {
                if let Some(cost) = acp_reported_cost(update) {
                    stage.usage.cost = Some(cost);
                }
            }
            if let (Some(used), Some(size)) = (
                update.get("used").and_then(Value::as_u64),
                update.get("size").and_then(Value::as_u64),
            ) {
                let seq = event.get("seq").and_then(Value::as_u64);
                acp_context_window(stage, used, size, at, seq);
            }
        }
        // The agent's slash commands are what it can be told to run: its
        // skills, as Pebble lists the skills a session found.
        "available_commands_update" => {
            if let Some(commands) = update.get("availableCommands").and_then(Value::as_array) {
                acp_agent(stage, session_id).skills.available = commands
                    .iter()
                    .filter_map(|command| {
                        Some(SkillSummary {
                            name:        command.get("name")?.as_str()?.to_owned(),
                            description: command
                                .get("description")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                        })
                    })
                    .collect();
            }
        }
        _ => {}
    }
}

/// A `tool_call` (`created`) or `tool_call_update`, merged by its
/// `toolCallId`. A call is counted once, when it is created: Claude Code
/// creates it with an empty `rawInput` and sends the input, then the
/// outcome, as updates. What the call works on is read from whichever
/// event carries it; the outcome retires the call once.
fn fold_acp_tool_call(
    stage: &mut StageProjection,
    session_id: &str,
    update: &Value,
    at: DateTime<Utc>,
    created: bool,
) {
    let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
        return;
    };
    let status = update.get("status").and_then(Value::as_str);
    let kind = update.get("kind").and_then(Value::as_str);
    let open = |stage: &StageProjection| {
        stage
            .tool_batch
            .as_ref()
            .is_some_and(|batch| batch.session_id == session_id && batch.open_call_ids.contains(id))
    };
    // A repeated `tool_call` for a call already running is an update.
    let created = created && !open(stage);
    let name = acp_tool_name(update).or_else(|| created.then(|| acp_untitled_tool(update)));

    if created {
        let name = name.as_deref().unwrap_or("tool");
        stage.close_open_acp_inference(at);
        register_acp_tool(stage, name, kind);
        let agent = acp_agent(stage, session_id);
        let activity = agent.tools.entry(name.to_owned()).or_default();
        activity.calls += 1;
        activity.open += 1;
        agent.prompt.tool_calls += 1;
        mark_mcp_server_invoked(agent, name);
        if SUBAGENT_TOOLS.contains(&name) && !agent.subagents.iter().any(|row| row.agent_id == id) {
            agent.totals.subagent_counts.spawned += 1;
            agent.prompt.totals.subagent_counts.spawned += 1;
            agent.subagents.push(SubagentProjection {
                agent_id: id.to_owned(),
                depth:    1,
                task:     String::new(),
                status:   SubagentStatus::Running,
            });
        }
        stage.open_tool_call(session_id.to_owned(), id.to_owned(), at);
    }

    if let Some(input) = update.get("rawInput").filter(|input| input.is_object()) {
        let agent = acp_agent(stage, session_id);
        let tool = name.as_deref().unwrap_or_default();
        if SUBAGENT_TOOLS.contains(&tool) {
            if let Some(task) = input
                .get("description")
                .or_else(|| input.get("prompt"))
                .and_then(Value::as_str)
            {
                if let Some(row) = agent
                    .subagents
                    .iter_mut()
                    .find(|row| row.agent_id == id && row.task.is_empty())
                {
                    task.clone_into(&mut row.task);
                }
            }
        }
        if tool == SKILL_TOOL {
            if let Some(skill) = input.get("skill").and_then(Value::as_str) {
                if !agent
                    .skills
                    .activated
                    .iter()
                    .any(|known| known.name == skill)
                {
                    agent.skills.activated.push(ActivatedSkill {
                        name:   skill.to_owned(),
                        source: SkillActivationSource::Tool,
                    });
                }
            }
        }
    }

    let works_on_files = name
        .as_deref()
        .is_some_and(|name| FILE_TOOLS.contains(&name))
        || kind.is_some_and(|kind| FILE_KINDS.contains(&kind));
    if works_on_files && status != Some("failed") {
        let paths = acp_tool_paths(update);
        if !paths.is_empty() {
            let agent = acp_agent(stage, session_id);
            for path in &paths {
                touch_file(agent, path);
            }
        }
    }

    let failed = match status {
        Some("completed") => false,
        Some("failed") => true,
        _ => return,
    };
    if !open(stage) {
        return;
    }
    let agent = acp_agent(stage, session_id);
    if let Some(activity) = name.as_deref().and_then(|name| agent.tools.get_mut(name)) {
        activity.open = activity.open.saturating_sub(1);
        if failed {
            activity.errors += 1;
        }
    }
    if let Some(row) = agent.subagents.iter_mut().find(|row| row.agent_id == id) {
        if failed {
            let message = update
                .get("rawOutput")
                .and_then(Value::as_str)
                .unwrap_or("the subagent failed");
            row.status = SubagentStatus::Failed {
                error: ErrorData::new(ErrorKind::ToolExecution, message),
            };
            agent.totals.subagent_counts.failed += 1;
            agent.prompt.totals.subagent_counts.failed += 1;
        } else {
            row.status = SubagentStatus::Completed {
                success:    true,
                turns_used: 0,
            };
            agent.totals.subagent_counts.completed += 1;
            agent.prompt.totals.subagent_counts.completed += 1;
        }
    }
    stage.close_tool_call(session_id, id, at);
    // The last result is back: the agent works on it.
    if stage.tool_batch.is_none() {
        stage.open_acp_inference(at);
    }
}

/// The stage's agent projection, opened on first sight with the session
/// as its root.
fn acp_agent<'a>(stage: &'a mut StageProjection, session_id: &str) -> &'a mut SessionProjection {
    let agent = stage.agent.get_or_insert_default();
    if agent.root_session_id.is_none() && !session_id.is_empty() {
        agent.root_session_id = Some(session_id.to_owned());
    }
    agent
}

/// The name a call's tool goes by: Claude Code's own name for it, else the
/// `name` the agent gave. A title describes one call (`Read src/main.rs`),
/// so it names a tool only when nothing else does.
fn acp_tool_name(update: &Value) -> Option<String> {
    update
        .pointer("/_meta/claudeCode/toolName")
        .or_else(|| update.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// A created call's name when the agent named no tool: its title, else its
/// kind, else `tool`, as Petri's hooks call it.
fn acp_untitled_tool(update: &Value) -> String {
    update
        .get("title")
        .or_else(|| update.get("kind"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("tool")
        .to_owned()
}

/// The tool on the stage's list, invoked: listed on its first call, under
/// the category its ACP `kind` gives and the MCP server its qualified name
/// names.
fn register_acp_tool(stage: &mut StageProjection, name: &str, kind: Option<&str>) {
    if let Some(tool) = stage.agent_tools.iter_mut().find(|tool| tool.name == name) {
        tool.invoked = true;
        return;
    }
    let category = if SUBAGENT_TOOLS.contains(&name) {
        ToolCategory::Subagent
    } else {
        match kind {
            Some("read" | "search" | "fetch") => ToolCategory::Read,
            Some("edit" | "delete" | "move") => ToolCategory::Write,
            Some("execute") => ToolCategory::Shell,
            _ => ToolCategory::Other,
        }
    };
    let source = parse_qualified_name(name).map_or(
        ToolSource::Application,
        |(server_name, original_name)| ToolSource::Mcp {
            server_name,
            original_name,
        },
    );
    stage.agent_tools.push(ToolSummary {
        name: name.to_owned(),
        description: String::new(),
        source,
        category,
        invoked: true,
    });
}

/// A call of an offered MCP server's tool (`mcp__<server>__<tool>`) marks
/// the server invoked.
fn mark_mcp_server_invoked(agent: &mut SessionProjection, tool: &str) {
    let Some((server, _)) = parse_qualified_name(tool) else {
        return;
    };
    if let Some((_, projection)) = agent
        .mcp_servers
        .iter_mut()
        .find(|(name, _)| sanitize_mcp_name(name) == server)
    {
        projection.invoked = true;
    }
}

/// A server name as a qualified tool name spells it: every character
/// outside `[A-Za-z0-9_]` replaced by `_`, as Pebble's registry does.
fn sanitize_mcp_name(name: &str) -> String {
    name.chars()
        .map(|character| {
            if character.is_alphanumeric() || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect()
}

/// The files a call names: its `rawInput`'s path members and the
/// `locations` ACP gives it, each once, in that order.
fn acp_tool_paths(update: &Value) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    let from_input = update
        .get("rawInput")
        .into_iter()
        .flat_map(|input| PATH_KEYS.iter().filter_map(|key| input.get(*key)));
    let from_locations = update
        .get("locations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|location| location.get("path"));
    for path in from_input.chain(from_locations) {
        if let Some(path) = path.as_str().map(str::trim).filter(|path| !path.is_empty()) {
            if !paths.iter().any(|known| known == path) {
                paths.push(path.to_owned());
            }
        }
    }
    paths
}

/// A file a call worked on, in the session's and the prompt's lists:
/// sorted and each once, as Pebble keeps them.
fn touch_file(agent: &mut SessionProjection, path: &str) {
    for totals in [&mut agent.totals, &mut agent.prompt.totals] {
        if !totals.files_touched.iter().any(|known| known == path) {
            totals.files_touched.push(path.to_owned());
            totals.files_touched.sort();
        }
        totals.last_file_touched = Some(path.to_owned());
    }
}

/// The model a `usage_update` says answered, when it names a concrete one:
/// Claude Code's `_meta["_claude/model"]`, or a generic `_meta.model`. An
/// empty value or the agent's `default` alias names none.
fn acp_reported_model(update: &Value) -> Option<String> {
    update
        .pointer("/_meta/_claude~1model")
        .or_else(|| update.pointer("/_meta/model"))
        .and_then(Value::as_str)
        .and_then(acp_model_name)
        .map(str::to_owned)
}

/// The session's cumulative cost a `usage_update` carries, when it is in US
/// dollars, finite and not negative: converted to micros exactly as Petri
/// converts it (rounded to the nearest), so the live figure and the final
/// one cannot differ.
fn acp_reported_cost(update: &Value) -> Option<Cost> {
    let cost = update.get("cost")?;
    if cost.get("currency").and_then(Value::as_str) != Some("USD") {
        return None;
    }
    let amount = cost
        .get("amount")
        .and_then(Value::as_f64)
        .filter(|amount| amount.is_finite() && *amount >= 0.0)?;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "rounded and non-negative; saturates on out-of-range values, as Petri's does"
    )]
    let usd_micros = (amount * 1_000_000.0).round() as u64;
    Some(Cost {
        usd_micros,
        source: CostSource::Provider,
    })
}

/// The model the agent reports onto the stage's ACP identity, keeping the
/// effort its selection named, and onto the agent's route.
fn set_acp_model(stage: &mut StageProjection, session_id: &str, model: String) {
    set_acp_stage_model(stage, Some(&model), true);
    match stage.provider_used.as_mut() {
        Some(used) if used.mode == StageModelUsage::MODE_ACP => {
            used.model = Some(model.clone());
        }
        _ => {
            stage.provider_used = Some(StageModelUsage::new(
                StageModelUsage::MODE_ACP,
                Some(StageModelUsage::MODE_ACP.to_string()),
                Some(model.clone()),
            ));
        }
    }
    let agent = acp_agent(stage, session_id);
    agent.route.provider = Some(StageModelUsage::MODE_ACP.to_string());
    agent.route.model = Some(model);
}

/// An ACP agent's context window report (`used` of `size` tokens) as the
/// stage's context window snapshot, under its ACP identity. A window of no
/// size is not one.
pub(super) fn acp_context_window(
    stage: &mut StageProjection,
    used: u64,
    size: u64,
    at: DateTime<Utc>,
    event_seq: Option<u64>,
) {
    if size == 0 {
        return;
    }
    let used_by = stage.provider_used.as_ref();
    let provider = used_by
        .and_then(|used| used.provider.clone())
        .unwrap_or_else(|| StageModelUsage::MODE_ACP.to_string());
    let model = used_by
        .and_then(|used| used.model.clone())
        .unwrap_or_else(|| "default".to_string());
    let snapshot = ContextWindowSnapshot {
        provider,
        model,
        context_window_tokens: size,
        input_tokens: used,
        usage_percent: used as f64 / size as f64 * 100.0,
        count_method: ContextWindowCountMethod::ResponseUsageScaledBreakdown,
        staleness: ContextWindowStaleness::Live,
        generated_at: SystemTime::from(at),
        event_seq,
        breakdown: Vec::new(),
        warnings: Vec::new(),
    };
    let agent = stage.agent.get_or_insert_default();
    agent.prompt.totals.context_window = Some(snapshot.clone());
    agent.totals.context_window = Some(snapshot);
}

#[cfg(test)]
mod tests {
    use petri_attractor_steps::{acp, fallback, parallel, pebble, prompt};
    use serde_json::json;

    use super::*;

    fn fallback_of(model: &str) -> StageBackendFallback {
        StageBackendFallback {
            agent:  Some("claude".to_string()),
            reason: "no_credentials".to_string(),
            model:  Some(model.to_string()),
        }
    }

    /// An attempt on ACP, then a retry that falls back: the usage identity,
    /// the account and the fallback all describe the retry.
    #[test]
    fn a_retry_that_falls_back_goes_under_its_api_model() {
        let mut stage = StageProjection::new(fabro_types::first_event_seq(1));
        let at = Utc::now();
        fold_acp_account(&mut stage, Some("alice".to_string()));
        fold_prompt(
            &mut stage,
            None,
            None,
            Some("acp"),
            Some("claude-agent-acp".into()),
            at,
        );
        assert_eq!(stage.usage_model(), Some(ModelRef::acp("claude-agent-acp")));
        assert_eq!(stage.credential_login.as_deref(), Some("alice"));

        fold_backend_fallback(&mut stage, fallback_of("gpt-5.4"));
        assert_eq!(stage.usage_model(), None, "no ACP identity is left");
        assert_eq!(stage.credential_login, None);
        // The API session's prompt names the route.
        fold_prompt(&mut stage, None, Some("openai/gpt-5.4"), None, None, at);
        let model = stage.usage_model().expect("an API model");
        assert!(!model.is_acp(), "{model:?}");
        assert_eq!(Some(model), model_ref(Some("openai"), "gpt-5.4"));
        assert!(stage.backend_fallback.is_some());
    }

    /// An attempt that fell back, then a retry admitted on ACP whose agent
    /// names no model: the stage goes back under the agent.
    #[test]
    fn a_retry_admitted_on_acp_goes_back_under_the_agent() {
        let mut stage = StageProjection::new(fabro_types::first_event_seq(1));
        let at = Utc::now();
        fold_backend_fallback(&mut stage, fallback_of("gpt-5.4"));
        fold_prompt(&mut stage, None, Some("openai/gpt-5.4"), None, None, at);
        assert_eq!(stage.usage_model(), model_ref(Some("openai"), "gpt-5.4"));

        // The account may come before or after the attempt's prompt.
        let mut before = stage.clone();
        fold_acp_account(&mut before, Some("alice".to_string()));
        fold_prompt(
            &mut before,
            None,
            None,
            Some("acp"),
            Some("claude-agent-acp".into()),
            at,
        );
        let mut after = stage;
        fold_prompt(
            &mut after,
            None,
            None,
            Some("acp"),
            Some("claude-agent-acp".into()),
            at,
        );
        fold_acp_account(&mut after, Some("alice".to_string()));
        for stage in [before, after] {
            assert_eq!(stage.usage_model(), Some(ModelRef::acp("claude-agent-acp")));
            assert_eq!(stage.credential_login.as_deref(), Some("alice"));
            assert_eq!(stage.backend_fallback, None);
        }
    }

    /// The kinds the fold matches are the ones the Attractor steps emit.
    #[test]
    fn the_progress_kinds_are_petris() {
        let kind_of = |value: Value| -> &'static str {
            match Progress::deserialize(&value).expect("a known kind decodes") {
                Progress::Pebble { .. } => "pebble",
                Progress::Prompt { .. } => "prompt",
                Progress::PromptCompleted { .. } => "prompt.completed",
                Progress::FallbackPlan { .. } => "fallback.plan",
                Progress::Tools { .. } => "tools",
                Progress::AcpModel { .. } => "acp.model",
                Progress::BranchStarted { .. } => "branch.started",
                Progress::Acp { .. } => "acp",
                Progress::AcpMcp { .. } => "acp.mcp",
                Progress::AcpAccount { .. } => "acp.account",
                Progress::BackendFallback { .. } => "backend.fallback",
                Progress::Other => "other",
            }
        };
        assert_eq!(kind_of(json!({ "kind": prompt::PROMPT_EVENT })), "prompt");
        assert_eq!(
            kind_of(json!({ "kind": prompt::COMPLETED_EVENT })),
            "prompt.completed"
        );
        assert_eq!(
            kind_of(json!({ "kind": fallback::PLAN_EVENT })),
            "fallback.plan"
        );
        assert_eq!(kind_of(json!({ "kind": pebble::tools::EVENT })), "tools");
        assert_eq!(kind_of(json!({ "kind": acp::MODEL_EVENT })), "acp.model");
        assert_eq!(kind_of(json!({ "kind": acp::ENVELOPE_KIND })), "acp");
        assert_eq!(kind_of(json!({ "kind": acp::MCP_EVENT })), "acp.mcp");
        assert_eq!(
            kind_of(json!({ "kind": acp::admission::ACCOUNT_EVENT, "account": "alice" })),
            "acp.account"
        );
        assert_eq!(
            kind_of(json!({ "kind": acp::admission::FALLBACK_EVENT, "reason": "no_credentials" })),
            "backend.fallback"
        );
        assert_eq!(
            kind_of(json!({
                "kind": parallel::BRANCH_STARTED_EVENT,
                "invocation": 3,
                "index": 1,
                "occurrence": { "fork": "fan", "firing": 7 },
            })),
            "branch.started"
        );
        assert_eq!(
            kind_of(json!({ "kind": parallel::BRANCH_COMPLETED_EVENT })),
            "other"
        );
    }

    /// A Claude Code ACP stage's exchanges, redacted from a stored run:
    /// one JSON object per line, `{ at_ms, event }`, `event` as the agent
    /// step records it under `kind: "acp"`.
    const CLAUDE_CODE_STAGE: &str =
        include_str!("../../tests/testdata/acp_claude_code_stage.jsonl");

    fn instant(at_ms: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(1_800_000_000_000 + at_ms).expect("a valid instant")
    }

    fn acp_stage() -> StageProjection {
        let mut stage = StageProjection::new(fabro_types::first_event_seq(1));
        stage.handler = Some(fabro_types::StageHandler::Agent);
        stage.started_at = Some(instant(0));
        stage
    }

    /// The fixture's exchanges, each with when it was recorded.
    fn exchanges() -> Vec<(DateTime<Utc>, Value)> {
        CLAUDE_CODE_STAGE
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let line: Value = serde_json::from_str(line).expect("a fixture line parses");
                let at = line["at_ms"].as_i64().expect("each line says when");
                (instant(at), line["event"].clone())
            })
            .collect()
    }

    /// The stage after the first `count` exchanges of the fixture.
    fn folded(count: usize) -> StageProjection {
        let mut stage = acp_stage();
        for (at, event) in exchanges().into_iter().take(count) {
            fold_acp(&mut stage, &event, at);
        }
        stage
    }

    fn folded_all() -> StageProjection {
        folded(usize::MAX)
    }

    /// Each exchange decodes as the agent step's envelope.
    #[test]
    fn an_acp_envelope_decodes_as_its_exchange() {
        for (_, event) in exchanges() {
            let progress = Progress::deserialize(&json!({
                "kind": acp::ENVELOPE_KIND,
                "node": "spec",
                "firing": 4,
                "attempt": 1,
                "scope": 0,
                "event": event.clone(),
            }))
            .expect("the envelope decodes");
            let Progress::Acp { event: decoded } = progress else {
                panic!("not an ACP exchange");
            };
            assert_eq!(decoded, event);
        }
    }

    /// A call is counted once, when it is created with an empty input; the
    /// stage lists every tool the agent called as invoked, by Claude Code's
    /// own tool names rather than the per-call titles.
    #[test]
    fn acp_tool_calls_list_each_tool_once_by_its_name() {
        let stage = folded_all();
        let names: Vec<&str> = stage
            .agent_tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert_eq!(names, [
            "Read",
            "Write",
            "Bash",
            "mcp__fabro__fabro_run_events",
            "Task",
            "Skill"
        ]);
        assert!(stage.agent_tools.iter().all(|tool| tool.invoked));
        let category = |name: &str| {
            stage
                .agent_tools
                .iter()
                .find(|tool| tool.name == name)
                .map(|tool| tool.category)
        };
        assert_eq!(category("Read"), Some(ToolCategory::Read));
        assert_eq!(category("Write"), Some(ToolCategory::Write));
        assert_eq!(category("Bash"), Some(ToolCategory::Shell));
        assert_eq!(category("Task"), Some(ToolCategory::Subagent));
        assert_eq!(
            stage
                .agent_tools
                .iter()
                .find(|tool| tool.name.starts_with("mcp__"))
                .map(|tool| tool.source.clone()),
            Some(ToolSource::Mcp {
                server_name:   "fabro".to_string(),
                original_name: "fabro_run_events".to_string(),
            })
        );

        let agent = stage.agent.as_ref().expect("the agent projection");
        assert_eq!(agent.root_session_id.as_deref(), Some("sess-1"));
        for (name, activity) in &agent.tools {
            assert_eq!(activity.calls, 1, "{name}");
            assert_eq!(activity.open, 0, "{name} was retired");
        }
        assert_eq!(agent.tools["Bash"].errors, 1, "the failed command");
        assert_eq!(agent.tools["Write"].errors, 0);
        assert_eq!(agent.prompt.tool_calls, 6);
        assert!(stage.tool_batch.is_none(), "every call was retired");
    }

    /// The files the read, write and edit tools worked on come from the
    /// updates that carry the input, each once and sorted; a command's
    /// input names none.
    #[test]
    fn acp_file_tools_name_the_files_they_touched() {
        let stage = folded_all();
        let agent = stage.agent.as_ref().expect("the agent projection");
        assert_eq!(agent.totals.files_touched, [
            "/workspace/docs/specs/dev-quickstart.md",
            "/workspace/docs/specs/workflow-validate.md",
        ]);
        assert_eq!(
            agent.totals.last_file_touched.as_deref(),
            Some("/workspace/docs/specs/dev-quickstart.md")
        );
        assert_eq!(
            agent.prompt.totals.files_touched,
            agent.totals.files_touched
        );

        // Created with an empty input, the read names no file yet.
        let created = folded(7);
        assert!(
            created
                .agent
                .as_ref()
                .is_none_or(|agent| agent.totals.files_touched.is_empty())
        );
    }

    /// A file a failed call named is not a file the agent touched.
    #[test]
    fn a_failed_acp_file_call_touches_nothing() {
        let mut stage = acp_stage();
        let call = |status: Option<&str>, input: Value| {
            let mut update = json!({
                "_meta": { "claudeCode": { "toolName": "Edit" } },
                "toolCallId": "toolu_edit",
                "sessionUpdate": "tool_call_update",
                "rawInput": input,
            });
            if let Some(status) = status {
                update["status"] = json!(status);
            }
            json!({ "method": "session/update", "session_id": "s", "seq": 1, "update": update })
        };
        fold_acp(
            &mut stage,
            &json!({ "method": "session/update", "session_id": "s", "seq": 0, "update": {
                "_meta": { "claudeCode": { "toolName": "Edit" } },
                "toolCallId": "toolu_edit", "sessionUpdate": "tool_call",
                "rawInput": {}, "status": "pending", "kind": "edit",
            }}),
            instant(0),
        );
        fold_acp(
            &mut stage,
            &call(Some("failed"), json!({ "file_path": "/w/a.rs" })),
            instant(10),
        );
        let agent = stage.agent.as_ref().expect("the agent projection");
        assert!(agent.totals.files_touched.is_empty());
        assert_eq!(agent.tools["Edit"].errors, 1);
    }

    /// The Task tool starts a subagent: a row named by the task's
    /// description once the input arrives, completed with the call.
    #[test]
    fn an_acp_task_call_is_a_subagent() {
        let running = folded(22);
        let agent = running.agent.as_ref().expect("the agent projection");
        assert_eq!(agent.subagents.len(), 1);
        assert_eq!(agent.subagents[0].agent_id, "toolu_01Task");
        assert_eq!(agent.subagents[0].task, "Survey the specs");
        assert_eq!(agent.subagents[0].status, SubagentStatus::Running);
        assert_eq!(agent.totals.subagent_counts.spawned, 1);

        let stage = folded_all();
        let agent = stage.agent.as_ref().expect("the agent projection");
        assert_eq!(agent.subagents[0].status, SubagentStatus::Completed {
            success:    true,
            turns_used: 0,
        });
        assert_eq!(agent.totals.subagent_counts.completed, 1);
    }

    /// The agent's slash commands are its skills; the Skill tool activates
    /// one, once.
    #[test]
    fn acp_commands_are_skills_and_the_skill_tool_activates_one() {
        let stage = folded_all();
        let skills = &stage.agent.as_ref().expect("the agent projection").skills;
        let names: Vec<&str> = skills
            .available
            .iter()
            .map(|skill| skill.name.as_str())
            .collect();
        assert_eq!(names, ["speckit-analyze", "speckit-clarify", "compact"]);
        assert!(
            skills.available[0]
                .description
                .starts_with("Perform a non-destructive")
        );
        assert_eq!(skills.activated, [ActivatedSkill {
            name:   "speckit-analyze".to_string(),
            source: SkillActivationSource::Tool,
        }]);
    }

    /// The offered MCP servers are the stage's MCP list; a call of one's
    /// tool marks it invoked.
    #[test]
    fn offered_acp_mcp_servers_list_and_a_call_marks_one_invoked() {
        let progress = Progress::deserialize(&json!({
            "kind": acp::MCP_EVENT,
            "node": "spec",
            "firing": 4,
            "attempt": 1,
            "offered": [
                { "name": "fabro", "transport": "http" },
                { "name": "docs-search", "transport": "stdio" },
            ],
            "dropped": [{ "name": "legacy", "transport": "sse", "reason": "not supported" }],
        }))
        .expect("the MCP report decodes");
        let Progress::AcpMcp { offered } = progress else {
            panic!("not an MCP report");
        };
        let mut stage = acp_stage();
        fold_acp_mcp(&mut stage, offered);
        for (at, event) in exchanges() {
            fold_acp(&mut stage, &event, at);
        }
        let servers = &stage
            .agent
            .as_ref()
            .expect("the agent projection")
            .mcp_servers;
        assert_eq!(servers.keys().collect::<Vec<_>>(), ["docs-search", "fabro"]);
        assert!(servers["fabro"].invoked);
        assert!(!servers["docs-search"].invoked);
    }

    /// A `usage_update` is the stage's live context window, under the
    /// model the agent reports, replacing the `default` alias the session
    /// was selected on.
    #[test]
    fn an_acp_usage_update_is_the_context_window_and_names_the_model() {
        let mut stage = acp_stage();
        fold_acp_model(&mut stage, Some("default".to_string()), Some("high"));
        for (at, event) in exchanges().into_iter().take(6) {
            fold_acp(&mut stage, &event, at);
        }
        let used = stage.provider_used.as_ref().expect("the ACP identity");
        assert_eq!(used.mode, StageModelUsage::MODE_ACP);
        assert_eq!(used.provider.as_deref(), Some("acp"));
        assert_eq!(used.model.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(used.reasoning_effort, Some(ReasoningEffort::High));
        let agent = stage.agent.as_ref().expect("the agent projection");
        assert_eq!(agent.route.model.as_deref(), Some("claude-sonnet-5-5"));
        let window = agent.totals.context_window.as_ref().expect("a window");
        assert_eq!(window.input_tokens, 19_967);
        assert_eq!(window.context_window_tokens, 1_000_000);
        assert!((window.usage_percent - 1.9967).abs() < 1e-9);
        assert_eq!(window.provider, "acp");
        assert_eq!(window.model, "claude-sonnet-5-5");
        assert_eq!(window.staleness, ContextWindowStaleness::Live);
        assert_eq!(window.event_seq, Some(6));

        let stage = folded_all();
        let window = stage
            .agent
            .as_ref()
            .and_then(|agent| agent.totals.context_window.as_ref())
            .expect("a window");
        assert_eq!(window.input_tokens, 23_190, "the latest report");
    }

    /// A report that names no model, or the `default` alias, leaves the
    /// identity as it was; a window of no size is not one.
    #[test]
    fn an_acp_usage_update_without_a_model_keeps_the_identity() {
        let mut stage = acp_stage();
        fold_acp_model(&mut stage, Some("opus".to_string()), None);
        for meta in [
            json!({}),
            json!({ "_claude/model": "default" }),
            json!({ "_claude/model": " " }),
        ] {
            fold_acp(
                &mut stage,
                &json!({ "method": "session/update", "session_id": "s", "seq": 1, "update": {
                    "sessionUpdate": "usage_update", "used": 10, "size": 0, "_meta": meta,
                }}),
                instant(0),
            );
        }
        assert_eq!(
            stage.provider_used.and_then(|used| used.model).as_deref(),
            Some("opus")
        );
        assert!(
            stage
                .agent
                .is_none_or(|agent| agent.totals.context_window.is_none())
        );
    }

    fn usage_update(cost: &Value) -> Value {
        json!({ "method": "session/update", "session_id": "s", "seq": 1, "update": {
            "sessionUpdate": "usage_update", "used": 10, "size": 100, "cost": cost,
        }})
    }

    /// A USD cost on a `usage_update` is the running stage's cost so far,
    /// reported by the agent; a later one replaces it.
    #[test]
    fn an_acp_usage_update_in_usd_sets_the_live_cost() {
        let mut stage = acp_stage();
        fold_acp(
            &mut stage,
            &usage_update(&json!({ "amount": 0.25, "currency": "USD" })),
            instant(0),
        );
        fold_acp(
            &mut stage,
            &usage_update(&json!({ "amount": 0.456_789_1, "currency": "USD" })),
            instant(1),
        );
        assert_eq!(
            stage.usage.cost,
            Some(Cost {
                usd_micros: 456_789,
                source:     CostSource::Provider,
            })
        );
        assert_eq!(stage.usage.tokens.total(), 0, "no tokens live");
    }

    #[test]
    fn an_acp_usage_update_cost_that_is_not_usd_money_sets_none() {
        for cost in [
            json!({ "amount": 0.25, "currency": "EUR" }),
            json!({ "amount": -0.25, "currency": "USD" }),
            json!({ "amount": "NaN", "currency": "USD" }),
            json!({ "currency": "USD" }),
            json!(null),
        ] {
            let mut stage = acp_stage();
            fold_acp(&mut stage, &usage_update(&cost), instant(0));
            assert_eq!(stage.usage.cost, None, "{cost}");
        }
    }

    #[test]
    fn an_acp_usage_update_after_completion_changes_nothing() {
        let mut stage = acp_stage();
        stage.completion = Some(fabro_types::StageCompletion {
            outcome:        fabro_types::StageOutcome::Succeeded,
            notes:          None,
            failure_reason: None,
            timestamp:      instant(0),
        });
        fold_acp(
            &mut stage,
            &usage_update(&json!({ "amount": 0.25, "currency": "USD" })),
            instant(1),
        );
        assert_eq!(stage.usage.cost, None);
    }

    /// The stage's `model` is the identity its usage goes under: the
    /// program until the agent names more, never the `default` alias, and
    /// the model a `usage_update` reports once there is one.
    #[test]
    fn an_acp_stage_names_its_model_under_acp() {
        let prompt = |stage: &mut StageProjection| {
            fold_prompt(
                stage,
                Some("Write the spec.".to_string()),
                None,
                Some("acp"),
                Some("claude-code-acp".to_string()),
                instant(0),
            );
        };
        let mut fresh = acp_stage();
        prompt(&mut fresh);
        assert_eq!(fresh.model, Some(ModelRef::acp("claude-code-acp")));

        let mut aliased = acp_stage();
        fold_acp_model(&mut aliased, Some("default".to_string()), Some("high"));
        prompt(&mut aliased);
        assert_eq!(
            aliased.model,
            Some(ModelRef::acp("claude-code-acp")),
            "`default` is not a model"
        );
        for (at, event) in exchanges().into_iter().take(6) {
            fold_acp(&mut aliased, &event, at);
        }
        assert_eq!(aliased.model, Some(ModelRef::acp("claude-sonnet-5-5")));

        let mut selected = acp_stage();
        fold_acp_model(&mut selected, Some("opus".to_string()), None);
        prompt(&mut selected);
        assert_eq!(
            selected.model,
            Some(ModelRef::acp("opus")),
            "the selection stays"
        );
    }

    /// An ACP prompt event names the agent's program only while nothing
    /// more specific is known: a selected or reported model stays.
    #[test]
    fn an_acp_prompt_does_not_clobber_a_known_model() {
        let prompt = |stage: &mut StageProjection| {
            fold_prompt(
                stage,
                Some("Write the spec.".to_string()),
                None,
                Some("acp"),
                Some("claude-code-acp".to_string()),
                instant(0),
            );
        };
        let mut selected = acp_stage();
        fold_acp_model(&mut selected, Some("opus".to_string()), Some("High"));
        prompt(&mut selected);
        assert_eq!(selected.prompt.as_deref(), Some("Write the spec."));
        let used = selected.provider_used.as_ref().expect("the ACP identity");
        assert_eq!(used.model.as_deref(), Some("opus"));
        assert_eq!(used.reasoning_effort, Some(ReasoningEffort::High));

        let mut reported = folded(6);
        prompt(&mut reported);
        assert_eq!(
            reported
                .provider_used
                .and_then(|used| used.model)
                .as_deref(),
            Some("claude-sonnet-5-5")
        );

        let mut fresh = acp_stage();
        prompt(&mut fresh);
        let used = fresh.provider_used.as_ref().expect("the ACP identity");
        assert_eq!(
            used.model.as_deref(),
            Some("claude-code-acp"),
            "the program"
        );
        assert_eq!(
            fresh.acp_started_at,
            Some(instant(0)),
            "the agent is working"
        );
    }

    /// Inference runs from a chunk (or a tool's last result) to the next
    /// tool call or usage report; tools run as one batch while any is out,
    /// so the parallel Write and Bash count once.
    #[test]
    fn acp_timing_brackets_inference_and_tools_across_the_turn() {
        let stage = folded_all();
        // 200→1200, 1800→2800, 3500→4000, 4400→4500, 5600→5700, 5800→6800.
        assert_eq!(stage.live_inference_ms, 3_700);
        // 1300→1800, 2800→3500, 4000→4400, 4500→5600, 5700→5800.
        assert_eq!(stage.live_tool_ms, 2_800);
        assert!(stage.acp_started_at.is_none(), "the answer was reported");
        let timing = stage.live_timing(instant(7_000));
        assert_eq!(timing.inference_time_ms, 3_700);
        assert_eq!(timing.tool_time_ms, 2_800);
        assert_eq!(timing.active_time_ms, 6_500);

        // Mid-tool, the open batch counts live.
        let mid_tool = folded(13);
        let timing = mid_tool.live_timing(instant(3_000));
        assert_eq!(timing.tool_time_ms, 500 + 200);
        assert_eq!(timing.inference_time_ms, 2_000);
    }

    /// Notifications that are not session updates, and updates the view
    /// has no use for, change nothing.
    #[test]
    fn acp_status_notifications_change_nothing() {
        let mut stage = acp_stage();
        for (at, event) in exchanges() {
            let method = event["method"].as_str().unwrap_or_default();
            let kind = event
                .pointer("/update/sessionUpdate")
                .and_then(Value::as_str);
            if method != "session/update" || kind == Some("session_info_update") {
                fold_acp(&mut stage, &event, at);
            }
        }
        fold_acp(
            &mut stage,
            &json!({ "method": "session/update" }),
            instant(1),
        );
        fold_acp(&mut stage, &json!(null), instant(1));
        assert!(stage.agent.is_none());
        assert!(stage.agent_tools.is_empty());
        assert!(stage.provider_used.is_none());
        assert_eq!(stage.live_inference_ms, 0);
        assert!(stage.acp_started_at.is_none());
    }

    /// An agent that sends a call's name on every update but gives no
    /// Claude Code metadata (Antigravity's `read_file`) is folded the same
    /// way, its file from ACP's `locations`.
    #[test]
    fn an_acp_call_without_claude_metadata_folds_by_its_name_and_locations() {
        let mut stage = acp_stage();
        let update = |kind: &str, status: &str| {
            json!({ "method": "session/update", "session_id": "s", "seq": 1, "update": {
                "sessionUpdate": kind, "toolCallId": "call_1", "name": "read_file",
                "status": status, "kind": "read", "title": "File hello.txt",
                "locations": [{ "path": "/workspace/hello.txt" }],
                "rawInput": { "Path": "/workspace/hello.txt" },
            }})
        };
        fold_acp(&mut stage, &update("tool_call", "in_progress"), instant(0));
        fold_acp(
            &mut stage,
            &update("tool_call_update", "completed"),
            instant(40),
        );
        let agent = stage.agent.as_ref().expect("the agent projection");
        assert_eq!(agent.tools["read_file"].calls, 1);
        assert_eq!(agent.tools["read_file"].open, 0);
        assert_eq!(agent.totals.files_touched, ["/workspace/hello.txt"]);
        assert_eq!(stage.live_tool_ms, 40);
    }

    /// An agent's effort is shown when it is one Fabro names, however the
    /// agent capitalises it.
    #[test]
    fn an_acp_effort_maps_onto_fabros_when_it_names_one() {
        assert_eq!(acp_reasoning_effort("High"), Some(ReasoningEffort::High));
        assert_eq!(acp_reasoning_effort("default"), None);
    }

    /// A plan's original route carries its request controls onto the
    /// stage's model usage.
    #[test]
    fn a_fallback_plan_route_keeps_its_controls() {
        let progress = Progress::deserialize(&json!({
            "kind": fallback::PLAN_EVENT,
            "routes": [
                { "position": 0, "provider": "openai", "model": "gpt-5.4",
                  "reasoning_effort": "high", "speed": null },
                { "position": 1, "provider": "anthropic", "model": "claude" },
            ],
        }))
        .expect("the plan decodes");
        let Progress::FallbackPlan { routes } = progress else {
            panic!("not a plan");
        };
        let usage = routes.into_iter().next().expect("a route").usage();
        assert_eq!(usage.mode, StageModelUsage::MODE_AGENT);
        assert_eq!(usage.provider.as_deref(), Some("openai"));
        assert_eq!(usage.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(usage.reasoning_effort, Some(ReasoningEffort::High));
        assert_eq!(usage.speed, None);
    }

    /// A tool lists under Petri's category, with its source as recorded.
    #[test]
    fn an_offered_tool_maps_to_its_summary() {
        let progress = Progress::deserialize(&json!({
            "kind": pebble::tools::EVENT,
            "tools": [
                { "name": "spawn_agent", "description": "a child", "source": "native",
                  "category": "subagent" },
                { "name": "Read", "category": "builtin" },
            ],
        }))
        .expect("the tools decode");
        let Progress::Tools { tools } = progress else {
            panic!("not a tool list");
        };
        let summaries: Vec<ToolSummary> = tools.into_iter().map(OfferedTool::summary).collect();
        assert_eq!(summaries[0].category, ToolCategory::Subagent);
        assert_eq!(summaries[1].category, ToolCategory::Other);
        assert_eq!(summaries[1].description, "");
        assert!(!summaries[0].invoked);
    }
}
