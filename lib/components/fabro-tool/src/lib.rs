#![allow(
    dead_code,
    reason = "Tool DTO fields are consumed by serde and schema generation even when not read \
              directly."
)]

mod common;
mod create;
mod dispatch;
mod events;
pub mod fabro_client;
mod gather;
mod get;
mod interact;
mod manifest;
pub mod mcp_route;
mod pair;
mod project;
mod search;
mod workflow_version;

pub use common::{
    FABRO_PROJECT_GET_TOOL_NAME, FABRO_PROJECT_LIST_TOOL_NAME, FABRO_PROJECT_RUN_CREATE_TOOL_NAME,
    FABRO_RUN_CREATE_TOOL_NAME, FABRO_RUN_EVENTS_TOOL_NAME, FABRO_RUN_GATHER_TOOL_NAME,
    FABRO_RUN_GET_TOOL_NAME, FABRO_RUN_INTERACT_TOOL_NAME, FABRO_RUN_PAIR_TOOL_NAME,
    FABRO_RUN_SEARCH_TOOL_NAME, FABRO_WORKFLOW_VERSION_CREATE_TOOL_NAME, FabroToolBackend,
    RunSummaryResult, ToolDefinition, ToolError, ToolResult, tool_definitions,
};
pub use create::{
    CreateRunOptions, CreateRunSpec, CreateRunsResult, CreatedRunResult, FabroRunCreateParams,
    create_runs, create_runs_text, create_runs_with_options,
};
pub use dispatch::{
    CallError, CallPolicy, MCP_SERVER_NAME, PROJECT_TOOL_NAMES, PreparedCall, READ_ONLY_TOOL_NAMES,
    ToolOutput, ToolSet, call_tool, run_mcp_path,
};
pub use events::{
    FabroRunEventsParams, RunEventResult, RunEventsAction, RunEventsResult, ValidatedRunEvents,
    run_events, run_events_text,
};
pub use gather::{
    FabroRunGatherParams, GatherRunsResult, ValidatedGatherRuns, gather_runs, gather_runs_text,
};
pub use get::{FabroRunGetParams, RunGetResult, ValidatedRunGet, run_get, run_get_text};
pub use interact::{
    AnswerValue, FabroRunInteractParams, InteractRunResult, RunInteractAction,
    ValidatedInteractAction, ValidatedInteractRun, interact_run, interact_run_text,
};
pub use manifest::json_to_toml_value;
pub use pair::{
    FabroRunPairParams, PairRunResult, RunPairAction, ValidatedPairAction, ValidatedPairRun,
    pair_run, pair_run_text,
};
pub use project::{
    FabroProjectGetParams, FabroProjectListParams, FabroProjectRunCreateParams, ProjectGetResult,
    ProjectListResult, ProjectRef, ProjectRunCreateResult, ValidatedProjectGet,
    ValidatedProjectList, ValidatedProjectRunCreate, create_project_run, create_project_run_text,
    get_project, get_project_text, list_projects, list_projects_text,
};
pub use search::{
    FabroRunSearchParams, SearchRunSummaryResult, SearchRunsResult, ValidatedSearchRuns,
    search_runs, search_runs_text,
};
pub use workflow_version::{
    FabroWorkflowVersionCreateParams, ValidatedWorkflowVersionCreate, WorkflowVersionPackager,
    create_workflow_version, workflow_version_create_text,
};
