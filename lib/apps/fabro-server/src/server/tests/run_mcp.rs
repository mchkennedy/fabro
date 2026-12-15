//! The run's MCP endpoint: who reaches it, which tools each token lists,
//! and that a call runs through the same tools the stdio server and the
//! native agent run.

use fabro_config::daemon::ServerDaemon;
use fabro_config::storage::Storage;

use super::*;
use crate::worker_token::{
    self, MCP_RUN_INSPECT_SCOPE, McpGrant, WORKER_TOKEN_ISSUER, WorkerTokenClaims,
};

/// A state with its own storage, so the server record the endpoint reads
/// its own address from belongs to this test alone.
fn isolated_jwt_state() -> (Arc<AppState>, PathBuf) {
    let storage_dir = std::env::temp_dir().join(format!("fabro-mcp-test-{}", Ulid::new()));
    std::fs::create_dir_all(&storage_dir).expect("test storage dir should be creatable");
    let source = format!(
        r#"
_version = 1

[server.storage]
root = "{}"

[server.auth]
methods = ["dev-token"]
"#,
        storage_dir.display()
    );
    let state = test_app_state_with_session_key(
        server_settings_from_toml(&source),
        RunLayer::default(),
        Some(TEST_SESSION_SECRET),
    );
    (state, storage_dir)
}

/// The router over `state`, served on a loopback port and recorded as this
/// server's address, so the endpoint's calls reach the API through it.
async fn served(state: &Arc<AppState>, storage_dir: &Path) -> Router {
    let app = build_router(Arc::clone(state), jwt_auth_mode());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("loopback listener binds");
    let addr = listener.local_addr().expect("listener has an address");
    let served = app.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, served).await;
    });
    let runtime_directory = Storage::new(storage_dir).runtime_directory();
    std::fs::create_dir_all(runtime_directory.record_path().parent().unwrap()).unwrap();
    ServerDaemon::new(
        std::process::id(),
        Bind::Tcp(addr),
        storage_dir.join("server.log"),
    )
    .write(&runtime_directory)
    .expect("the server record writes");
    app
}

fn mcp_token(state: &AppState, run_id: &RunId, grant: McpGrant) -> String {
    worker_token::issue_mcp_token(state.worker_token_keys(), run_id, grant)
        .expect("MCP token issues")
}

fn mcp_request(run_id: &RunId, bearer: Option<&str>, message: &serde_json::Value) -> Request<Body> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(api(&format!("/runs/{run_id}/mcp")))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream");
    if let Some(bearer) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    }
    builder.body(Body::from(message.to_string())).unwrap()
}

async fn rpc(
    app: &Router,
    run_id: &RunId,
    bearer: &str,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    let message = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let response = app
        .clone()
        .oneshot(mcp_request(run_id, Some(bearer), &message))
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{method}: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap()
}

fn tool_names(listing: &serde_json::Value) -> Vec<String> {
    listing["result"]["tools"]
        .as_array()
        .expect("a tool list")
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn each_token_lists_its_own_tools_from_the_catalog() {
    let (state, storage_dir) = isolated_jwt_state();
    let app = served(&state, &storage_dir).await;
    let run_id = create_run_with_bearer(&app, &issue_test_user_jwt()).await;

    let all = rpc(
        &app,
        &run_id,
        &mcp_token(&state, &run_id, McpGrant::RunTools),
        "tools/list",
        json!({}),
    )
    .await;
    // The same names, descriptions and schemas the native agent and the
    // stdio server take from the catalog: every run tool, and none of the
    // project tools, which are for people only.
    let mut catalog: Vec<serde_json::Value> = fabro_tool::ToolSet::All
        .definitions()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": tool.parameters,
            })
        })
        .collect();
    catalog.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    let listed: Vec<serde_json::Value> = all["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| {
            json!({
                "name": tool["name"],
                "description": tool["description"],
                "inputSchema": tool["inputSchema"],
            })
        })
        .collect();
    assert_eq!(listed, catalog);
    for name in fabro_tool::PROJECT_TOOL_NAMES {
        assert!(
            listed.iter().all(|tool| tool["name"] != *name),
            "{name} must not reach an in-run agent"
        );
    }

    let inspect = rpc(
        &app,
        &run_id,
        &mcp_token(&state, &run_id, McpGrant::Inspect),
        "tools/list",
        json!({}),
    )
    .await;
    assert_eq!(tool_names(&inspect), vec![
        "fabro_run_events".to_string(),
        "fabro_run_get".to_string()
    ]);

    let init = rpc(
        &app,
        &run_id,
        &mcp_token(&state, &run_id, McpGrant::Inspect),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "test", "version": "1" }
        }),
    )
    .await;
    assert_eq!(init["result"]["serverInfo"]["name"], "fabro");
}

#[tokio::test]
async fn a_read_only_token_calls_its_tools_on_its_run_only() {
    let (state, storage_dir) = isolated_jwt_state();
    let app = served(&state, &storage_dir).await;
    let user = issue_test_user_jwt();
    let run_id = create_run_with_bearer(&app, &user).await;
    let other_run = create_run_with_bearer(&app, &user).await;
    let token = mcp_token(&state, &run_id, McpGrant::Inspect);

    let got = rpc(
        &app,
        &run_id,
        &token,
        "tools/call",
        json!({ "name": "fabro_run_get", "arguments": { "run_id": run_id.to_string() } }),
    )
    .await;
    assert_ne!(got["result"]["isError"], json!(true), "{got}");
    assert_eq!(
        got["result"]["structuredContent"]["run_id"],
        json!(run_id.to_string()),
        "{got}"
    );

    // Another run, through this run's endpoint: refused by the run scope.
    let other = rpc(
        &app,
        &run_id,
        &token,
        "tools/call",
        json!({ "name": "fabro_run_get", "arguments": { "run_id": other_run.to_string() } }),
    )
    .await;
    assert_eq!(other["result"]["isError"], json!(true), "{other}");
    assert!(
        other
            .to_string()
            .contains("outside this tool session's run scope"),
        "{other}"
    );

    // A tool outside the grant is not callable.
    let search = rpc(
        &app,
        &run_id,
        &token,
        "tools/call",
        json!({ "name": "fabro_run_search", "arguments": {} }),
    )
    .await;
    assert!(search.get("result").is_none(), "{search}");
    assert!(
        search["error"]["message"]
            .as_str()
            .unwrap()
            .contains("tool not found"),
        "{search}"
    );
    // The three calls shared one API client.
    assert_eq!(state.mcp_backends.len().await, 1);
}

/// An expired MCP token is refused with the API's expiry code, which the
/// stdio bridge names to the agent.
#[tokio::test]
async fn an_expired_mcp_token_is_refused_as_expired() {
    let (state, storage_dir) = isolated_jwt_state();
    let app = served(&state, &storage_dir).await;
    let run_id = create_run_with_bearer(&app, &issue_test_user_jwt()).await;
    let claims = WorkerTokenClaims {
        iss:    WORKER_TOKEN_ISSUER.to_string(),
        iat:    1,
        exp:    2,
        run_id: run_id.to_string(),
        scope:  MCP_RUN_INSPECT_SCOPE.to_string(),
        jti:    Ulid::new().to_string(),
    };
    let key = crate::auth::derive_worker_jwt_key(TEST_SESSION_SECRET.as_bytes()).unwrap();
    let expired = jsonwebtoken::encode(
        &worker_token::worker_token_header(),
        &claims,
        &jsonwebtoken::EncodingKey::from_secret(&key),
    )
    .unwrap();
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} });
    let response = app
        .clone()
        .oneshot(mcp_request(&run_id, Some(&expired), &list))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(body["errors"][0]["code"], "access_token_expired", "{body}");
}

#[tokio::test]
async fn the_run_tools_token_refuses_approval_and_parents_children_to_its_run() {
    let (state, storage_dir) = isolated_jwt_state();
    let app = served(&state, &storage_dir).await;
    let run_id = create_run_with_bearer(&app, &issue_test_user_jwt()).await;
    let token = mcp_token(&state, &run_id, McpGrant::RunTools);

    let approve = rpc(
        &app,
        &run_id,
        &token,
        "tools/call",
        json!({ "name": "fabro_run_interact", "arguments": { "action": "approve", "run_id": run_id.to_string() } }),
    )
    .await;
    assert_eq!(approve["result"]["isError"], json!(true), "{approve}");
    assert!(
        approve.to_string().contains("must be performed by a user"),
        "{approve}"
    );

    let create = rpc(
        &app,
        &run_id,
        &token,
        "tools/call",
        json!({ "name": "fabro_run_create", "arguments": { "runs": [{
            "workflow_version_id": fabro_types::WorkflowVersionId::from(fabro_types::BlobHash::new(b"x")),
            "target": { "kind": "none" },
            "parent_id": RunId::new().to_string(),
        }] } }),
    )
    .await;
    assert_eq!(create["result"]["isError"], json!(true), "{create}");
    assert!(
        create.to_string().contains("match the current run"),
        "{create}"
    );

    // The run tools reach the API as the run's worker: a search answers.
    let search = rpc(
        &app,
        &run_id,
        &token,
        "tools/call",
        json!({ "name": "fabro_run_search", "arguments": {} }),
    )
    .await;
    assert_ne!(search["result"]["isError"], json!(true), "{search}");
}

#[tokio::test]
async fn only_an_mcp_token_for_the_run_reaches_the_endpoint() {
    let (state, storage_dir) = isolated_jwt_state();
    let app = served(&state, &storage_dir).await;
    let user = issue_test_user_jwt();
    let run_id = create_run_with_bearer(&app, &user).await;
    let other_run = create_run_with_bearer(&app, &user).await;
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} });

    let status = |bearer: Option<String>, run: RunId| {
        let app = app.clone();
        let list = list.clone();
        async move {
            app.oneshot(mcp_request(&run, bearer.as_deref(), &list))
                .await
                .unwrap()
                .status()
        }
    };
    assert_eq!(status(None, run_id).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        status(Some("not-a-token".into()), run_id).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status(Some(issue_test_worker_token(&run_id)), run_id).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status(Some(issue_test_run_tools_worker_token(&run_id)), run_id).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status(Some(user.clone()), run_id).await,
        StatusCode::UNAUTHORIZED
    );
    // Run A's token on run B's endpoint.
    assert_eq!(
        status(
            Some(mcp_token(&state, &run_id, McpGrant::RunTools)),
            other_run
        )
        .await,
        StatusCode::FORBIDDEN
    );

    // An MCP token reaches no other route.
    let token = mcp_token(&state, &run_id, McpGrant::RunTools);
    let response = app
        .clone()
        .oneshot(bearer_request(
            Method::GET,
            &format!("/runs/{run_id}"),
            &token,
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let response = app
        .clone()
        .oneshot(bearer_request(
            Method::GET,
            &format!("/runs/{run_id}/state"),
            &token,
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // GET is not part of the stateless transport.
    let response = app
        .clone()
        .oneshot(bearer_request(
            Method::GET,
            &format!("/runs/{run_id}/mcp"),
            &token,
            Body::empty(),
        ))
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(
        status,
        StatusCode::METHOD_NOT_ALLOWED,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
}

/// `fabro mcp start --run`'s bridge forwards stdio JSON-RPC to the endpoint
/// with the run's token: an initialize, then the token's tools and a call,
/// answered line by line; a notification gets no answer; a token the
/// endpoint refuses comes back as a JSON-RPC error naming the status.
#[tokio::test]
async fn the_stdio_bridge_forwards_to_the_endpoint_with_the_runs_token() {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    let (state, storage_dir) = isolated_jwt_state();
    let app = served(&state, &storage_dir).await;
    let run_id = create_run_with_bearer(&app, &issue_test_user_jwt()).await;
    let server = state
        .self_server_target()
        .expect("the server's own address");

    let exchange = |token: String, messages: Vec<serde_json::Value>| {
        let server = server.clone();
        async move {
            let (mut client, bridge_input) = tokio::io::duplex(64 * 1024);
            let (bridge_output, from_bridge) = tokio::io::duplex(64 * 1024);
            let bridge = tokio::spawn(fabro_mcp_server::bridge_io(
                fabro_mcp_server::BridgeSettings {
                    server,
                    run_id: run_id.to_string(),
                    token,
                },
                bridge_input,
                bridge_output,
            ));
            let expected = messages.iter().filter(|m| m.get("id").is_some()).count();
            for message in &messages {
                client
                    .write_all(format!("{message}\n").as_bytes())
                    .await
                    .unwrap();
            }
            let mut lines = BufReader::new(from_bridge).lines();
            let mut answers = Vec::new();
            while answers.len() < expected {
                let line = lines.next_line().await.unwrap().expect("an answer");
                answers.push(serde_json::from_str::<serde_json::Value>(&line).unwrap());
            }
            drop(client);
            bridge.await.unwrap().unwrap();
            answers.sort_by_key(|answer| answer["id"].as_i64());
            answers
        }
    };

    let answers = exchange(mcp_token(&state, &run_id, McpGrant::Inspect), vec![
        json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": { "name": "test", "version": "1" } } }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "fabro_run_get", "arguments": { "run_id": run_id.to_string() } } }),
    ])
    .await;
    assert_eq!(answers.len(), 3, "{answers:#?}");
    assert_eq!(answers[0]["result"]["serverInfo"]["name"], "fabro");
    assert_eq!(tool_names(&answers[1]), vec![
        "fabro_run_events".to_string(),
        "fabro_run_get".to_string()
    ]);
    assert_eq!(answers[2]["result"]["isError"], false, "{}", answers[2]);
    assert_eq!(
        answers[2]["result"]["structuredContent"]["run_id"],
        run_id.to_string()
    );

    let refused = exchange("not-a-token".to_string(), vec![json!({
        "jsonrpc": "2.0", "id": 7, "method": "tools/list", "params": {}
    })])
    .await;
    assert_eq!(refused[0]["id"], 7);
    let message = refused[0]["error"]["message"].as_str().unwrap();
    assert!(message.contains("401"), "{message}");
    assert!(!message.contains("not-a-token"), "{message}");
}
