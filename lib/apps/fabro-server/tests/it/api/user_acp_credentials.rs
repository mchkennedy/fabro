//! Each user's own ACP credentials (`/user/acp-credentials`) and an admin's
//! delete of someone else's (`/users/acp-credentials`).

use std::sync::Arc;

use axum::http::StatusCode;
use fabro_config::RunLayer;
use fabro_server::test_support::{
    TestAppStateBuilder, build_test_router, default_test_server_settings,
};
use serde_json::{Value, json};

use super::users::{ALICE, BOB, bearer, multi_user_app, send, sign_in, status_of};
use crate::helpers::response_json;

const MARKER: &str = "sk-alice-marker-7f3a";

/// Create `id` as the dev-token admin, with `slots` as its credential slots.
async fn create_agent(app: &axum::Router, id: &str, slots: &[&str]) {
    let body = json!({
        "id": id,
        "display_name": id,
        "command": ["claude-agent-acp"],
        "credential_env": slots,
    });
    let response = send(app, "POST", "/api/v1/acp-agents", None, Some(body)).await;
    assert_eq!(status_of(&response), StatusCode::CREATED);
}

async fn list(app: &axum::Router, auth: Option<&str>) -> Value {
    let response = send(app, "GET", "/api/v1/user/acp-credentials", auth, None).await;
    let body = response_json(response, StatusCode::OK, "list credentials").await;
    assert!(!body.to_string().contains(MARKER), "{body}");
    body
}

fn entry<'a>(list: &'a Value, agent: &str) -> &'a Value {
    list["data"]
        .as_array()
        .expect("a data array")
        .iter()
        .find(|entry| entry["agent_id"] == agent)
        .unwrap_or_else(|| panic!("no entry for {agent} in {list}"))
}

#[tokio::test]
async fn a_users_credentials_are_their_own_and_never_returned() {
    let (app, state, _dir) = multi_user_app("");
    sign_in(&state, ALICE, false).await;
    sign_in(&state, BOB, false).await;
    create_agent(&app, "claude", &["CLAUDE_CODE_OAUTH_TOKEN"]).await;
    let alice = bearer(ALICE);
    let bob = bearer(BOB);

    let before = list(&app, Some(&alice)).await;
    let claude = entry(&before, "claude");
    assert_eq!(claude["status"], "no_credentials");
    assert_eq!(claude["credentials"], "per_user");
    assert_eq!(
        claude["slots"],
        json!([{ "name": "CLAUDE_CODE_OAUTH_TOKEN", "set": false, "updated_at": null }])
    );

    let response = send(
        &app,
        "PUT",
        "/api/v1/user/acp-credentials/claude",
        Some(&alice),
        Some(json!({ "values": { "CLAUDE_CODE_OAUTH_TOKEN": MARKER } })),
    )
    .await;
    let set = response_json(response, StatusCode::OK, "set credentials").await;
    assert!(!set.to_string().contains(MARKER), "{set}");
    assert_eq!(set["status"], "available");
    assert_eq!(set["slots"][0]["set"], true);

    let mine = list(&app, Some(&alice)).await;
    assert_eq!(entry(&mine, "claude")["status"], "available");
    let theirs = list(&app, Some(&bob)).await;
    assert_eq!(entry(&theirs, "claude")["status"], "no_credentials");
    assert_eq!(entry(&theirs, "claude")["slots"][0]["set"], false);
    let dev = list(&app, None).await;
    assert_eq!(entry(&dev, "claude")["status"], "no_credentials");

    let response = send(
        &app,
        "DELETE",
        "/api/v1/user/acp-credentials/claude",
        Some(&alice),
        None,
    )
    .await;
    assert_eq!(status_of(&response), StatusCode::NO_CONTENT);
    let after = list(&app, Some(&alice)).await;
    assert_eq!(entry(&after, "claude")["status"], "no_credentials");
}

#[tokio::test]
async fn only_the_agents_slots_may_be_set() {
    let (app, state, _dir) = multi_user_app("");
    sign_in(&state, ALICE, false).await;
    create_agent(&app, "claude", &["CLAUDE_CODE_OAUTH_TOKEN"]).await;
    let alice = bearer(ALICE);

    for (uri, body, expected) in [
        (
            "/api/v1/user/acp-credentials/claude",
            json!({ "values": { "OTHER": "x" } }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "/api/v1/user/acp-credentials/claude",
            json!({ "values": { "CLAUDE_CODE_OAUTH_TOKEN": "  " } }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "/api/v1/user/acp-credentials/missing",
            json!({ "values": { "CLAUDE_CODE_OAUTH_TOKEN": "x" } }),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let response = send(&app, "PUT", uri, Some(&alice), Some(body.clone())).await;
        assert_eq!(status_of(&response), expected, "{uri} {body}");
    }
}

#[tokio::test]
async fn an_admin_deletes_a_users_credentials_without_reading_them() {
    let (app, state, _dir) = multi_user_app("");
    sign_in(&state, ALICE, false).await;
    sign_in(&state, BOB, false).await;
    create_agent(&app, "claude", &["CLAUDE_CODE_OAUTH_TOKEN"]).await;
    let alice = bearer(ALICE);
    let response = send(
        &app,
        "PUT",
        "/api/v1/user/acp-credentials/claude",
        Some(&alice),
        Some(json!({ "values": { "CLAUDE_CODE_OAUTH_TOKEN": MARKER } })),
    )
    .await;
    assert_eq!(status_of(&response), StatusCode::OK);
    let identity = json!({ "issuer": "https://github.com", "subject": ALICE.1 });

    let response = send(
        &app,
        "DELETE",
        "/api/v1/users/acp-credentials",
        Some(&bearer(BOB)),
        Some(identity.clone()),
    )
    .await;
    assert_eq!(status_of(&response), StatusCode::FORBIDDEN);
    assert_eq!(
        entry(&list(&app, Some(&alice)).await, "claude")["status"],
        "available"
    );

    let response = send(
        &app,
        "DELETE",
        "/api/v1/users/acp-credentials",
        None,
        Some(identity),
    )
    .await;
    assert_eq!(status_of(&response), StatusCode::NO_CONTENT);
    assert_eq!(
        entry(&list(&app, Some(&alice)).await, "claude")["status"],
        "no_credentials"
    );
}

#[tokio::test]
async fn a_slotless_agent_is_the_hosts_own_sign_in_only_on_a_dev_token_only_server() {
    let temp_dir = tempfile::tempdir().expect("a tempdir");
    let state = TestAppStateBuilder::new()
        .active_config_path(temp_dir.path().join("settings.toml"))
        .vault_path(temp_dir.path().join("secrets.json"))
        .runtime_settings(default_test_server_settings(), RunLayer::default())
        .build();
    let local = build_test_router(Arc::clone(&state));
    create_agent(&local, "claude", &[]).await;
    assert_eq!(
        entry(&list(&local, None).await, "claude")["status"],
        "available"
    );

    let (shared, _state, _dir) = multi_user_app("");
    create_agent(&shared, "claude", &[]).await;
    assert_eq!(
        entry(&list(&shared, None).await, "claude")["status"],
        "agent_has_no_slots"
    );
}

#[tokio::test]
#[expect(
    clippy::disallowed_methods,
    reason = "the test compares the agent's HOME with this process's own"
)]
async fn detection_starts_the_agent_on_the_requesters_credentials_or_says_it_needs_them() {
    let (app, state, _dir) = multi_user_app("");
    sign_in(&state, ALICE, false).await;
    sign_in(&state, BOB, false).await;
    let agent = fabro_acp::test_support::ScriptedAcpAgent::new();
    let command = agent.command();
    let mut line = vec![command.program.clone()];
    line.extend(command.args.iter().cloned());
    let body = json!({
        "id": "scripted",
        "display_name": "Scripted",
        "command": line,
        "credential_env": ["SCRIPTED_TOKEN"],
    });
    let response = send(&app, "POST", "/api/v1/acp-agents", None, Some(body)).await;
    assert_eq!(status_of(&response), StatusCode::CREATED);
    let response = send(
        &app,
        "PUT",
        "/api/v1/user/acp-credentials/scripted",
        Some(&bearer(ALICE)),
        Some(json!({ "values": { "SCRIPTED_TOKEN": MARKER } })),
    )
    .await;
    assert_eq!(status_of(&response), StatusCode::OK);
    let detect = json!({ "environment_id": "local" });

    let response = send(
        &app,
        "POST",
        "/api/v1/acp-agents/scripted/detect",
        Some(&bearer(BOB)),
        Some(detect.clone()),
    )
    .await;
    let refused = response_json(response, StatusCode::UNPROCESSABLE_ENTITY, "bob detects").await;
    assert_eq!(refused["errors"][0]["code"], "acp_detect_needs_credential");
    assert!(
        refused.to_string().contains("needs your credential"),
        "{refused}"
    );

    let response = send(
        &app,
        "POST",
        "/api/v1/acp-agents/scripted/detect",
        Some(&bearer(ALICE)),
        Some(detect),
    )
    .await;
    let detected = response_json(response, StatusCode::OK, "alice detects").await;
    assert!(!detected.to_string().contains(MARKER), "{detected}");
    let environment = agent.environment();
    assert_eq!(environment["SCRIPTED_TOKEN"], MARKER);
    assert_ne!(
        environment.get("HOME").map(std::ffi::OsString::from),
        std::env::var_os("HOME"),
        "a host detection on a user's credentials gets an empty HOME"
    );
}
