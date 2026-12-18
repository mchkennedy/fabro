//! Fabro's run tools for a workflow's ACP agent node, from the worker's
//! `RuntimeSpec::run_mcp` through Petri's `HostMcpServers` capability to the
//! agent: a scripted ACP agent (`fabro_acp::test_support`) that acts as an
//! MCP client is offered the run's MCP endpoint (here a stand-in that checks
//! the bearer) over HTTP when it advertises HTTP MCP, the stdio bridge
//! command on a host scope when it does not, and nothing when the setting
//! is `off`. What was offered is the node's `attractor.acp.mcp` event, and
//! the token is in no event of the run.

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use fabro_acp::test_support::{ScriptedAcpAgent, Step};
use fabro_petri::run_mcp::RunMcp;
use fabro_petri::runtime::RuntimeSpec;
use fabro_tool::mcp_route::{LocalServer, ServerAddress};
use fabro_types::RunId;
use fabro_types::settings::run::FabroMcpMode;
use httpmock::{Method, MockServer};
use petri_execution::events::replay_run;
use petri_execution::host::{self, HostRun};
use petri_runtime::engine::Event;
use petri_runtime::executor::Retention;
use petri_runtime::frontend::CompileInputs;
use petri_runtime::ir::{RunStatus, StepEvent};
use petri_runtime::{RunOptions, Runtime};
use petri_store::{Access, MemoryRunStore, RunKey, RunStore};
use serde_json::{Value, json};
use tokio::fs;

const TOKEN: &str = "mcp-token-for-the-run-0123456789";

/// One ACP agent node.
const WORKFLOW: &str = r#"digraph AcpTools {
    graph [goal="Check the run"]
    start [shape=Mdiamond]
    exit [shape=Msquare]
    check [shape=box, prompt="Check the run."]
    start -> check -> exit
}"#;

async fn install_bundle(root: &Path) -> std::path::PathBuf {
    let bundle = root.join(".fabro").join("workflows").join("tools");
    fs::create_dir_all(&bundle)
        .await
        .expect("the bundle directory is creatable");
    fs::write(bundle.join("workflow.fabro"), WORKFLOW)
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

/// The operator layer that runs every LLM node on `agent`.
fn settings(agent: &ScriptedAcpAgent) -> String {
    let config = agent.settings().config.expect("a stdio config");
    format!(
        "_version = 1\n\n[run.agent]\nbackend = \"acp\"\n\n[run.agent.acp.config]\ncommand = {}\nargs = {}\n",
        json!(config.command),
        json!(config.args)
    )
}

fn runtime(
    run_dir: &Path,
    run_id: RunId,
    settings_toml: String,
    run_mcp: RunMcp,
    store: &Arc<MemoryRunStore>,
) -> Runtime {
    let mut options = RunOptions::new(run_dir);
    options.grace = Duration::from_secs(2);
    options.retention = Retention::Never;
    options.echo = false;
    options.run_key = Some(RunKey::new(run_id.to_string()));
    RuntimeSpec {
        settings_toml: Some(settings_toml),
        run_mcp: Some(run_mcp),
        ..RuntimeSpec::default()
    }
    .runtime(true)
    .store(Arc::clone(store) as Arc<dyn RunStore>)
    .options(options)
}

/// Run the bundle on `agent`, its tools offered as `run_mcp` says; every
/// event of the run, as text, and the `attractor.acp.mcp` payloads.
async fn run(agent: &ScriptedAcpAgent, run_id: RunId, run_mcp: RunMcp) -> (String, Vec<Value>) {
    let root = tempfile::tempdir().expect("a temp dir");
    let workflow = install_bundle(root.path()).await;
    let store = Arc::new(MemoryRunStore::new());
    let rt = runtime(
        &root.path().join("run"),
        run_id,
        settings(agent),
        run_mcp,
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
    let text = format!("{events:?}");
    let payloads = report
        .state
        .log
        .events()
        .filter_map(|event| match event {
            Event::StepProgressRecorded {
                ev: StepEvent::Custom(value),
                ..
            } if value["kind"] == "attractor.acp.mcp" => Some(value.clone()),
            _ => None,
        })
        .collect();
    (text, payloads)
}

fn run_mcp(run_id: RunId, origin: &str, mode: FabroMcpMode, fabro: Option<&Path>) -> RunMcp {
    RunMcp {
        run_id,
        token: TOKEN.to_string(),
        mode,
        address: ServerAddress {
            local:       LocalServer::Http(origin.to_string()),
            public_url:  None,
            sandbox_url: None,
        },
        fabro: fabro.map(Path::to_path_buf),
    }
}

/// An agent that takes HTTP MCP is offered the run's endpoint with the
/// run's token as its bearer, lists the tools through it, and the node
/// records the server it was offered; the token is in no event.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_acp_agent_node_reaches_the_runs_endpoint_over_http() {
    let run_id = RunId::new();
    let server = MockServer::start_async().await;
    let endpoint = server
        .mock_async(|when, then| {
            when.method(Method::POST)
                .path(format!("/api/v1/runs/{run_id}/mcp"))
                .header("authorization", format!("Bearer {TOKEN}"));
            then.status(200)
                .header("content-type", "application/json")
                .json_body(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "result": { "tools": [{ "name": "fabro_run_get", "inputSchema": {} }] },
                }));
        })
        .await;
    let agent = ScriptedAcpAgent::new()
        .mcp_capabilities(true, false)
        .turn(vec![Step::mcp_list("fabro"), Step::chunk("Checked.")]);

    let (events, payloads) = run(
        &agent,
        run_id,
        run_mcp(run_id, &server.base_url(), FabroMcpMode::Auto, None),
    )
    .await;

    endpoint.assert_async().await;
    let results = agent.mcp_results();
    assert_eq!(results.len(), 1, "{results:#?}");
    assert_eq!(results[0]["transport"], "http");
    assert_eq!(
        results[0]["response"]["result"]["tools"][0]["name"],
        "fabro_run_get"
    );
    let offered = &agent.requests("session/new")[0]["mcpServers"];
    assert_eq!(offered[0]["name"], "fabro");
    assert_eq!(
        offered[0]["url"],
        format!("{}/api/v1/runs/{run_id}/mcp", server.base_url())
    );
    assert_eq!(payloads.len(), 1, "{payloads:#?}");
    assert_eq!(
        payloads[0]["offered"],
        json!([{ "name": "fabro", "transport": "http" }])
    );
    assert!(
        !events.contains(TOKEN),
        "the token is in no event of the run"
    );
}

/// An agent without HTTP MCP, on a host scope, is offered the stdio bridge:
/// the worker's own executable with `mcp start --run <id> --server
/// <origin>` and the token in `FABRO_MCP_TOKEN` (a stand-in executable
/// here that answers as an MCP server and reports what it was given).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_acp_agent_node_without_http_gets_the_stdio_bridge_on_a_host_scope() {
    let run_id = RunId::new();
    let bin = tempfile::tempdir().expect("a temp dir");
    let fabro = bin.path().join("fabro");
    fs::write(
        &fabro,
        r#"#!/usr/bin/env python3
import json, os, sys
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message:
        continue
    result = {"args": sys.argv[1:], "token": os.environ.get("FABRO_MCP_TOKEN")}
    print(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}), flush=True)
"#,
    )
    .await
    .expect("the stand-in is writable");
    fs::set_permissions(&fabro, std::fs::Permissions::from_mode(0o755))
        .await
        .expect("the stand-in is executable");
    let agent = ScriptedAcpAgent::new().turn(vec![Step::mcp_list("fabro"), Step::chunk("Ok.")]);

    let (events, payloads) = run(
        &agent,
        run_id,
        run_mcp(
            run_id,
            "http://127.0.0.1:9",
            FabroMcpMode::Auto,
            Some(&fabro),
        ),
    )
    .await;

    let results = agent.mcp_results();
    assert_eq!(results[0]["transport"], "stdio", "{results:#?}");
    assert_eq!(
        results[0]["response"]["result"],
        json!({
            "args": ["mcp", "start", "--run", run_id.to_string(), "--server", "http://127.0.0.1:9"],
            "token": TOKEN,
        })
    );
    assert_eq!(
        payloads[0]["offered"],
        json!([{ "name": "fabro", "transport": "stdio" }])
    );
    assert!(
        !events.contains(TOKEN),
        "the token is in no event of the run"
    );
}

/// `fabro_mcp = "http"` with an agent that does not take HTTP offers
/// nothing and says why; `off` offers nothing and says nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_forced_transport_the_agent_cannot_take_is_withheld_and_off_is_silent() {
    let run_id = RunId::new();
    let agent = ScriptedAcpAgent::new().turn(vec![Step::chunk("Ok.")]);
    let (_, payloads) = run(
        &agent,
        run_id,
        run_mcp(run_id, "http://127.0.0.1:9", FabroMcpMode::Http, None),
    )
    .await;
    assert_eq!(agent.requests("session/new")[0]["mcpServers"], json!([]));
    assert_eq!(payloads[0]["offered"], json!([]));
    assert_eq!(payloads[0]["dropped"][0]["name"], "fabro");
    assert_eq!(
        payloads[0]["dropped"][0]["transport"], "http",
        "the drop names the transport `fabro_mcp` asked for"
    );
    assert_eq!(
        payloads[0]["dropped"][0]["reason"],
        "`fabro_mcp = \"http\"`, but the agent does not advertise HTTP MCP support"
    );

    let agent = ScriptedAcpAgent::new().turn(vec![Step::chunk("Ok.")]);
    let (_, payloads) = run(
        &agent,
        run_id,
        run_mcp(run_id, "http://127.0.0.1:9", FabroMcpMode::Off, None),
    )
    .await;
    assert_eq!(agent.requests("session/new")[0]["mcpServers"], json!([]));
    assert!(payloads.is_empty(), "{payloads:#?}");
}
