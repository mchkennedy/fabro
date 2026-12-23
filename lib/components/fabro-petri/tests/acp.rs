//! Prompt stages on an ACP agent, from Petri's real steps to the projected
//! stage: a prompt node and a prompted fan-in run on a scripted ACP agent
//! (`testdata/scripted_acp_agent.py`), named by the graph's attributes, by
//! the stages' own, and by the operator's settings layer alone (`[run.agent]
//! backend` and `[run.agent.acp]`). No model client is configured, so a stage
//! that fell back to the API would fail. Each projected stage keeps the agent's
//! response and usage under the ACP identity.
//!
//! Built-in Host scopes run in process without a plugin executable.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use fabro_petri::projection::{Item, RunView};
use fabro_petri::runtime::RuntimeSpec;
use fabro_store::platform_records::{PlatformRecord, RunCreatedRecord, StoredPlatformRecord};
use fabro_types::{
    ModelRef, RunId, StageId, StageModelUsage, StageProjection, test_support as types_support,
};
use lithos_llm::types::{Cost, CostSource};
use petri_execution::events::replay_run;
use petri_execution::host::{self, HostRun};
use petri_runtime::executor::Retention;
use petri_runtime::frontend::CompileInputs;
use petri_runtime::ir::RunStatus;
use petri_runtime::{RunOptions, Runtime};
use petri_store::{Access, MemoryRunStore, RunKey, RunStore};
use serde_json::json;
use tokio::fs;

/// What the agent answers, by a phrase of the prompt.
fn replies() -> String {
    json!({
        "did not satisfy the output contract": "{\"verdict\": \"pass\"}",
        "Plan the work": "Two parts: left and right.",
        "Combine the results": "Both parts are done.",
        "Review the result": "Looks fine to me.",
    })
    .to_string()
}

fn agent_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testdata/scripted_acp_agent.py")
}

/// A prompt node, a fork over two commands, and a prompted fan-in; `graph`
/// is the graph's extra attributes and `node` the two prompt stages'.
fn workflow(graph: &str, node: &str) -> String {
    format!(
        r#"digraph AcpPrompts {{
    graph [goal="Plan and combine", default_max_retries=0{graph}]
    start [shape=Mdiamond]
    exit [shape=Msquare]
    plan [shape=tab, prompt="Plan the work."{node}]
    fork [shape=component]
    left [shape=parallelogram, script="echo left"]
    right [shape=parallelogram, script="echo right"]
    merge [shape=tripleoctagon, prompt="Combine the results."{node}]
    review [shape=box, prompt="Review the result.", output_schema="{{\"type\":\"object\",\"required\":[\"verdict\"]}}"{node}]
    start -> plan -> fork
    fork -> left
    fork -> right
    left -> merge
    right -> merge
    merge -> review -> exit
}}"#
    )
}

async fn install_bundle(root: &Path, graph: &str, node: &str) -> PathBuf {
    let bundle = root.join(".fabro").join("workflows").join("acp");
    fs::create_dir_all(&bundle)
        .await
        .expect("the bundle directory is creatable");
    fs::write(bundle.join("workflow.fabro"), workflow(graph, node))
        .await
        .expect("the workflow is writable");
    fs::write(
        bundle.join("workflow.toml"),
        "_version = 1\n\n[workflow]\ngraph = \"workflow.fabro\"\n",
    )
    .await
    .expect("the settings are writable");
    bundle.join("workflow.fabro")
}

fn runtime(
    run_dir: &Path,
    run_id: &str,
    settings_toml: Option<String>,
    acp_agent_catalog_toml: Option<String>,
    store: &Arc<MemoryRunStore>,
) -> Runtime {
    let mut options = RunOptions::new(run_dir);
    options.grace = Duration::from_secs(2);
    options.retention = Retention::Never;
    options.echo = false;
    options.run_key = Some(RunKey::new(run_id));
    RuntimeSpec {
        settings_toml,
        acp_agent_catalog_toml,
        ..RuntimeSpec::default()
    }
    .runtime(true)
    .store(Arc::clone(store) as Arc<dyn RunStore>)
    .options(options)
}

/// Run the bundle to its end and fold its record as the projector does:
/// the run's `run.created` record first, then Petri's events in order.
async fn run_and_project(
    graph: &str,
    node: &str,
    settings_toml: Option<String>,
) -> Vec<StageProjection> {
    run_and_project_with_catalog(graph, node, settings_toml, None).await
}

/// [`run_and_project`], with the server's ACP agent catalog bound.
async fn run_and_project_with_catalog(
    graph: &str,
    node: &str,
    settings_toml: Option<String>,
    acp_agent_catalog_toml: Option<String>,
) -> Vec<StageProjection> {
    let root = tempfile::tempdir().expect("a temp dir");
    let workflow = install_bundle(root.path(), graph, node).await;
    let run_id = RunId::new();
    let store = Arc::new(MemoryRunStore::new());
    let rt = runtime(
        &root.path().join("run"),
        &run_id.to_string(),
        settings_toml,
        acp_agent_catalog_toml,
        &store,
    );
    let lowered = rt
        .check(&workflow, None, None, &CompileInputs::new())
        .expect("the workflow file loads");
    let graph = lowered
        .graph
        .unwrap_or_else(|| panic!("the workflow lowers: {:?}", lowered.diagnostics));
    let report = host::run_configured(&rt, HostRun::new(graph), |_, _| {})
        .await
        .expect("the run completes");
    assert_eq!(
        report.status,
        RunStatus::Success,
        "errors: {:?}",
        report.state.errors()
    );

    let logs = store
        .open(&RunKey::new(run_id.to_string()), Access::Read)
        .await
        .expect("the run opens");
    let events = replay_run(&*logs).await.expect("the record replays");
    let mut spec = types_support::test_run_spec();
    spec.run_id = run_id;
    let created = StoredPlatformRecord {
        seq:         1,
        recorded_at: 0,
        record:      PlatformRecord::RunCreated(RunCreatedRecord {
            spec,
            title: Some("Plan and combine".to_string()),
            parent_id: None,
            retried_from: None,
            web_url: None,
        }),
        position:    None,
    };
    let mut view = RunView::new();
    view.fold(&Item::Platform(&created), 1);
    for (index, event) in events.iter().enumerate() {
        view.fold(&Item::Petri(event), index as u64 + 2);
    }
    let projection = view.projection().expect("the run has a projection");
    ["plan", "merge", "review"]
        .into_iter()
        .map(|node| {
            projection
                .stage(&StageId::new(node, 1))
                .unwrap_or_else(|| panic!("the `{node}` stage is projected"))
                .clone()
        })
        .collect()
}

fn assert_on_acp(stages: &[StageProjection]) {
    let (prompts, agent) = stages.split_at(2);
    let responses: Vec<_> = prompts
        .iter()
        .map(|stage| stage.response.as_deref())
        .collect();
    assert_eq!(responses, [
        Some("Two parts: left and right."),
        Some("Both parts are done."),
    ]);
    // The agent stage on ACP: its first answer broke the output contract and
    // was repaired in the same session, so the session's usage is two
    // turns', under the ACP identity with no agent named.
    let review = &agent[0];
    let used = review.provider_used.as_ref().expect("the ACP identity");
    assert_eq!(used.mode, StageModelUsage::MODE_ACP, "{used:?}");
    assert_eq!(used.provider.as_deref(), Some("acp"), "{used:?}");
    assert_eq!(review.usage.tokens.input, 20, "{:?}", review.usage);
    assert_eq!(review.usage.tokens.output, 10, "{:?}", review.usage);
    assert_eq!(
        review.model,
        Some(ModelRef::acp("python3")),
        "its usage goes under the agent's program: {used:?}"
    );
    for stage in prompts {
        let used = stage.provider_used.as_ref().expect("the ACP identity");
        assert_eq!(used.mode, StageModelUsage::MODE_ACP, "{used:?}");
        assert_eq!(used.provider.as_deref(), Some("acp"), "{used:?}");
        assert_eq!(
            used.model.as_deref(),
            Some("python3"),
            "the agent's program"
        );
        assert_eq!(stage.usage.tokens.input, 10, "{:?}", stage.usage);
        assert_eq!(stage.usage.tokens.output, 5, "{:?}", stage.usage);
        assert_eq!(
            stage.model,
            Some(ModelRef::acp("python3")),
            "an ACP stage's usage goes under its agent's program"
        );
    }
}

#[tokio::test]
async fn prompt_stages_named_onto_acp_by_the_graph_project_the_agents_answers() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let replies_file = dir.path().join("replies.json");
    fs::write(&replies_file, replies())
        .await
        .expect("the replies are writable");
    let command = format!(
        "python3 {} {}",
        agent_script().display(),
        replies_file.display()
    );
    let stages = run_and_project(
        &format!(r#", backend="acp", acp.command="{command}""#),
        "",
        None,
    )
    .await;
    assert_on_acp(&stages);

    // The same on the two stages' own attributes.
    let stages = run_and_project(
        "",
        &format!(r#", backend="acp", acp.command="{command}""#),
        None,
    )
    .await;
    assert_on_acp(&stages);
}

#[tokio::test]
async fn prompt_stages_on_the_settings_default_backend_project_the_agents_answers() {
    // JSON string literals are TOML basic strings.
    let quote = |text: &str| serde_json::to_string(text).expect("a string serializes");
    let settings = format!(
        "_version = 1\n\n[run.agent]\nbackend = \"acp\"\n\n[run.agent.acp.config]\n\
         command = \"python3\"\nargs = [{script}]\nenv = {{ ACP_REPLIES = {replies} }}\n",
        script = quote(&agent_script().display().to_string()),
        replies = quote(&replies()),
    );

    let stages = run_and_project("", "", Some(settings)).await;
    assert_on_acp(&stages);
}

/// An agent stage on ACP projects its session the way a Pebble stage
/// does: the tool it called, the file the call read (its input arriving on
/// an update after the call was created empty), the agent's commands as
/// skills, the context window its `usage_update` reported, and the model
/// that report names in place of the agent's program.
#[tokio::test]
async fn an_acp_agent_stage_projects_its_session_like_a_pebble_stage() {
    let quote = |text: &str| serde_json::to_string(text).expect("a string serializes");
    let settings = format!(
        "_version = 1\n\n[run.agent]\nbackend = \"acp\"\n\n[run.agent.acp.config]\n\
         command = \"python3\"\nargs = [{script}]\n\
         env = {{ ACP_REPLIES = {replies}, ACP_TELEMETRY = \"1\" }}\n",
        script = quote(&agent_script().display().to_string()),
        replies = quote(&replies()),
    );

    let stages = run_and_project("", "", Some(settings)).await;
    for stage in &stages {
        let agent = stage.agent.as_ref().expect("the agent projection");
        let tools: Vec<_> = stage
            .agent_tools
            .iter()
            .map(|tool| (tool.name.as_str(), tool.invoked))
            .collect();
        assert_eq!(tools, [("Read", true)], "{:?}", stage.agent_tools);
        assert_eq!(agent.totals.files_touched, ["/workspace/README.md"]);
        assert_eq!(agent.tools["Read"].open, 0, "the call was retired");
        let skills: Vec<_> = agent
            .skills
            .available
            .iter()
            .map(|skill| skill.name.as_str())
            .collect();
        assert_eq!(skills, ["review"]);
        let window = agent
            .totals
            .context_window
            .as_ref()
            .expect("the reported context window");
        assert_eq!(window.context_window_tokens, 200_000);
        assert_eq!(window.model, "claude-sonnet-5-5");
        let used = stage.provider_used.as_ref().expect("the ACP identity");
        assert_eq!(used.mode, StageModelUsage::MODE_ACP, "{used:?}");
        assert_eq!(used.model.as_deref(), Some("claude-sonnet-5-5"), "{used:?}");
        assert!(stage.tool_batch.is_none() && stage.acp_started_at.is_none());
    }
    // The agent stage's two turns (the answer, then its repair) each
    // called the tool.
    let review = &stages[2];
    let agent = review.agent.as_ref().expect("the agent projection");
    assert_eq!(agent.tools["Read"].calls, 2);
    assert!(review.timing.is_some(), "the finished stage's timing");
}

/// An agent that reports its session's cost on `usage_update`: the finished
/// agent stage's usage carries that cost as the agent reported it, under its
/// ACP identity, beside the tokens its turns reported.
#[tokio::test]
async fn an_acp_agent_stage_keeps_the_cost_its_agent_reported() {
    let quote = |text: &str| serde_json::to_string(text).expect("a string serializes");
    let settings = format!(
        "_version = 1\n\n[run.agent]\nbackend = \"acp\"\n\n[run.agent.acp.config]\n\
         command = \"python3\"\nargs = [{script}]\n\
         env = {{ ACP_REPLIES = {replies}, ACP_COST = \"0.125\" }}\n",
        script = quote(&agent_script().display().to_string()),
        replies = quote(&replies()),
    );

    let stages = run_and_project("", "", Some(settings)).await;
    // The agent stage's two turns (the answer, then its repair): the cost
    // is the session's cumulative figure after the second.
    let review = &stages[2];
    assert_eq!(
        review.usage.cost,
        Some(Cost {
            usd_micros: 250_000,
            source:     CostSource::Provider,
        }),
        "{:?}",
        review.usage
    );
    assert_eq!(review.usage.tokens.input, 20, "{:?}", review.usage);
    assert_eq!(review.model, Some(ModelRef::acp("python3")));
}

/// A catalog agent named by `id`, with the catalog's default model and
/// effort: every stage asks the agent for them, and each projected stage
/// names the model and effort the agent then reports. A stage's own
/// `model` wins over the catalog's default, matched by the agent's name
/// for it.
#[tokio::test]
async fn stages_on_a_catalog_agent_run_on_the_model_and_effort_they_select() {
    let quote = |text: &str| serde_json::to_string(text).expect("a string serializes");
    let settings =
        "_version = 1\n\n[run.agent]\nbackend = \"acp\"\n\n[run.agent.acp]\nid = \"scripted\"\n"
            .to_string();
    let catalog = format!(
        "[agents.scripted]\nmodel = \"opus\"\nreasoning_effort = \"high\"\n\n\
         [agents.scripted.config]\ncommand = \"python3\"\nargs = [{script}]\n\
         env = {{ ACP_REPLIES = {replies}, ACP_MODELS = {models} }}\n",
        script = quote(&agent_script().display().to_string()),
        replies = quote(&replies()),
        models = quote(r#"[["sonnet", "Sonnet 5.5"], ["opus", "Opus 5.5"]]"#),
    );
    let model_of = |stage: &StageProjection| {
        let used = stage.provider_used.clone().expect("the ACP identity");
        assert_eq!(used.mode, StageModelUsage::MODE_ACP, "{used:?}");
        (
            used.model,
            used.reasoning_effort.map(|effort| effort.to_string()),
        )
    };

    let stages =
        run_and_project_with_catalog("", "", Some(settings.clone()), Some(catalog.clone())).await;
    for stage in &stages {
        assert_eq!(
            model_of(stage),
            (Some("opus".to_string()), Some("high".to_string())),
            "the catalog agent's defaults"
        );
    }

    let stages = run_and_project_with_catalog(
        "",
        r#", model="Sonnet 5.5", reasoning_effort="low""#,
        Some(settings),
        Some(catalog),
    )
    .await;
    for stage in &stages {
        assert_eq!(
            model_of(stage),
            (Some("sonnet".to_string()), Some("low".to_string())),
            "the node's own values"
        );
    }
}
