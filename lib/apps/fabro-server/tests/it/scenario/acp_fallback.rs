//! A run whose default agent is an ACP agent its acting user has no
//! credentials for: its stage runs on the API agent, on the OpenAI twin, with
//! the run's default model, and its projection says why
//! (`docs/plans/acp-user-credentials.md`, acceptance criterion 3).

use std::sync::Arc;

use axum::http::StatusCode;
use fabro_config::{RunAgentLayer, RunEnvironmentLayer, RunLayer, RunModelLayer};
use fabro_server::test_support::{
    TestAppStateBuilder, llm_overlay_with_provider_base_url, test_multi_user_server_settings,
};
use fabro_static::EnvVars;
use fabro_test::{TwinScenario, TwinScenarios, twin_openai};
use fabro_types::settings::run::AcpAgentSettings;
use fabro_types::{AgentBackend, IdpIdentity};
use serde_json::{Value, json};

use crate::api::users::{ALICE, bearer, send, status_of};
use crate::helpers::{
    minimal_intent_json, response_json, test_app_with_scheduler, wait_for_run_status,
};

const MODEL: &str = "gpt-5.4";

const AGENT_DOT: &str = r#"digraph AcpFallback {
    graph [goal="Answer on whichever agent can start"]
    start [shape=Mdiamond, label="Start"]
    exit  [shape=Msquare, label="Exit"]
    work  [shape=box, label="Work", prompt="Respond with done."]
    start -> work -> exit
}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stage_falls_back_to_the_api_agent_for_a_user_with_no_credentials() {
    let work = alices_run_on(
        AGENT_DOT,
        Some(AcpAgentSettings {
            id: Some("claude".into()),
            ..AcpAgentSettings::default()
        }),
        line!(),
    )
    .await;
    assert_eq!(
        work["backend_fallback"]["reason"], "no_credentials",
        "{work}"
    );
    assert_eq!(work["backend_fallback"]["agent"], "claude", "{work}");
}

const PROMPT_DOT: &str = r#"digraph AcpFallbackPrompt {
    graph [goal="Answer on whichever agent can start"]
    start [shape=Mdiamond, label="Start"]
    exit  [shape=Msquare, label="Exit"]
    work  [shape=tab, label="Work", prompt="Respond with done."]
    start -> work -> exit
}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_stage_falls_back_to_the_api_agent_for_a_user_with_no_credentials() {
    let work = alices_run_on(
        PROMPT_DOT,
        Some(AcpAgentSettings {
            id: Some("claude".into()),
            ..AcpAgentSettings::default()
        }),
        line!(),
    )
    .await;
    assert_eq!(
        work["backend_fallback"]["reason"], "no_credentials",
        "{work}"
    );
}

/// The API route a refused start falls back to is the default model for
/// runs, including one saved in Settings → Models over the file's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stage_falls_back_to_the_default_model_saved_for_runs() {
    let work = alices_run_with(
        AGENT_DOT,
        Some(AcpAgentSettings {
            id: Some("claude".into()),
            ..AcpAgentSettings::default()
        }),
        line!(),
        Some("gpt-5.4-mini"),
    )
    .await;
    assert_eq!(
        work["backend_fallback"]["reason"], "no_credentials",
        "{work}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_inline_agent_falls_back_to_the_api_agent_on_a_server_with_github_sign_in() {
    let work = alices_run_on(INLINE_AGENT_DOT, None, line!()).await;
    assert_eq!(work["backend_fallback"]["reason"], "inline_agent", "{work}");
}

/// A node that names its ACP agent inline, rather than from the catalog.
/// (An agent written as a command in the server's settings becomes a
/// catalog agent when the settings are reconciled.)
const INLINE_AGENT_DOT: &str = r#"digraph AcpInline {
    graph [goal="Answer on whichever agent can start"]
    start [shape=Mdiamond, label="Start"]
    exit  [shape=Msquare, label="Exit"]
    work  [shape=box, label="Work", prompt="Respond with done.", backend="acp", acp.command="fabro-test-no-such-acp-agent --acp"]
    start -> work -> exit
}"#;

/// Run `dot` as `alice`, who has stored no ACP credentials, on a server
/// with GitHub sign-in whose runs default to the ACP agent `acp` (when
/// given) and whose catalog holds `claude`, an agent that needs each user's
/// own account. Returns the `work` stage once the run succeeded on the API
/// twin.
async fn alices_run_on(dot: &str, acp: Option<AcpAgentSettings>, line: u32) -> Value {
    alices_run_with(dot, acp, line, None).await
}

/// As [`alices_run_on`], with the server's `settings.toml` naming
/// `file_model` when given, and the run's model (`MODEL`) saved as the
/// default model for runs through the API instead.
async fn alices_run_with(
    dot: &str,
    acp: Option<AcpAgentSettings>,
    line: u32,
    file_model: Option<&str>,
) -> Value {
    let twin = twin_openai().await;
    let namespace = format!("{}::{line}", module_path!());
    TwinScenarios::new(&namespace)
        .scenario(TwinScenario::responses(MODEL).stream(true).text("Done"))
        .load(twin)
        .await;
    let api_key = namespace.clone();
    let env_api_key = api_key.clone();
    let state = TestAppStateBuilder::new()
        .runtime_settings(test_multi_user_server_settings(&["alice"], ""), RunLayer {
            environment: Some(RunEnvironmentLayer {
                id: Some("local".to_string()),
                ..RunEnvironmentLayer::default()
            }),
            model: Some(RunModelLayer {
                provider: Some("openai".to_string()),
                name: Some(file_model.unwrap_or(MODEL).to_string()),
                ..RunModelLayer::default()
            }),
            agent: acp.map(|acp| RunAgentLayer {
                backend: Some(AgentBackend::Acp),
                acp: Some(acp),
                ..RunAgentLayer::default()
            }),
            ..RunLayer::default()
        })
        .max_concurrent_runs(5)
        .llm_overlay(llm_overlay_with_provider_base_url(
            "openai",
            twin.base_url.clone(),
        ))
        .vault_entries([(EnvVars::OPENAI_API_KEY, api_key)])
        .in_process_execution()
        .env_lookup(move |name| match name {
            "OPENAI_API_KEY" => Some(env_api_key.clone()),
            _ => None,
        })
        .build();
    state
        .test_user_store()
        .record_sign_in(
            &IdpIdentity::new("https://github.com", ALICE.1).expect("alice's identity"),
            ALICE.0,
            chrono::Utc::now(),
            false,
        )
        .await
        .expect("record alice's sign-in");
    let app = test_app_with_scheduler(Arc::clone(&state));
    if file_model.is_some() {
        // The dev-token user (no authorization header) is an admin.
        let response = send(
            &app,
            "PUT",
            "/api/v1/settings/run-model",
            None,
            Some(json!({ "provider": "openai", "model": MODEL })),
        )
        .await;
        assert_eq!(status_of(&response), StatusCode::OK);
    }

    // The catalog agent needs each user's own account; it is never started,
    // so its command need not exist.
    let response = send(
        &app,
        "POST",
        "/api/v1/acp-agents",
        None,
        Some(json!({
            "id": "claude",
            "display_name": "Claude",
            "command": ["fabro-test-no-such-acp-agent"],
            "credential_env": ["CLAUDE_CODE_OAUTH_TOKEN"],
        })),
    )
    .await;
    assert_eq!(status_of(&response), StatusCode::CREATED);

    let workspace = tempfile::tempdir().expect("workspace tempdir");
    let mut intent = minimal_intent_json(&app, dot, workspace.path()).await;
    intent["title"] = Value::String("ACP fallback".to_string());
    let alice = bearer(ALICE);
    let response = send(&app, "POST", "/api/v1/runs", Some(&alice), Some(intent)).await;
    let created = response_json(response, StatusCode::CREATED, "POST /runs").await;
    let run_id = created["id"].as_str().expect("run id").to_string();
    let response = send(
        &app,
        "POST",
        &format!("/api/v1/runs/{run_id}/start"),
        Some(&alice),
        None,
    )
    .await;
    assert_eq!(status_of(&response), StatusCode::OK);

    let status = wait_for_run_status(&app, &run_id, &["succeeded", "failed"]).await;
    let response = send(
        &app,
        "GET",
        &format!("/api/v1/runs/{run_id}/stages"),
        Some(&alice),
        None,
    )
    .await;
    let stages = response_json(response, StatusCode::OK, "GET /runs/{id}/stages").await;
    assert_eq!(status, "succeeded", "{stages}");
    let work = stages["data"]
        .as_array()
        .expect("stages list")
        .iter()
        .find(|stage| {
            stage["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("work"))
        })
        .unwrap_or_else(|| panic!("no work stage in {stages}"))
        .clone();

    let logs = twin.request_logs(&namespace).await;
    assert!(
        logs["requests"]
            .as_array()
            .expect("twin request log")
            .iter()
            .any(|request| request["model"] == MODEL),
        "the stage reached the API twin on the run's model: {logs}"
    );

    // The stage ran on an API model, so its usage goes under that model,
    // not under `acp:<agent>`, and the stage names no ACP account.
    assert!(work["credential_login"].is_null(), "{work}");
    // As the run's settings name it: bare from the file, qualified when
    // saved in Settings → Models.
    let fallback_model = work["backend_fallback"]["model"]
        .as_str()
        .unwrap_or_default();
    assert!(
        fallback_model == MODEL || fallback_model == format!("openai/{MODEL}"),
        "{work}"
    );
    let response = send(
        &app,
        "GET",
        &format!("/api/v1/runs/{run_id}/usage"),
        Some(&alice),
        None,
    )
    .await;
    let usage = response_json(response, StatusCode::OK, "GET /runs/{id}/usage").await;
    let row = usage["stages"]
        .as_array()
        .expect("usage rows")
        .iter()
        .find(|row| {
            row["stage"]["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("work"))
        })
        .unwrap_or_else(|| panic!("no work row in {usage}"))
        .clone();
    assert_eq!(row["model"]["provider"], "openai", "{usage}");
    assert_eq!(row["model"]["model_id"], MODEL, "{usage}");
    let by_model = usage["by_model"].as_array().expect("by-model rows");
    assert!(
        by_model
            .iter()
            .any(|entry| entry["model"]["provider"] == "openai")
            && by_model
                .iter()
                .all(|entry| entry["model"]["provider"] != "acp"),
        "the stage's usage is under the API model, with no ACP row: {usage}"
    );
    work
}
