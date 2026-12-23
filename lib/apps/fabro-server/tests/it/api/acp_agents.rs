use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use fabro_acp::test_support::ScriptedAcpAgent;
use fabro_config::RunLayer;
use fabro_server::server::build_router;
use fabro_server::test_support::{
    TestAppStateBuilder, build_test_router, default_test_server_settings, test_auth_mode,
};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::helpers::{
    MINIMAL_DOT, body_json, checked_response, minimal_manifest_json, response_json, response_status,
};

fn agent_body(id: &str) -> Value {
    json!({
        "id": id,
        "display_name": "Claude Code",
        "description": "Anthropic's agent.",
        "command": ["claude-code-acp", "--flag"],
        "env": { "AGENT_HOME": "/opt/agent", "AGENT_TOKEN": "s3cret" },
        "model": "opus",
        "reasoning_effort": "high",
        "read_only_mode": "plan"
    })
}

fn run_defaults(source: &str) -> RunLayer {
    let mut document: toml::Table = source.parse().expect("run defaults parse");
    document
        .remove("run")
        .expect("a [run] table")
        .try_into()
        .expect("run defaults parse")
}

fn app_with(run: RunLayer) -> (axum::Router, tempfile::TempDir) {
    let temp_dir = tempfile::tempdir().expect("a tempdir");
    let state = TestAppStateBuilder::new()
        .active_config_path(temp_dir.path().join("settings.toml"))
        .vault_path(temp_dir.path().join("secrets.json"))
        .runtime_settings(default_test_server_settings(), run)
        .build();
    (build_test_router(state), temp_dir)
}

fn app() -> (axum::Router, tempfile::TempDir) {
    app_with(RunLayer::default())
}

fn request(
    method: Method,
    path: &str,
    if_match: Option<&str>,
    body: Option<&Value>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(crate::helpers::api(path));
    if let Some(revision) = if_match {
        builder = builder.header(header::IF_MATCH, revision);
    }
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(value).expect("a JSON body"))
        }
        None => Body::empty(),
    };
    builder.body(body).expect("a request")
}

async fn send(
    app: &axum::Router,
    method: Method,
    path: &str,
    if_match: Option<&str>,
    body: Option<&Value>,
    expected: StatusCode,
) -> Value {
    let context = format!("{method} {path}");
    let response = app
        .clone()
        .oneshot(request(method, path, if_match, body))
        .await
        .expect("the server responds");
    if expected == StatusCode::NO_CONTENT {
        response_status(response, expected, context).await;
        return Value::Null;
    }
    response_json(response, expected, context).await
}

async fn create(app: &axum::Router, id: &str) -> Value {
    send(
        app,
        Method::POST,
        "/acp-agents",
        None,
        Some(&agent_body(id)),
        StatusCode::CREATED,
    )
    .await
}

fn detail(body: &Value) -> &str {
    body["errors"][0]["detail"]
        .as_str()
        .expect("an error detail")
}

#[tokio::test]
async fn an_agent_is_created_listed_read_replaced_and_deleted_by_revision() {
    let (app, _dir) = app();
    let empty = send(&app, Method::GET, "/acp-agents", None, None, StatusCode::OK).await;
    assert_eq!(empty, json!({ "data": [], "meta": { "total": 0 } }));

    let response = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/acp-agents",
            None,
            Some(&agent_body("claude")),
        ))
        .await
        .expect("the server responds");
    let response = checked_response(response, StatusCode::CREATED, "POST /acp-agents").await;
    let etag = response.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_string();
    let created = body_json(response.into_body()).await;
    let revision = created["revision"].as_str().unwrap().to_string();
    assert_eq!(etag, format!("\"{revision}\""));
    // The view names the environment's keys and never its values.
    assert_eq!(
        created,
        json!({
            "id": "claude",
            "revision": revision,
            "display_name": "Claude Code",
            "description": "Anthropic's agent.",
            "command": ["claude-code-acp", "--flag"],
            "env_keys": ["AGENT_HOME", "AGENT_TOKEN"],
            "credential_env": [],
            "credentials": "per_user",
            "model": "opus",
            "reasoning_effort": "high",
            "read_only_mode": "plan",
            "detected": null
        })
    );
    assert!(!created.to_string().contains("s3cret"));

    let duplicate = send(
        &app,
        Method::POST,
        "/acp-agents",
        None,
        Some(&agent_body("claude")),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(detail(&duplicate), "acp agent already exists: claude");

    create(&app, "another").await;
    let list = send(&app, Method::GET, "/acp-agents", None, None, StatusCode::OK).await;
    assert_eq!(list["meta"]["total"], 2);
    assert_eq!(list["data"][0]["id"], "another");
    assert_eq!(list["data"][1]["id"], "claude");

    let read = send(
        &app,
        Method::GET,
        "/acp-agents/claude",
        None,
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(read, created);
    let missing = send(
        &app,
        Method::GET,
        "/acp-agents/nobody",
        None,
        None,
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(detail(&missing), "acp agent not found: nobody");

    // A replace keeps the environment values it names and takes new ones;
    // a nullable field left out is cleared.
    let replacement = json!({
        "display_name": "Claude",
        "command": ["claude-code-acp"],
        "env": { "NEW": "value" },
        "preserve_env_keys": ["AGENT_TOKEN"],
        "model": "sonnet"
    });
    send(
        &app,
        Method::PUT,
        "/acp-agents/claude",
        None,
        Some(&replacement),
        StatusCode::PRECONDITION_REQUIRED,
    )
    .await;
    let replaced = send(
        &app,
        Method::PUT,
        "/acp-agents/claude",
        Some(&format!("\"{revision}\"")),
        Some(&replacement),
        StatusCode::OK,
    )
    .await;
    assert_eq!(replaced["display_name"], "Claude");
    assert_eq!(replaced["description"], Value::Null);
    assert_eq!(replaced["env_keys"], json!(["AGENT_TOKEN", "NEW"]));
    assert_eq!(replaced["model"], "sonnet");
    assert_eq!(replaced["reasoning_effort"], Value::Null);
    let next = replaced["revision"].as_str().unwrap().to_string();
    assert_ne!(next, revision);

    let stale = send(
        &app,
        Method::PUT,
        "/acp-agents/claude",
        Some(&revision),
        Some(&replacement),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(detail(&stale), "acp agent revision is stale: claude");

    send(
        &app,
        Method::DELETE,
        "/acp-agents/claude",
        None,
        None,
        StatusCode::PRECONDITION_REQUIRED,
    )
    .await;
    send(
        &app,
        Method::DELETE,
        "/acp-agents/claude",
        Some(&revision),
        None,
        StatusCode::CONFLICT,
    )
    .await;
    send(
        &app,
        Method::DELETE,
        "/acp-agents/claude",
        Some(&next),
        None,
        StatusCode::NO_CONTENT,
    )
    .await;
    send(
        &app,
        Method::GET,
        "/acp-agents/claude",
        None,
        None,
        StatusCode::NOT_FOUND,
    )
    .await;
}

#[tokio::test]
async fn an_invalid_agent_is_refused_with_what_is_wrong() {
    let (app, _dir) = app();
    for (change, expected) in [
        (
            json!({ "display_name": "  " }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (json!({ "command": [] }), StatusCode::UNPROCESSABLE_ENTITY),
        (
            json!({ "command": [" "] }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "env": { "NOT A NAME": "x" } }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (json!({ "model": " " }), StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let mut body = agent_body("claude");
        for (key, value) in change.as_object().unwrap() {
            body[key] = value.clone();
        }
        let answer = send(
            &app,
            Method::POST,
            "/acp-agents",
            None,
            Some(&body),
            expected,
        )
        .await;
        assert!(!detail(&answer).is_empty(), "{answer}");
    }
    // An id the catalog cannot hold fails as the body is read: axum's own
    // 422, a plain-text body rather than an error document.
    let response = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/acp-agents",
            None,
            Some(&agent_body("Not An Id")),
        ))
        .await
        .expect("the server responds");
    response_status(
        response,
        StatusCode::UNPROCESSABLE_ENTITY,
        "POST /acp-agents",
    )
    .await;
    let bad_path = send(
        &app,
        Method::GET,
        "/acp-agents/Not%20An%20Id",
        None,
        None,
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert!(
        detail(&bad_path).starts_with("invalid acp agent id"),
        "{bad_path}"
    );
}

// An account credential is each user's own: a definition that puts one in
// the shared env is refused, and names the slot to use instead.
#[tokio::test]
async fn a_known_credential_in_the_shared_env_is_refused_at_save() {
    let (app, _dir) = app();
    let mut body = agent_body("claude");
    body["env"] = json!({ "ANTHROPIC_API_KEY": "sk-shared" });
    let answer = send(
        &app,
        Method::POST,
        "/acp-agents",
        None,
        Some(&body),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert!(detail(&answer).contains("ANTHROPIC_API_KEY"), "{answer}");
    assert!(!answer.to_string().contains("sk-shared"), "{answer}");

    let mut body = agent_body("claude");
    body["credential_env"] = json!(["ANTHROPIC_API_KEY"]);
    let created = send(
        &app,
        Method::POST,
        "/acp-agents",
        None,
        Some(&body),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(created["credential_env"], json!(["ANTHROPIC_API_KEY"]));
    assert_eq!(created["credentials"], json!("per_user"));
}

#[tokio::test]
async fn the_default_run_agent_is_the_files_until_one_is_stored() {
    let (app, _dir) = app_with(run_defaults(
        "[run.agent]\nbackend = \"acp\"\n\n[run.agent.acp]\ncommand = \"file-agent --acp\"\n",
    ));
    let created = create(&app, "claude").await;
    let revision = created["revision"].as_str().unwrap().to_string();

    let file = send(
        &app,
        Method::GET,
        "/settings/run-agent",
        None,
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        file,
        json!({
            "backend": "acp",
            "acp_agent_id": "file-agent",
            "acp_command": "file-agent --acp",
            "source": "settings_file"
        })
    );
    // The inline command from settings.toml is automatically present in the
    // ACP agents catalog so the UI can manage it and detect its models.
    let reconciled = send(
        &app,
        Method::GET,
        "/acp-agents/file-agent",
        None,
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(reconciled["command"], json!(["file-agent", "--acp"]));
    assert_eq!(reconciled["description"], "Configured in settings.toml");

    // ACP needs an agent, and one the catalog holds.
    let no_agent = send(
        &app,
        Method::PUT,
        "/settings/run-agent",
        None,
        Some(&json!({ "backend": "acp" })),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(detail(&no_agent), "the acp backend requires acp_agent_id");
    let unknown = send(
        &app,
        Method::PUT,
        "/settings/run-agent",
        None,
        Some(&json!({ "backend": "acp", "acp_agent_id": "nobody" })),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(detail(&unknown), "unknown acp agent: nobody");

    let stored = send(
        &app,
        Method::PUT,
        "/settings/run-agent",
        None,
        Some(&json!({ "backend": "acp", "acp_agent_id": "claude" })),
        StatusCode::OK,
    )
    .await;
    let web = json!({
        "backend": "acp",
        "acp_agent_id": "claude",
        "acp_command": null,
        "source": "web"
    });
    assert_eq!(stored, web);
    let read = send(
        &app,
        Method::GET,
        "/settings/run-agent",
        None,
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(read, web);

    // The default agent cannot be deleted while it is the default.
    let refused = send(
        &app,
        Method::DELETE,
        "/acp-agents/claude",
        Some(&revision),
        None,
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(
        detail(&refused),
        "acp agent claude is the default run agent; choose another default first"
    );

    // The API backend takes no agent; then the agent can go.
    let api = send(
        &app,
        Method::PUT,
        "/settings/run-agent",
        None,
        Some(&json!({ "backend": "api" })),
        StatusCode::OK,
    )
    .await;
    assert_eq!(api["backend"], "api");
    assert_eq!(api["acp_agent_id"], Value::Null);
    assert_eq!(api["source"], "web");
    send(
        &app,
        Method::DELETE,
        "/acp-agents/claude",
        Some(&revision),
        None,
        StatusCode::NO_CONTENT,
    )
    .await;

    send(
        &app,
        Method::DELETE,
        "/settings/run-agent",
        None,
        None,
        StatusCode::NO_CONTENT,
    )
    .await;
    let reset = send(
        &app,
        Method::GET,
        "/settings/run-agent",
        None,
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(reset, file);
}

#[tokio::test]
async fn manifest_settings_resolve_a_catalog_agent_reference() {
    let (app, _dir) = app();
    create(&app, "claude").await;

    let validate = |reference: &str, expected: StatusCode| {
        let mut manifest = minimal_manifest_json(MINIMAL_DOT);
        manifest["workflows"]["workflow.fabro"]["config"] = json!({
            "path": "workflow.toml",
            "source": format!(
                "_version = 1\n\n[run.agent]\nbackend = \"acp\"\n\n[run.agent.acp]\nid = \"{reference}\"\n"
            )
        });
        let app = app.clone();
        async move {
            let response = app
                .oneshot(request(Method::POST, "/validate", None, Some(&manifest)))
                .await
                .expect("the server responds");
            let status = response.status();
            let body = body_json(response.into_body()).await;
            assert_eq!(status, expected, "{body}");
            body
        }
    };

    // An unknown agent fails where the settings resolve.
    let body = validate("nobody", StatusCode::BAD_REQUEST).await;
    assert_eq!(
        detail(&body),
        "failed to resolve manifest settings",
        "{body}"
    );
    // A catalog agent resolves: the manifest reaches the workflow's own
    // validation. (Petri at the pinned revision still refuses `id` there,
    // until it is bumped to take the agent catalog; so `ok` is not asserted.)
    let body = validate("claude", StatusCode::OK).await;
    assert!(body.get("workflow").is_some(), "{body}");
}

#[tokio::test]
async fn detection_starts_the_agent_in_the_environment_and_stores_what_it_offers() {
    let (app, _dir) = app();
    let agent = ScriptedAcpAgent::new()
        .modes(&["default", "plan"], "default")
        .models(&[("sonnet", "Sonnet 5"), ("opus", "Opus 5")], "sonnet")
        .efforts(&["low", "high"], "low");
    let command = agent.command();
    let mut launch = vec![command.program.clone()];
    launch.extend(command.args.iter().cloned());
    let mut body = agent_body("scripted");
    body["command"] = json!(launch);
    let created = send(
        &app,
        Method::POST,
        "/acp-agents",
        None,
        Some(&body),
        StatusCode::CREATED,
    )
    .await;

    let response = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/acp-agents/scripted/detect",
            None,
            Some(&json!({ "environment_id": "local" })),
        ))
        .await
        .expect("the server responds");
    let response = checked_response(response, StatusCode::OK, "POST detect").await;
    let etag = response.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_string();
    let detected = body_json(response.into_body()).await;
    // Detection changes what is known of the agent, not the agent.
    assert_eq!(detected["revision"], created["revision"]);
    assert_eq!(
        etag,
        format!("\"{}\"", created["revision"].as_str().unwrap())
    );
    let options = &detected["detected"];
    assert_eq!(options["environment_id"], "local");
    assert_eq!(options["protocol_version"], 1);
    assert_eq!(
        options["models"],
        json!([
            { "value": "sonnet", "name": "Sonnet 5" },
            { "value": "opus", "name": "Opus 5" }
        ])
    );
    assert_eq!(options["current_model"], "sonnet");
    assert_eq!(options["reasoning_efforts"][1]["value"], "high");
    assert_eq!(options["current_reasoning_effort"], "low");
    assert_eq!(options["modes"][1]["value"], "plan");
    assert!(options["detected_at"].is_string());
    // The agent's own environment reached its process.
    assert_eq!(agent.environment()["AGENT_HOME"], "/opt/agent");

    let read = send(
        &app,
        Method::GET,
        "/acp-agents/scripted",
        None,
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(read["detected"], detected["detected"]);

    // A new command forgets what the old one offered.
    let replaced = send(
        &app,
        Method::PUT,
        "/acp-agents/scripted",
        Some(created["revision"].as_str().unwrap()),
        Some(&json!({ "display_name": "Scripted", "command": ["another-agent"] })),
        StatusCode::OK,
    )
    .await;
    assert_eq!(replaced["detected"], Value::Null);
}

#[tokio::test]
async fn a_failed_detection_names_the_step_and_stores_nothing() {
    let (app, _dir) = app();
    let mut body = agent_body("missing");
    body["command"] = json!(["fabro-test-no-such-acp-agent"]);
    send(
        &app,
        Method::POST,
        "/acp-agents",
        None,
        Some(&body),
        StatusCode::CREATED,
    )
    .await;

    let failed = send(
        &app,
        Method::POST,
        "/acp-agents/missing/detect",
        None,
        Some(&json!({ "environment_id": "local" })),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert!(
        detail(&failed).starts_with("starting the agent failed: "),
        "{failed}"
    );
    assert!(
        detail(&failed).contains("fabro-test-no-such-acp-agent"),
        "{failed}"
    );
    let read = send(
        &app,
        Method::GET,
        "/acp-agents/missing",
        None,
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(read["detected"], Value::Null);

    let no_environment = send(
        &app,
        Method::POST,
        "/acp-agents/missing/detect",
        None,
        Some(&json!({ "environment_id": "nowhere" })),
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(detail(&no_environment), "environment not found: nowhere");
    let no_agent = send(
        &app,
        Method::POST,
        "/acp-agents/nobody/detect",
        None,
        None,
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(detail(&no_agent), "acp agent not found: nobody");
    send(
        &app,
        Method::POST,
        "/acp-agents/missing/detect",
        None,
        Some(&json!("not an object")),
        StatusCode::BAD_REQUEST,
    )
    .await;
}

#[tokio::test]
async fn the_routes_require_an_authenticated_user() {
    let temp_dir = tempfile::tempdir().expect("a tempdir");
    let state = TestAppStateBuilder::new()
        .active_config_path(temp_dir.path().join("settings.toml"))
        .build();
    let app = build_router(state, test_auth_mode());
    for (method, path) in [
        (Method::GET, "/acp-agents"),
        (Method::POST, "/acp-agents/claude/detect"),
        (Method::GET, "/settings/run-agent"),
        (Method::DELETE, "/settings/run-agent"),
    ] {
        let response = app
            .clone()
            .oneshot(request(method.clone(), path, None, None))
            .await
            .expect("the server responds");
        response_status(
            response,
            StatusCode::UNAUTHORIZED,
            format!("{method} {path}"),
        )
        .await;
    }
}
