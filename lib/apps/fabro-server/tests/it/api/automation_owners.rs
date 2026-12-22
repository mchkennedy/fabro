//! The user an automation's scheduled runs act for
//! (`docs/plans/acp-user-credentials.md`, section 5).

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::users::{ALICE, BOB, CAROL, bearer, multi_user_app, send, sign_in, status_of};
use crate::helpers::response_json;

fn automation_body(id: &str) -> Value {
    json!({
        "id": id,
        "name": "Nightly",
        "description": null,
        "environment_id": "default",
        "target": { "kind": "git", "repo": "fabro-sh/fabro", "branch": "main" },
        "workflow": "release",
        "triggers": [{ "type": "schedule", "id": "nightly", "enabled": true, "expression": "0 3 * * *" }]
    })
}

async fn replace(app: &axum::Router, auth: &str, id: &str, revision: &str, name: &str) -> Value {
    let mut body = automation_body(id);
    let object = body.as_object_mut().expect("an object");
    object.remove("id");
    object.insert("name".to_string(), json!(name));
    let request = Request::builder()
        .method("PUT")
        .uri(format!("/api/v1/automations/{id}"))
        .header(header::AUTHORIZATION, auth)
        .header(header::IF_MATCH, format!("\"{revision}\""))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("request builds");
    let response = app.clone().oneshot(request).await.expect("responds");
    response_json(response, StatusCode::OK, "replace automation").await
}

fn owner_login(automation: &Value) -> Option<&str> {
    automation["owner"]["login"].as_str()
}

#[tokio::test]
async fn the_creator_owns_an_automation_and_an_edit_by_anyone_else_clears_it() {
    let (app, state, _dir) = multi_user_app("");
    sign_in(&state, ALICE, false).await;
    sign_in(&state, BOB, false).await;
    let alice = bearer(ALICE);
    let bob = bearer(BOB);

    let response = send(
        &app,
        "POST",
        "/api/v1/automations",
        Some(&alice),
        Some(automation_body("nightly")),
    )
    .await;
    let created = response_json(response, StatusCode::CREATED, "create automation").await;
    assert_eq!(owner_login(&created), Some("alice"));
    assert_eq!(created["owner"]["identity"]["subject"], ALICE.1);

    let revision = created["revision"].as_str().expect("a revision");
    let by_owner = replace(&app, &alice, "nightly", revision, "By Alice").await;
    assert_eq!(owner_login(&by_owner), Some("alice"));

    let revision = by_owner["revision"].as_str().expect("a revision");
    let by_bob = replace(&app, &bob, "nightly", revision, "By Bob").await;
    assert_eq!(by_bob.get("owner"), None, "{by_bob}");
}

#[tokio::test]
async fn run_as_me_makes_only_the_caller_the_owner_and_does_not_change_the_revision() {
    let (app, state, _dir) = multi_user_app("");
    sign_in(&state, ALICE, false).await;
    sign_in(&state, BOB, false).await;
    sign_in(&state, CAROL, false).await;
    let alice = bearer(ALICE);
    let bob = bearer(BOB);
    let carol = bearer(CAROL);

    let response = send(
        &app,
        "POST",
        "/api/v1/automations",
        Some(&alice),
        Some(automation_body("nightly")),
    )
    .await;
    let created = response_json(response, StatusCode::CREATED, "create automation").await;

    let response = send(
        &app,
        "PUT",
        "/api/v1/automations/nightly/owner",
        Some(&bob),
        None,
    )
    .await;
    let taken = response_json(response, StatusCode::OK, "take automation").await;
    assert_eq!(owner_login(&taken), Some("bob"));
    assert_eq!(taken["revision"], created["revision"]);

    // Carol is neither the owner nor an admin.
    let response = send(
        &app,
        "DELETE",
        "/api/v1/automations/nightly/owner",
        Some(&carol),
        None,
    )
    .await;
    assert_eq!(status_of(&response), StatusCode::FORBIDDEN);

    let response = send(
        &app,
        "DELETE",
        "/api/v1/automations/nightly/owner",
        Some(&bob),
        None,
    )
    .await;
    let cleared = response_json(response, StatusCode::OK, "clear automation owner").await;
    assert_eq!(cleared.get("owner"), None, "{cleared}");
    assert_eq!(cleared["revision"], created["revision"]);

    // An admin (the dev-token user) may clear someone else's ownership.
    send(
        &app,
        "PUT",
        "/api/v1/automations/nightly/owner",
        Some(&alice),
        None,
    )
    .await;
    let response = send(
        &app,
        "DELETE",
        "/api/v1/automations/nightly/owner",
        None,
        None,
    )
    .await;
    let cleared = response_json(response, StatusCode::OK, "admin clears owner").await;
    assert_eq!(cleared.get("owner"), None, "{cleared}");
}

#[tokio::test]
async fn a_slack_link_needs_a_token_fabro_made() {
    let (app, state, _dir) = multi_user_app("");
    sign_in(&state, ALICE, false).await;
    let alice = bearer(ALICE);

    let response = send(&app, "GET", "/api/v1/user/slack-link", Some(&alice), None).await;
    let links = response_json(response, StatusCode::OK, "list slack links").await;
    assert_eq!(links, json!({ "data": [] }));

    let response = send(
        &app,
        "POST",
        "/api/v1/user/slack-link/confirm",
        Some(&alice),
        Some(json!({ "token": "not-a-token" })),
    )
    .await;
    assert_eq!(status_of(&response), StatusCode::UNPROCESSABLE_ENTITY);

    let response = send(
        &app,
        "DELETE",
        "/api/v1/user/slack-link",
        Some(&alice),
        None,
    )
    .await;
    assert_eq!(status_of(&response), StatusCode::NO_CONTENT);
}
