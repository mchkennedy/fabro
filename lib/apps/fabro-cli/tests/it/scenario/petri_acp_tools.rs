//! Fabro's run tools reach a workflow's ACP agent end to end over stdio: a
//! scripted ACP agent that takes no HTTP MCP runs an agent stage of a local
//! Petri run, the worker offers it `fabro mcp start --run <id>` (the
//! worker's own executable, a real subprocess), and the agent lists and
//! calls the run tools through that bridge against the server's real
//! `/api/v1/runs/<id>/mcp` endpoint.

use fabro_acp::test_support::{ScriptedAcpAgent, Step};
use serde_json::json;

use super::petri::{RunningServer, run_detached, wait_for_status};

#[expect(
    clippy::disallowed_methods,
    reason = "the scenario stages its workspace with sync std::fs"
)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_acp_agent_reaches_the_run_tools_through_the_real_stdio_bridge() {
    let context = fabro_test::test_context!();
    let server = RunningServer::start().await;
    // Every prompt the agent gets runs the same steps: a tool-free turn
    // (a run title) finds no `fabro` server and moves on.
    let agent = ScriptedAcpAgent::new().turn(vec![
        Step::mcp_list("fabro"),
        Step::mcp_call("fabro", "fabro_run_search", &json!({})),
        Step::chunk("Searched."),
    ]);
    let config = agent.settings().config.expect("a stdio config");
    let quoted = |text: &str| serde_json::to_string(text).expect("a string quotes");
    let args = config
        .args
        .iter()
        .map(|arg| quoted(arg))
        .collect::<Vec<_>>()
        .join(", ");

    let workspace = context.temp_dir.join("acp-tools-workspace");
    std::fs::create_dir_all(&workspace).expect("the workspace creates");
    std::fs::write(
        workspace.join("workflow.fabro"),
        "digraph Tools {\n  graph [goal=\"Use the run tools\", default_max_retries=0]\n  \
         start [shape=Mdiamond]\n  exit [shape=Msquare]\n  work [shape=box, prompt=\"Search \
         the runs.\", max_retries=0]\n  start -> work -> exit\n}\n",
    )
    .expect("the workflow writes");
    std::fs::write(
        workspace.join("workflow.toml"),
        format!(
            "_version = 1\n\n[workflow]\ngraph = \"workflow.fabro\"\n\n[run]\ngoal = \"Use the \
             run tools\"\n\n[run.agent]\nbackend = \"acp\"\nfabro_tools = true\n\n\
             [run.agent.acp]\nfabro_mcp = \"stdio\"\nconfig = {{ command = {}, args = [{args}] \
             }}\n",
            quoted(&config.command)
        ),
    )
    .expect("the settings write");

    let run_id = run_detached(&context, &server, &workspace);
    let status = wait_for_status(&server, &run_id, &["succeeded", "failed"]).await;
    assert_eq!(status, "succeeded", "{}", server.stderr_text());

    let offered: Vec<_> = agent
        .requests("session/new")
        .iter()
        .flat_map(|params| params["mcpServers"].as_array().cloned().unwrap_or_default())
        .filter(|server| server["name"] == "fabro")
        .collect();
    assert!(!offered.is_empty(), "the stage was offered the run tools");
    let bridge = &offered[0];
    assert_eq!(bridge["args"][0], "mcp", "{bridge}");
    assert_eq!(bridge["args"][3], run_id, "{bridge}");

    let results: Vec<_> = agent
        .mcp_results()
        .into_iter()
        .filter(|result| result["transport"] == "stdio")
        .collect();
    assert_eq!(results.len(), 2, "{results:#?}");
    let listed = results[0]["response"]["result"]["tools"]
        .as_array()
        .expect("the bridge lists the tools");
    assert!(
        listed.iter().any(|tool| tool["name"] == "fabro_run_search"),
        "{listed:?}"
    );
    let search = &results[1]["response"]["result"];
    assert_eq!(search["isError"], false, "{}", results[1]);
}
