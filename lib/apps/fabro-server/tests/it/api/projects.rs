use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use fabro_server::test_support::{TestAppStateBuilder, build_test_router};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::helpers::{api, response_json, response_status};

fn project_app() -> (axum::Router, tempfile::TempDir) {
    let temp_dir = tempfile::tempdir().expect("project test tempdir should be created");
    let state = TestAppStateBuilder::new()
        .active_config_path(temp_dir.path().join("settings.toml"))
        .vault_path(temp_dir.path().join("secrets.json"))
        .build();
    (build_test_router(state), temp_dir)
}

fn request(
    method: Method,
    path: &str,
    if_match: Option<&str>,
    body: Option<&Value>,
) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(api(path));
    if let Some(revision) = if_match {
        builder = builder.header(header::IF_MATCH, format!("\"{revision}\""));
    }
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(value).expect("project fixture should serialize"))
        }
        None => Body::empty(),
    };
    builder.body(body).expect("project request should build")
}

async fn send(app: &axum::Router, request: Request<Body>) -> axum::response::Response {
    app.clone()
        .oneshot(request)
        .await
        .expect("project request should respond")
}

async fn create(app: &axum::Router, repository: &str) -> Value {
    let body = json!({
        "repository": repository,
        "default_branch": "main",
        "environment_id": "default"
    });
    let response = send(app, request(Method::POST, "/projects", None, Some(&body))).await;
    assert!(response.headers().contains_key(header::ETAG));
    response_json(response, StatusCode::CREATED, "POST /api/v1/projects").await
}

#[tokio::test]
async fn create_get_and_find_a_project_by_repository() {
    let (app, _temp_dir) = project_app();
    let created = create(&app, "Acme/Web-App").await;
    assert_eq!(created["id"], "web-app");
    assert_eq!(created["name"], "Web-App");
    assert_eq!(created["repository"], "acme/web-app");
    assert_eq!(
        created["settings"]["trigger_workflows"],
        json!(["brief", "explore"])
    );
    assert_eq!(created["created_by"]["kind"], "user");

    let fetched = response_json(
        send(&app, request(Method::GET, "/projects/web-app", None, None)).await,
        StatusCode::OK,
        "GET /api/v1/projects/web-app",
    )
    .await;
    assert_eq!(fetched, created);

    let found = response_json(
        send(
            &app,
            request(Method::GET, "/projects?repository=ACME/web-app", None, None),
        )
        .await,
        StatusCode::OK,
        "GET /api/v1/projects?repository",
    )
    .await;
    assert_eq!(found, json!({ "data": [created] }));

    let none = response_json(
        send(
            &app,
            request(Method::GET, "/projects?repository=acme/other", None, None),
        )
        .await,
        StatusCode::OK,
        "GET /api/v1/projects?repository unknown",
    )
    .await;
    assert_eq!(none, json!({ "data": [] }));
}

#[tokio::test]
async fn a_repository_registers_once_in_any_letter_case() {
    let (app, _temp_dir) = project_app();
    create(&app, "acme/app").await;
    let body = json!({
        "id": "second",
        "repository": "ACME/APP",
        "default_branch": "main",
        "environment_id": "default"
    });
    let error = response_json(
        send(&app, request(Method::POST, "/projects", None, Some(&body))).await,
        StatusCode::CONFLICT,
        "POST /api/v1/projects duplicate repository",
    )
    .await;
    assert_eq!(error["errors"][0]["code"], "project_repository_exists");
}

#[tokio::test]
async fn a_project_needs_a_docker_or_daytona_environment() {
    let (app, _temp_dir) = project_app();
    for (environment_id, code) in [
        ("missing", "project_environment_not_found"),
        ("local", "project_environment_incompatible"),
    ] {
        let body = json!({
            "repository": "acme/app",
            "default_branch": "main",
            "environment_id": environment_id
        });
        let error = response_json(
            send(&app, request(Method::POST, "/projects", None, Some(&body))).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            "POST /api/v1/projects bad environment",
        )
        .await;
        assert_eq!(error["errors"][0]["code"], code, "{environment_id}");
    }
}

#[tokio::test]
async fn replace_and_delete_need_the_current_revision() {
    let (app, _temp_dir) = project_app();
    let created = create(&app, "acme/app").await;
    let revision = created["revision"].as_str().unwrap().to_string();
    let replacement = json!({
        "name": "The app",
        "default_branch": "trunk",
        "environment_id": "default",
        "settings": { "github": { "label_triggers": true } }
    });

    response_status(
        send(
            &app,
            request(Method::PUT, "/projects/app", None, Some(&replacement)),
        )
        .await,
        StatusCode::PRECONDITION_REQUIRED,
        "PUT /api/v1/projects/app without If-Match",
    )
    .await;

    let replaced = response_json(
        send(
            &app,
            request(
                Method::PUT,
                "/projects/app",
                Some(&revision),
                Some(&replacement),
            ),
        )
        .await,
        StatusCode::OK,
        "PUT /api/v1/projects/app",
    )
    .await;
    assert_eq!(replaced["name"], "The app");
    assert_eq!(replaced["settings"]["github"]["label_triggers"], true);
    assert_eq!(replaced["settings"]["github"]["comment_commands"], true);

    response_status(
        send(
            &app,
            request(
                Method::PUT,
                "/projects/app",
                Some(&revision),
                Some(&replacement),
            ),
        )
        .await,
        StatusCode::CONFLICT,
        "PUT /api/v1/projects/app stale",
    )
    .await;
    response_status(
        send(
            &app,
            request(Method::DELETE, "/projects/app", Some(&revision), None),
        )
        .await,
        StatusCode::CONFLICT,
        "DELETE /api/v1/projects/app stale",
    )
    .await;

    let current = replaced["revision"].as_str().unwrap();
    response_status(
        send(
            &app,
            request(Method::DELETE, "/projects/app", Some(current), None),
        )
        .await,
        StatusCode::NO_CONTENT,
        "DELETE /api/v1/projects/app",
    )
    .await;
    response_status(
        send(&app, request(Method::GET, "/projects/app", None, None)).await,
        StatusCode::NOT_FOUND,
        "GET /api/v1/projects/app after delete",
    )
    .await;
}

#[tokio::test]
async fn project_runs_list_and_the_runs_filter_need_a_known_project() {
    let (app, _temp_dir) = project_app();
    create(&app, "acme/app").await;
    let runs = response_json(
        send(&app, request(Method::GET, "/projects/app/runs", None, None)).await,
        StatusCode::OK,
        "GET /api/v1/projects/app/runs",
    )
    .await;
    assert_eq!(runs["data"], json!([]));
    let filtered = response_json(
        send(&app, request(Method::GET, "/runs?project=app", None, None)).await,
        StatusCode::OK,
        "GET /api/v1/runs?project=app",
    )
    .await;
    assert_eq!(filtered["data"], json!([]));

    response_status(
        send(
            &app,
            request(Method::GET, "/projects/unknown/runs", None, None),
        )
        .await,
        StatusCode::NOT_FOUND,
        "GET /api/v1/projects/unknown/runs",
    )
    .await;
    response_status(
        send(
            &app,
            request(Method::GET, "/runs?project=unknown", None, None),
        )
        .await,
        StatusCode::NOT_FOUND,
        "GET /api/v1/runs?project=unknown",
    )
    .await;
}

#[tokio::test]
async fn attention_lists_are_empty_without_waiting_runs_and_need_a_known_project() {
    let (app, _temp_dir) = project_app();
    create(&app, "acme/web-app").await;

    for path in [
        "/projects/web-app/attention",
        "/projects/web-app/attention?mine=true",
        "/attention",
        "/attention?mine=true",
    ] {
        let body = response_json(
            send(&app, request(Method::GET, path, None, None)).await,
            StatusCode::OK,
            path,
        )
        .await;
        assert_eq!(body, json!({"data": []}), "{path}");
    }

    response_status(
        send(
            &app,
            request(Method::GET, "/projects/missing/attention", None, None),
        )
        .await,
        StatusCode::NOT_FOUND,
        "GET /api/v1/projects/missing/attention",
    )
    .await;
}
