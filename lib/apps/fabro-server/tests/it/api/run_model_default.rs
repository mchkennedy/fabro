use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use fabro_config::RunLayer;
use fabro_server::server::build_router;
use fabro_server::test_support::{
    TestAppStateBuilder, build_test_router, default_test_server_settings, test_auth_mode,
};
use fabro_static::EnvVars;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::helpers::{response_json, response_status};

fn run_defaults(source: &str) -> RunLayer {
    let mut document: toml::Table = source.parse().expect("run defaults parse");
    document
        .remove("run")
        .expect("a [run] table")
        .try_into()
        .expect("run defaults parse")
}

/// OpenAI, Anthropic and OpenRouter ready; Gemini listed with no key.
fn builder(run: RunLayer) -> TestAppStateBuilder {
    TestAppStateBuilder::new()
        .env_lookup(|_| None)
        .llm_overlay_toml("[providers.openrouter]\nenabled = true\n")
        .vault_entries([
            (EnvVars::OPENAI_API_KEY, "test-openai-key"),
            (EnvVars::ANTHROPIC_API_KEY, "test-anthropic-key"),
            (EnvVars::OPENROUTER_API_KEY, "test-openrouter-key"),
        ])
        .runtime_settings(default_test_server_settings(), run)
}

fn app_with(run: RunLayer) -> axum::Router {
    build_test_router(builder(run).build())
}

fn request(method: Method, path: &str, body: Option<&Value>, demo: bool) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(crate::helpers::api(path));
    if demo {
        builder = builder.header("x-fabro-demo", "1");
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
    body: Option<&Value>,
    expected: StatusCode,
) -> Value {
    let context = format!("{method} {path}");
    let response = app
        .clone()
        .oneshot(request(method, path, body, false))
        .await
        .expect("the server responds");
    if expected == StatusCode::NO_CONTENT {
        response_status(response, expected, context).await;
        return Value::Null;
    }
    response_json(response, expected, context).await
}

async fn put(app: &axum::Router, provider: &str, model: &str, expected: StatusCode) -> Value {
    send(
        app,
        Method::PUT,
        "/settings/run-model",
        Some(&json!({ "provider": provider, "model": model })),
        expected,
    )
    .await
}

async fn get_default(app: &axum::Router) -> Value {
    send(
        app,
        Method::GET,
        "/settings/run-model",
        None,
        StatusCode::OK,
    )
    .await
}

/// The rows of `GET /models` marked as the default for runs.
async fn run_default_rows(app: &axum::Router) -> Vec<(String, String)> {
    let body = send(
        app,
        Method::GET,
        "/models?page[limit]=100",
        None,
        StatusCode::OK,
    )
    .await;
    let mut rows = Vec::new();
    let mut offset = 0;
    let mut page = body;
    loop {
        for model in page["data"].as_array().expect("models") {
            if model["run_default"] == json!(true) {
                rows.push((
                    model["provider"].as_str().expect("a provider").to_string(),
                    model["id"].as_str().expect("a model id").to_string(),
                ));
            }
        }
        if page["meta"]["has_more"] != json!(true) {
            break;
        }
        offset += 100;
        page = send(
            app,
            Method::GET,
            &format!("/models?page[limit]=100&page[offset]={offset}"),
            None,
            StatusCode::OK,
        )
        .await;
    }
    rows
}

fn detail(body: &Value) -> &str {
    body["errors"][0]["detail"]
        .as_str()
        .expect("an error detail")
}

#[tokio::test]
async fn a_fresh_server_reports_the_automatic_choice_and_marks_one_row() {
    let app = app_with(RunLayer::default());
    let body = get_default(&app).await;
    assert_eq!(body["source"], "automatic");
    assert_eq!(body["configured"], Value::Null);
    assert_eq!(body["ready"], true);
    let provider = body["provider"].as_str().expect("a provider").to_string();
    let model = body["model"].as_str().expect("a model").to_string();
    assert_eq!(
        body["in_use"],
        json!({ "provider": provider, "model": model })
    );
    assert_eq!(run_default_rows(&app).await, vec![(provider, model)]);
}

#[tokio::test]
async fn a_file_value_is_reported_as_from_settings_toml_including_an_alias() {
    let app = app_with(run_defaults(
        "[run.model]\nprovider = \"openai\"\nname = \"gpt-5.4\"\n",
    ));
    let body = get_default(&app).await;
    assert_eq!(body["source"], "settings_file");
    assert_eq!(body["provider"], "openai");
    assert_eq!(body["model"], "gpt-5.4");
    assert_eq!(body["configured"], "openai/gpt-5.4");

    let app = app_with(run_defaults("[run.model]\nname = \"sonnet\"\n"));
    let body = get_default(&app).await;
    assert_eq!(body["source"], "settings_file");
    assert_eq!(body["provider"], "anthropic");
    assert_eq!(body["model"], "claude-sonnet-5.5");
    assert_eq!(body["configured"], "sonnet");
    assert_eq!(run_default_rows(&app).await, vec![(
        "anthropic".to_string(),
        "claude-sonnet-5.5".to_string()
    )]);
}

#[tokio::test]
async fn put_stores_canonical_ids_and_delete_returns_to_the_file() {
    let app = app_with(run_defaults("[run.model]\nname = \"gpt-5.4\"\n"));

    // An alias in the request is stored as the model's id.
    let body = put(&app, "anthropic", "sonnet", StatusCode::OK).await;
    assert_eq!(body["source"], "web");
    assert_eq!(body["provider"], "anthropic");
    assert_eq!(body["model"], "claude-sonnet-5.5");
    assert_eq!(body["configured"], "anthropic/claude-sonnet-5.5");
    assert_eq!(body["ready"], true);
    assert_eq!(get_default(&app).await, body);

    send(
        &app,
        Method::DELETE,
        "/settings/run-model",
        None,
        StatusCode::NO_CONTENT,
    )
    .await;
    let body = get_default(&app).await;
    assert_eq!(body["source"], "settings_file");
    assert_eq!(body["model"], "gpt-5.4");
}

#[tokio::test]
async fn put_refuses_an_unknown_model_and_a_provider_with_no_key() {
    let app = app_with(RunLayer::default());
    let body = put(
        &app,
        "openai",
        "no-such-model",
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert!(detail(&body).contains("no-such-model"), "{body}");
    let body = put(&app, "nowhere", "gpt-5.4", StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(detail(&body).contains("nowhere"), "{body}");
    let gemini = send(
        &app,
        Method::GET,
        "/models?provider=gemini",
        None,
        StatusCode::OK,
    )
    .await;
    let gemini_model = gemini["data"][0]["id"].as_str().expect("a Gemini model");
    let body = put(
        &app,
        "gemini",
        gemini_model,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert!(detail(&body).contains("no working credential"), "{body}");
    assert_eq!(get_default(&app).await["source"], "automatic");
}

/// OpenAI and OpenRouter offer the same model id: only the chosen
/// provider's row is the default.
#[tokio::test]
async fn only_the_chosen_providers_row_is_marked() {
    let app = app_with(RunLayer::default());
    put(&app, "openrouter", "gpt-5.6-sol", StatusCode::OK).await;
    assert_eq!(run_default_rows(&app).await, vec![(
        "openrouter".to_string(),
        "gpt-5.6-sol".to_string()
    )]);
}

#[tokio::test]
async fn the_routes_require_an_authenticated_user() {
    let temp_dir = tempfile::tempdir().expect("a tempdir");
    let state = TestAppStateBuilder::new()
        .active_config_path(temp_dir.path().join("settings.toml"))
        .build();
    let app = build_router(state, test_auth_mode());
    for method in [Method::GET, Method::PUT, Method::DELETE] {
        let body = json!({ "provider": "openai", "model": "gpt-5.4" });
        let response = app
            .clone()
            .oneshot(request(
                method.clone(),
                "/settings/run-model",
                (method == Method::PUT).then_some(&body),
                false,
            ))
            .await
            .expect("the server responds");
        response_status(
            response,
            StatusCode::UNAUTHORIZED,
            format!("{method} /settings/run-model"),
        )
        .await;
    }
}

#[tokio::test]
async fn demo_mode_reads_the_default_and_cannot_change_it() {
    let app = app_with(RunLayer::default());
    let response = app
        .clone()
        .oneshot(request(Method::GET, "/settings/run-model", None, true))
        .await
        .expect("the server responds");
    response_json(response, StatusCode::OK, "demo GET /settings/run-model").await;
    for method in [Method::PUT, Method::DELETE] {
        let body = json!({ "provider": "openai", "model": "gpt-5.4" });
        let response = app
            .clone()
            .oneshot(request(
                method.clone(),
                "/settings/run-model",
                (method == Method::PUT).then_some(&body),
                true,
            ))
            .await
            .expect("the server responds");
        assert_eq!(
            response.status(),
            StatusCode::METHOD_NOT_ALLOWED,
            "demo {method} /settings/run-model"
        );
    }
    assert_eq!(get_default(&app).await["source"], "automatic");
}

#[tokio::test]
async fn only_an_admin_sets_or_resets_the_default_and_everyone_reads_it() {
    use std::sync::Arc;

    use fabro_server::test_support::test_multi_user_server_settings;

    use super::users::{ALICE, BOB, bearer, send as send_as, sign_in, status_of};

    let state = builder(RunLayer::default())
        .runtime_settings(
            test_multi_user_server_settings(&["alice", "bob"], ""),
            RunLayer::default(),
        )
        .build();
    // The first GitHub user to sign in is the admin.
    sign_in(&state, ALICE, true).await;
    sign_in(&state, BOB, false).await;
    let app = build_test_router(Arc::clone(&state));
    let path = crate::helpers::api("/settings/run-model");
    let choice = json!({ "provider": "anthropic", "model": "sonnet" });
    let (alice, bob) = (bearer(ALICE), bearer(BOB));

    let response = send_as(&app, "PUT", &path, Some(&bob), Some(choice.clone())).await;
    assert_eq!(
        status_of(&response),
        StatusCode::FORBIDDEN,
        "bob is not an admin"
    );
    let response = send_as(&app, "DELETE", &path, Some(&bob), None).await;
    assert_eq!(
        status_of(&response),
        StatusCode::FORBIDDEN,
        "bob is not an admin"
    );
    let response = send_as(&app, "GET", &path, Some(&bob), None).await;
    assert_eq!(
        status_of(&response),
        StatusCode::OK,
        "anyone signed in reads it"
    );

    let response = send_as(&app, "PUT", &path, Some(&alice), Some(choice.clone())).await;
    assert_eq!(status_of(&response), StatusCode::OK, "alice is the admin");
    let response = send_as(&app, "DELETE", &path, Some(&alice), None).await;
    assert_eq!(status_of(&response), StatusCode::NO_CONTENT);

    // With no authorization header the request is the dev-token user's.
    let response = send_as(&app, "PUT", &path, None, Some(choice)).await;
    assert_eq!(
        status_of(&response),
        StatusCode::OK,
        "the dev-token user is an admin"
    );
    let response = send_as(&app, "DELETE", &path, None, None).await;
    assert_eq!(status_of(&response), StatusCode::NO_CONTENT);
}
