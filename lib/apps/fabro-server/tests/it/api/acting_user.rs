//! Who a run acts for: the user who asked for its current start.

use axum::http::StatusCode;
use serde_json::Value;

use super::users::{ALICE, BOB, bearer, multi_user_app, send, sign_in, status_of};
use crate::helpers::{MINIMAL_DOT, minimal_intent_json, response_json};

async fn create_run(app: &axum::Router, auth: &str, workspace: &std::path::Path) -> String {
    let intent = minimal_intent_json(app, MINIMAL_DOT, workspace).await;
    let response = send(app, "POST", "/api/v1/runs", Some(auth), Some(intent)).await;
    let body = response_json(response, StatusCode::CREATED, "POST /runs").await;
    body["id"].as_str().expect("a run id").to_string()
}

async fn run(app: &axum::Router, auth: &str, id: &str) -> Value {
    let response = send(app, "GET", &format!("/api/v1/runs/{id}"), Some(auth), None).await;
    response_json(response, StatusCode::OK, "GET /runs/{id}").await
}

#[tokio::test]
async fn a_run_acts_for_the_user_who_started_it() {
    let (app, state, _dir) = multi_user_app("");
    sign_in(&state, ALICE, false).await;
    sign_in(&state, BOB, false).await;
    let workspace = tempfile::tempdir().expect("a workspace");
    let alice = bearer(ALICE);

    let id = create_run(&app, &alice, workspace.path()).await;
    let created = run(&app, &alice, &id).await;
    assert!(
        created.get("acting_user").is_none(),
        "a run nobody started acts for nobody: {created}"
    );

    let response = send(
        &app,
        "POST",
        &format!("/api/v1/runs/{id}/start"),
        Some(&alice),
        None,
    )
    .await;
    assert_eq!(status_of(&response), StatusCode::OK);
    let started = run(&app, &bearer(BOB), &id).await;
    assert_eq!(started["acting_user"]["login"], "alice", "{started}");
    assert_eq!(
        started["acting_user"]["identity"],
        serde_json::json!({ "issuer": "https://github.com", "subject": ALICE.1 })
    );
}
