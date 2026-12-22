//! The users of a server and who is an admin (`/users`, `/auth/me`).

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::Utc;
use fabro_config::RunLayer;
use fabro_server::server::AppState;
use fabro_server::test_support::{
    TestAppStateBuilder, build_test_router, test_github_user_bearer,
    test_multi_user_server_settings,
};
use fabro_types::IdpIdentity;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::helpers::response_json;

/// A server with the dev token and GitHub sign-in, allowing `alice`, `bob`
/// and `carol`; `extra` goes under `[server.auth]`.
pub(crate) fn multi_user_app(extra: &str) -> (axum::Router, Arc<AppState>, tempfile::TempDir) {
    let temp_dir = tempfile::tempdir().expect("a tempdir");
    let state = TestAppStateBuilder::new()
        .runtime_settings(
            test_multi_user_server_settings(&["alice", "bob", "carol"], extra),
            RunLayer::default(),
        )
        .active_config_path(temp_dir.path().join("settings.toml"))
        .vault_path(temp_dir.path().join("secrets.json"))
        .build();
    let app = build_test_router(Arc::clone(&state));
    (app, state, temp_dir)
}

pub(crate) fn github(subject: &str) -> IdpIdentity {
    IdpIdentity::new("https://github.com", subject).expect("test identity is valid")
}

/// The users of the tests: login and numeric GitHub id.
pub(crate) const ALICE: (&str, &str) = ("alice", "1001");
pub(crate) const BOB: (&str, &str) = ("bob", "1002");
pub(crate) const CAROL: (&str, &str) = ("carol", "1003");

pub(crate) fn bearer(user: (&str, &str)) -> String {
    test_github_user_bearer(user.1, user.0)
}

/// Record that `user` signed in through GitHub, as both sign-in paths do,
/// with the first-user rule applying when `admins` names nobody.
pub(crate) async fn sign_in(state: &AppState, user: (&str, &str), may_become_first_admin: bool) {
    state
        .test_user_store()
        .record_sign_in(&github(user.1), user.0, Utc::now(), may_become_first_admin)
        .await
        .expect("the sign-in is recorded");
}

pub(crate) fn status_of(response: &axum::response::Response) -> StatusCode {
    response.status()
}

pub(crate) async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    auth: Option<&str>,
    body: Option<Value>,
) -> axum::response::Response {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(auth) = auth {
        builder = builder.header(header::AUTHORIZATION, auth);
    }
    let request = match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => builder.body(Body::empty()),
    }
    .expect("request builds");
    app.clone().oneshot(request).await.expect("responds")
}

#[tokio::test]
async fn auth_me_says_who_is_an_admin() {
    let (app, state, _dir) = multi_user_app("");
    sign_in(&state, ALICE, true).await;
    sign_in(&state, BOB, true).await;

    let dev = response_json(
        send(&app, "GET", "/api/v1/auth/me", None, None).await,
        StatusCode::OK,
        "dev",
    )
    .await;
    assert_eq!(dev["is_admin"], true, "the dev-token user is an admin");
    let alice = response_json(
        send(&app, "GET", "/api/v1/auth/me", Some(&bearer(ALICE)), None).await,
        StatusCode::OK,
        "alice",
    )
    .await;
    assert_eq!(alice["is_admin"], true, "the first GitHub user is an admin");
    let bob = response_json(
        send(&app, "GET", "/api/v1/auth/me", Some(&bearer(BOB)), None).await,
        StatusCode::OK,
        "bob",
    )
    .await;
    assert_eq!(bob["is_admin"], false);
}

#[tokio::test]
async fn a_login_in_admins_is_an_admin_without_a_row() {
    let (app, _state, _dir) = multi_user_app(r#"admins = ["carol"]"#);
    let carol = response_json(
        send(&app, "GET", "/api/v1/auth/me", Some(&bearer(CAROL)), None).await,
        StatusCode::OK,
        "carol",
    )
    .await;
    assert_eq!(carol["is_admin"], true);
}

#[tokio::test]
async fn only_an_admin_lists_users_and_grants_admin() {
    let (app, state, _dir) = multi_user_app("");
    sign_in(&state, ALICE, true).await;
    sign_in(&state, BOB, true).await;

    assert_eq!(
        status_of(&send(&app, "GET", "/api/v1/users", Some(&bearer(BOB)), None).await),
        StatusCode::FORBIDDEN
    );
    let grant = json!({ "issuer": "https://github.com", "subject": BOB.1, "admin": true });
    assert_eq!(
        status_of(
            &send(
                &app,
                "PUT",
                "/api/v1/users/admin",
                Some(&bearer(BOB)),
                Some(grant.clone())
            )
            .await
        ),
        StatusCode::FORBIDDEN
    );

    let users = response_json(
        send(&app, "GET", "/api/v1/users", Some(&bearer(ALICE)), None).await,
        StatusCode::OK,
        "list users",
    )
    .await;
    let logins: Vec<_> = users["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|user| (user["login"].clone(), user["admin_source"].clone()))
        .collect();
    assert_eq!(logins, [
        (json!("alice"), json!("row")),
        (json!("bob"), json!("none"))
    ]);

    // The last admin by row cannot be revoked.
    let revoke_alice =
        json!({ "issuer": "https://github.com", "subject": ALICE.1, "admin": false });
    assert_eq!(
        status_of(
            &send(
                &app,
                "PUT",
                "/api/v1/users/admin",
                Some(&bearer(ALICE)),
                Some(revoke_alice.clone())
            )
            .await
        ),
        StatusCode::CONFLICT
    );
    let bob = response_json(
        send(
            &app,
            "PUT",
            "/api/v1/users/admin",
            Some(&bearer(ALICE)),
            Some(grant),
        )
        .await,
        StatusCode::OK,
        "grant bob",
    )
    .await;
    assert_eq!(bob["is_admin"], true);
    assert_eq!(
        status_of(
            &send(
                &app,
                "PUT",
                "/api/v1/users/admin",
                Some(&bearer(BOB)),
                Some(revoke_alice)
            )
            .await
        ),
        StatusCode::OK
    );
    let unknown = json!({ "issuer": "https://github.com", "subject": "9999", "admin": true });
    assert_eq!(
        status_of(
            &send(
                &app,
                "PUT",
                "/api/v1/users/admin",
                Some(&bearer(BOB)),
                Some(unknown)
            )
            .await
        ),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn the_dev_token_user_is_not_the_first_user() {
    let (app, state, _dir) = multi_user_app("");
    // The dev user signs in first; it never takes the first-admin row.
    state
        .test_user_store()
        .record_sign_in(
            &IdpIdentity::new("fabro:dev", "dev").unwrap(),
            "dev",
            Utc::now(),
            false,
        )
        .await
        .unwrap();
    sign_in(&state, ALICE, true).await;
    let alice = response_json(
        send(&app, "GET", "/api/v1/auth/me", Some(&bearer(ALICE)), None).await,
        StatusCode::OK,
        "alice",
    )
    .await;
    assert_eq!(alice["is_admin"], true);
}
