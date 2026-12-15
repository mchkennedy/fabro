//! One dispatcher for every transport that serves the run tools.
//!
//! The tools' names, descriptions and schemas are the catalog
//! ([`crate::tool_definitions`]); their behaviour is the functions this crate
//! exports. A transport (the native Pebble tools, the stdio MCP server, the
//! server's HTTP MCP endpoint) names a [`ToolSet`] and [`CallPolicy`], parses
//! a call with [`PreparedCall::parse`] and runs it with
//! [`PreparedCall::run`], then renders the [`ToolOutput`] its own way. A
//! transport never lists or calls a tool outside its set.

use std::sync::Arc;

use fabro_types::RunId;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::common::{
    self, FABRO_PROJECT_GET_TOOL_NAME, FABRO_PROJECT_LIST_TOOL_NAME,
    FABRO_PROJECT_RUN_CREATE_TOOL_NAME, FABRO_RUN_CREATE_TOOL_NAME, FABRO_RUN_EVENTS_TOOL_NAME,
    FABRO_RUN_GATHER_TOOL_NAME, FABRO_RUN_GET_TOOL_NAME, FABRO_RUN_INTERACT_TOOL_NAME,
    FABRO_RUN_PAIR_TOOL_NAME, FABRO_RUN_SEARCH_TOOL_NAME, FABRO_WORKFLOW_VERSION_CREATE_TOOL_NAME,
    FabroToolBackend, ToolDefinition, ToolError, ToolResult,
};
use crate::{
    CreateRunOptions, FabroProjectGetParams, FabroProjectListParams, FabroProjectRunCreateParams,
    FabroRunCreateParams, FabroRunEventsParams, FabroRunGatherParams, FabroRunGetParams,
    FabroRunInteractParams, FabroRunPairParams, FabroRunSearchParams,
    FabroWorkflowVersionCreateParams, ValidatedGatherRuns, ValidatedInteractRun, ValidatedPairRun,
    ValidatedProjectGet, ValidatedProjectList, ValidatedProjectRunCreate, ValidatedRunEvents,
    ValidatedRunGet, ValidatedSearchRuns, ValidatedWorkflowVersionCreate,
};

/// The name Fabro's MCP server goes by, wherever an agent is offered it:
/// the `<server>` an agent puts in the run tools' qualified names
/// (`mcp__fabro__fabro_run_get`).
pub const MCP_SERVER_NAME: &str = "fabro";

/// The path of a run's MCP endpoint on the Fabro server.
#[must_use]
pub fn run_mcp_path(run_id: &str) -> String {
    format!("/api/v1/runs/{run_id}/mcp")
}

/// The read-only run tools: what an Ask Fabro session may call.
pub const READ_ONLY_TOOL_NAMES: &[&str] = &[FABRO_RUN_EVENTS_TOOL_NAME, FABRO_RUN_GET_TOOL_NAME];

/// The project tools: a person's coding agent may call them, an in-run agent
/// may not.
pub const PROJECT_TOOL_NAMES: &[&str] = &[
    FABRO_PROJECT_LIST_TOOL_NAME,
    FABRO_PROJECT_GET_TOOL_NAME,
    FABRO_PROJECT_RUN_CREATE_TOOL_NAME,
];

/// Which of the catalog's tools a transport offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolSet {
    /// Every run tool: what in-run agents and the per-run endpoint get.
    All,
    /// [`READ_ONLY_TOOL_NAMES`] only.
    ReadOnly,
    /// Every run tool and the [`PROJECT_TOOL_NAMES`]: the human stdio
    /// server.
    Human,
}

impl ToolSet {
    /// Whether `name` is one of this set's tools.
    #[must_use]
    pub fn contains(self, name: &str) -> bool {
        common::tool_definitions()
            .iter()
            .any(|tool| tool.name == name)
            && match self {
                Self::All => !PROJECT_TOOL_NAMES.contains(&name),
                Self::ReadOnly => READ_ONLY_TOOL_NAMES.contains(&name),
                Self::Human => true,
            }
    }

    /// This set's tools, in catalog order.
    pub fn definitions(self) -> impl Iterator<Item = &'static ToolDefinition> {
        common::tool_definitions()
            .iter()
            .filter(move |tool| self.contains(tool.name))
    }
}

/// What a transport's caller may do beyond the tools' own validation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallPolicy {
    /// The run every created run is parented to (a stage's own run); `None`
    /// for a standalone caller, which must name a target.
    pub forced_parent_id: Option<RunId>,
    /// Whether `fabro_run_interact` may approve or deny: true for a human's
    /// MCP client, false for an agent.
    pub user_actions:     bool,
}

/// Why a call was not run.
#[derive(Debug)]
pub enum CallError {
    /// The transport does not offer a tool of this name.
    UnknownTool(String),
    /// The arguments do not deserialize into the tool's parameters.
    InvalidArguments { tool: String, message: String },
    /// The tool ran, or validated its arguments, and failed.
    Tool(ToolError),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownTool(name) => write!(f, "unknown Fabro run tool `{name}`"),
            Self::InvalidArguments { tool, message } => {
                write!(f, "invalid {tool} arguments: {message}")
            }
            Self::Tool(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for CallError {}

impl From<ToolError> for CallError {
    fn from(error: ToolError) -> Self {
        Self::Tool(error)
    }
}

impl From<CallError> for ToolError {
    fn from(error: CallError) -> Self {
        match error {
            CallError::Tool(error) => error,
            other => Self::message(other.to_string()),
        }
    }
}

/// A tool's result: the one-line summary and the structured value.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolOutput {
    pub summary:    String,
    pub structured: Value,
}

impl ToolOutput {
    fn of<T: Serialize>(summary: String, value: &T) -> ToolResult<Self> {
        let structured = serde_json::to_value(value)
            .map_err(|err| ToolError::message(format!("failed to serialize tool result: {err}")))?;
        Ok(Self {
            summary,
            structured,
        })
    }
}

/// A call whose arguments parsed and validated, ready to run against a
/// backend. Parsing needs no backend, so a transport that connects lazily
/// connects only for a well-formed call.
#[derive(Debug)]
pub struct PreparedCall {
    call:   Call,
    policy: CallPolicy,
}

#[derive(Debug)]
enum Call {
    WorkflowVersionCreate(ValidatedWorkflowVersionCreate),
    RunCreate(FabroRunCreateParams),
    RunSearch(ValidatedSearchRuns),
    RunGet(ValidatedRunGet),
    RunInteract(ValidatedInteractRun),
    RunGather(ValidatedGatherRuns),
    RunEvents(ValidatedRunEvents),
    RunPair(ValidatedPairRun),
    ProjectList(ValidatedProjectList),
    ProjectGet(ValidatedProjectGet),
    ProjectRunCreate(ValidatedProjectRunCreate),
}

impl PreparedCall {
    /// Parse and validate a call of `name` within `tools`.
    pub fn parse(
        tools: ToolSet,
        policy: CallPolicy,
        name: &str,
        arguments: Value,
    ) -> Result<Self, CallError> {
        if !tools.contains(name) {
            return Err(CallError::UnknownTool(name.to_string()));
        }
        let call = match name {
            FABRO_WORKFLOW_VERSION_CREATE_TOOL_NAME => {
                Call::WorkflowVersionCreate(ValidatedWorkflowVersionCreate::try_from(parse::<
                    FabroWorkflowVersionCreateParams,
                >(
                    name, arguments,
                )?)?)
            }
            FABRO_RUN_CREATE_TOOL_NAME => {
                let params = parse::<FabroRunCreateParams>(name, arguments)?;
                params.validate(CreateRunOptions {
                    forced_parent_id: policy.forced_parent_id,
                })?;
                Call::RunCreate(params)
            }
            FABRO_RUN_SEARCH_TOOL_NAME => {
                Call::RunSearch(ValidatedSearchRuns::try_from(
                    parse::<FabroRunSearchParams>(name, arguments)?,
                )?)
            }
            FABRO_RUN_GET_TOOL_NAME => {
                Call::RunGet(ValidatedRunGet::try_from(parse::<FabroRunGetParams>(
                    name, arguments,
                )?)?)
            }
            FABRO_RUN_INTERACT_TOOL_NAME => {
                let validated = ValidatedInteractRun::try_from(parse::<FabroRunInteractParams>(
                    name, arguments,
                )?)?;
                if validated.action.requires_user() && !policy.user_actions {
                    return Err(ToolError::message(
                        "Run approval must be performed by a user through the API, CLI, web UI, or human MCP server.",
                    )
                    .into());
                }
                Call::RunInteract(validated)
            }
            FABRO_RUN_GATHER_TOOL_NAME => {
                Call::RunGather(ValidatedGatherRuns::try_from(
                    parse::<FabroRunGatherParams>(name, arguments)?,
                )?)
            }
            FABRO_RUN_EVENTS_TOOL_NAME => {
                Call::RunEvents(ValidatedRunEvents::try_from(
                    parse::<FabroRunEventsParams>(name, arguments)?,
                )?)
            }
            FABRO_RUN_PAIR_TOOL_NAME => {
                Call::RunPair(ValidatedPairRun::try_from(parse::<FabroRunPairParams>(
                    name, arguments,
                )?)?)
            }
            FABRO_PROJECT_LIST_TOOL_NAME => {
                Call::ProjectList(ValidatedProjectList::try_from(parse::<
                    FabroProjectListParams,
                >(
                    name, arguments
                )?)?)
            }
            FABRO_PROJECT_GET_TOOL_NAME => {
                Call::ProjectGet(ValidatedProjectGet::try_from(parse::<
                    FabroProjectGetParams,
                >(
                    name, arguments
                )?)?)
            }
            FABRO_PROJECT_RUN_CREATE_TOOL_NAME => {
                Call::ProjectRunCreate(ValidatedProjectRunCreate::try_from(parse::<
                    FabroProjectRunCreateParams,
                >(
                    name, arguments
                )?)?)
            }
            other => return Err(CallError::UnknownTool(other.to_string())),
        };
        Ok(Self { call, policy })
    }

    /// Run the call against `backend`.
    pub async fn run(self, backend: Arc<dyn FabroToolBackend>) -> ToolResult<ToolOutput> {
        match self.call {
            Call::WorkflowVersionCreate(source) => {
                let result = crate::create_workflow_version(backend, source).await?;
                ToolOutput::of(crate::workflow_version_create_text(&result), &result)
            }
            Call::RunCreate(params) => {
                let result = crate::create_runs_with_options(backend, params, CreateRunOptions {
                    forced_parent_id: self.policy.forced_parent_id,
                })
                .await?;
                ToolOutput::of(crate::create_runs_text(&result), &result)
            }
            Call::RunSearch(params) => {
                let result = crate::search_runs(backend, params).await?;
                ToolOutput::of(crate::search_runs_text(&result), &result)
            }
            Call::RunGet(params) => {
                let result = crate::run_get(backend, params).await?;
                ToolOutput::of(crate::run_get_text(&result), &result)
            }
            Call::RunInteract(params) => {
                let result = crate::interact_run(backend, params).await?;
                ToolOutput::of(crate::interact_run_text(&result), &result)
            }
            Call::RunGather(params) => {
                let result = crate::gather_runs(backend, params).await?;
                ToolOutput::of(crate::gather_runs_text(&result), &result)
            }
            Call::RunEvents(params) => {
                let result = crate::run_events(backend, params).await?;
                ToolOutput::of(crate::run_events_text(&result), &result)
            }
            Call::RunPair(params) => {
                let result = crate::pair_run(backend, params).await?;
                ToolOutput::of(crate::pair_run_text(&result), &result)
            }
            Call::ProjectList(params) => {
                let result = crate::list_projects(backend, params).await?;
                ToolOutput::of(crate::list_projects_text(&result), &result)
            }
            Call::ProjectGet(params) => {
                let result = crate::get_project(backend, params).await?;
                ToolOutput::of(crate::get_project_text(&result), &result)
            }
            Call::ProjectRunCreate(params) => {
                let result = crate::create_project_run(backend, params).await?;
                ToolOutput::of(crate::create_project_run_text(&result), &result)
            }
        }
    }
}

/// Parse, validate and run one call: [`PreparedCall::parse`] then
/// [`PreparedCall::run`].
pub async fn call_tool(
    tools: ToolSet,
    policy: CallPolicy,
    name: &str,
    arguments: Value,
    backend: Arc<dyn FabroToolBackend>,
) -> Result<ToolOutput, CallError> {
    Ok(PreparedCall::parse(tools, policy, name, arguments)?
        .run(backend)
        .await?)
}

fn parse<T: DeserializeOwned>(name: &str, arguments: Value) -> Result<T, CallError> {
    serde_json::from_value(arguments).map_err(|err| CallError::InvalidArguments {
        tool:    name.to_string(),
        message: err.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_read_only_set_is_exactly_the_two_inspection_tools() {
        let names: Vec<_> = ToolSet::ReadOnly.definitions().map(|t| t.name).collect();
        assert_eq!(names, vec![
            FABRO_RUN_GET_TOOL_NAME,
            FABRO_RUN_EVENTS_TOOL_NAME
        ]);
        assert_eq!(
            ToolSet::All.definitions().count(),
            common::tool_definitions().len() - PROJECT_TOOL_NAMES.len()
        );
        assert_eq!(
            ToolSet::Human.definitions().count(),
            common::tool_definitions().len()
        );
        assert!(!ToolSet::ReadOnly.contains(FABRO_RUN_INTERACT_TOOL_NAME));
        assert!(!ToolSet::All.contains("not_a_tool"));
    }

    #[test]
    fn a_tool_outside_the_set_is_refused_before_its_arguments_are_read() {
        let error = PreparedCall::parse(
            ToolSet::ReadOnly,
            CallPolicy::default(),
            FABRO_RUN_INTERACT_TOOL_NAME,
            Value::Null,
        )
        .unwrap_err();
        assert!(
            matches!(error, CallError::UnknownTool(name) if name == FABRO_RUN_INTERACT_TOOL_NAME)
        );
    }

    #[test]
    fn project_tools_reach_people_but_not_in_run_agents() {
        for name in PROJECT_TOOL_NAMES {
            assert!(ToolSet::Human.contains(name), "{name}");
            assert!(!ToolSet::All.contains(name), "{name}");
            assert!(!ToolSet::ReadOnly.contains(name), "{name}");
        }
        let error = PreparedCall::parse(
            ToolSet::All,
            CallPolicy::default(),
            FABRO_PROJECT_LIST_TOOL_NAME,
            serde_json::json!({}),
        )
        .unwrap_err();
        assert!(matches!(error, CallError::UnknownTool(_)));
        let call = PreparedCall::parse(
            ToolSet::Human,
            CallPolicy::default(),
            FABRO_PROJECT_GET_TOOL_NAME,
            serde_json::json!({ "project": "acme/web-app" }),
        )
        .unwrap();
        assert!(matches!(call.call, Call::ProjectGet(_)));
    }

    #[test]
    fn approval_needs_a_policy_that_allows_user_actions() {
        let args = serde_json::json!({ "action": "approve", "run_id": RunId::new().to_string() });
        let error = PreparedCall::parse(
            ToolSet::All,
            CallPolicy::default(),
            FABRO_RUN_INTERACT_TOOL_NAME,
            args.clone(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("must be performed by a user"));
        let call = PreparedCall::parse(
            ToolSet::All,
            CallPolicy {
                forced_parent_id: None,
                user_actions:     true,
            },
            FABRO_RUN_INTERACT_TOOL_NAME,
            args,
        )
        .unwrap();
        assert!(matches!(call.call, Call::RunInteract(_)));
    }
}
