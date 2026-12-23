//! Boat follows the admin rule of the ACP credentials work: its key is a
//! server secret and its settings are an environment's, so only an admin
//! changes them, through the same guarded handlers. What it reads (sizes,
//! the account and its spend) stays open to every signed-in user, as the
//! secret and environment lists are.

use std::sync::Arc;

use axum::http::StatusCode;
use fabro_config::RunLayer;
use fabro_server::server::AppState;
use fabro_server::test_support::{
    TestAppStateBuilder, build_test_router, test_multi_user_server_settings,
};
use fabro_static::EnvVars;
use sandbox_driver_boat::fake_boat::{FAKE_API_KEY, FakeBoat};
use serde_json::{Value, json};

use super::users::{ALICE, BOB, bearer, send, sign_in, status_of};

/// A server with GitHub sign-in whose Boat API is the fake: no request in
/// this file can reach the live Boat API, whatever a guard does.
fn boat_multi_user_app(fake: &FakeBoat) -> (axum::Router, Arc<AppState>, tempfile::TempDir) {
    let temp_dir = tempfile::tempdir().expect("a tempdir");
    let url = fake.api_url();
    let state = TestAppStateBuilder::new()
        .runtime_settings(
            test_multi_user_server_settings(&["alice", "bob"], ""),
            RunLayer::default(),
        )
        .env_lookup(move |name| (name == EnvVars::BOAT_API_URL).then(|| url.clone()))
        .active_config_path(temp_dir.path().join("settings.toml"))
        .vault_path(temp_dir.path().join("secrets.json"))
        .build();
    let app = build_test_router(Arc::clone(&state));
    (app, state, temp_dir)
}

fn boat_environment(id: &str) -> Value {
    json!({
        "id": id,
        "provider": "boat",
        "image": {
            "docker": null,
            "dockerfile": null,
            "snapshot": "team-snapshot",
            "bootstrap": { "enabled": true, "path": ".fabro/sandbox/bootstrap.sh", "timeout": "10m" }
        },
        "resources": { "cpu": null, "memory": null, "disk": null, "size": "large" },
        "network": { "mode": "allow_all", "allow": [] },
        "lifecycle": { "preserve": false, "stop_on_terminal": true, "auto_stop": null },
        "labels": {},
        "env": {}
    })
}

fn boat_key(value: &str) -> Value {
    json!({ "name": EnvVars::BOAT_API_KEY, "value": value, "type": "token" })
}

/// Whether the vault lists the Boat key, as anyone signed in can read.
async fn has_boat_key(app: &axum::Router, auth: &str) -> bool {
    let listed = crate::helpers::response_json(
        send(app, "GET", "/api/v1/secrets", Some(auth), None).await,
        StatusCode::OK,
        "secrets",
    )
    .await;
    listed["data"]
        .as_array()
        .expect("a list")
        .iter()
        .any(|secret| secret["name"] == EnvVars::BOAT_API_KEY)
}

#[tokio::test]
async fn only_an_admin_sets_the_boat_key_and_boat_environments() {
    let fake = FakeBoat::start().await;
    let (app, state, _dir) = boat_multi_user_app(&fake);
    sign_in(&state, ALICE, true).await;
    sign_in(&state, BOB, true).await;
    let alice = bearer(ALICE);
    let bob = bearer(BOB);

    // Bob may not add the key: refused before Fabro asks Boat about it.
    let refused = send(
        &app,
        "POST",
        "/api/v1/secrets",
        Some(&bob),
        Some(boat_key(FAKE_API_KEY)),
    )
    .await;
    assert_eq!(status_of(&refused), StatusCode::FORBIDDEN);
    assert!(fake.requests().is_empty(), "{:?}", fake.requests());
    assert!(!has_boat_key(&app, &bob).await);

    // Alice adds it; Boat checks it.
    let added = send(
        &app,
        "POST",
        "/api/v1/secrets",
        Some(&alice),
        Some(boat_key(FAKE_API_KEY)),
    )
    .await;
    assert_eq!(status_of(&added), StatusCode::OK);

    // Bob may not create a Boat environment, change its snapshot, size or
    // bootstrap, delete it, or remove the key.
    let mut changed = boat_environment("boat-one");
    changed["resources"]["size"] = json!("xlarge");
    changed["image"]["bootstrap"]["enabled"] = json!(false);
    changed.as_object_mut().unwrap().remove("id");
    for (method, uri, body) in [
        (
            "POST",
            "/api/v1/environments",
            Some(boat_environment("boat-two")),
        ),
        ("PUT", "/api/v1/environments/boat-one", Some(changed)),
        ("DELETE", "/api/v1/environments/boat-one", None),
        (
            "DELETE",
            "/api/v1/secrets",
            Some(json!({ "name": EnvVars::BOAT_API_KEY })),
        ),
    ] {
        assert_eq!(
            status_of(&send(&app, method, uri, Some(&bob), body).await),
            StatusCode::FORBIDDEN,
            "{method} {uri}"
        );
    }
    assert!(has_boat_key(&app, &bob).await, "the key is still there");

    // Bob still reads Boat's sizes and the account with its 31-day spend.
    for uri in [
        "/api/v1/sandbox-providers/boat/sizes",
        "/api/v1/sandbox-providers/boat/account",
        "/api/v1/secrets",
        "/api/v1/environments",
    ] {
        assert_eq!(
            status_of(&send(&app, "GET", uri, Some(&bob), None).await),
            StatusCode::OK,
            "GET {uri}"
        );
    }
}

/// Detecting an agent on a Boat environment follows the ACP rule: a
/// requester with no credentials for it is told so (422) before any machine
/// is made, and one with credentials starts it on a machine with their
/// value, which the answer does not carry.
#[tokio::test]
async fn boat_detection_needs_the_requesters_credentials_before_making_a_machine() {
    const MARKER: &str = "sk-alice-boat-marker-1c9e";
    let fake = FakeBoat::start().await;
    let (app, state, _dir) = boat_multi_user_app(&fake);
    sign_in(&state, ALICE, false).await;
    sign_in(&state, BOB, false).await;

    // The dev-token user is an admin: the key, a Boat environment and an
    // agent with a slot.
    let mut environment = boat_environment("boat-one");
    environment["image"]["snapshot"] = Value::Null;
    environment["resources"]["size"] = Value::Null;
    for (uri, body, expected) in [
        ("/api/v1/secrets", boat_key(FAKE_API_KEY), StatusCode::OK),
        ("/api/v1/environments", environment, StatusCode::CREATED),
    ] {
        let response = send(&app, "POST", uri, None, Some(body)).await;
        assert_eq!(status_of(&response), expected, "{uri}");
    }
    let agent = fabro_acp::test_support::ScriptedAcpAgent::new();
    let command = agent.command();
    let mut line = vec![command.program.clone()];
    line.extend(command.args.iter().cloned());
    let created = send(
        &app,
        "POST",
        "/api/v1/acp-agents",
        None,
        Some(json!({
            "id": "scripted",
            "display_name": "Scripted",
            "command": line,
            "credential_env": ["SCRIPTED_TOKEN"],
        })),
    )
    .await;
    assert_eq!(status_of(&created), StatusCode::CREATED);
    let stored = send(
        &app,
        "PUT",
        "/api/v1/user/acp-credentials/scripted",
        Some(&bearer(ALICE)),
        Some(json!({ "values": { "SCRIPTED_TOKEN": MARKER } })),
    )
    .await;
    assert_eq!(status_of(&stored), StatusCode::OK);
    let detect = json!({ "environment_id": "boat-one" });

    let refused = send(
        &app,
        "POST",
        "/api/v1/acp-agents/scripted/detect",
        Some(&bearer(BOB)),
        Some(detect.clone()),
    )
    .await;
    let refused =
        crate::helpers::response_json(refused, StatusCode::UNPROCESSABLE_ENTITY, "bob detects")
            .await;
    assert_eq!(refused["errors"][0]["code"], "acp_detect_needs_credential");
    assert!(
        fake.requests_to("POST", "/sandboxes").is_empty(),
        "no machine for a requester without credentials"
    );

    let detected = send(
        &app,
        "POST",
        "/api/v1/acp-agents/scripted/detect",
        Some(&bearer(ALICE)),
        Some(detect),
    )
    .await;
    let detected = crate::helpers::response_json(detected, StatusCode::OK, "alice detects").await;
    assert!(!detected.to_string().contains(MARKER), "{detected}");
    assert_eq!(agent.environment()["SCRIPTED_TOKEN"], MARKER);
    assert_eq!(fake.requests_to("POST", "/sandboxes").len(), 1);
    assert!(fake.sandbox_ids().is_empty(), "the machine was deleted");
    for request in fake.requests() {
        assert!(!request.body.to_string().contains(MARKER), "{request:?}");
    }
}
