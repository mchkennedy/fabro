//! Repository hosts and web project setup.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, header};
use fabro_api::types::{
    PaginatedRepoSummaryList, PaginationMeta, ProjectSetupAnalysisAccepted,
    ProjectSetupApplyRequest, ProjectSetupPreviewRequest, RepoHost, RepoHostId, RepoHostList,
    StartProjectSetupAnalysisRequest,
};
use fabro_github::repositories;
use fabro_types::settings::server::GithubIntegrationStrategy;

use super::super::{
    ApiError, AppState, IntoResponse, Json, RequiredUser, Response, Router, StatusCode,
    clamp_page_limit, clamp_page_offset, default_page_limit, get, post,
};
use crate::project_setup::{self, SetupRequest};
use crate::repo_host::{self, GithubRepoHost, RepoHost as Host};

/// Advertised in the analysis's `Retry-After`.
const ANALYSIS_RETRY_AFTER: Duration = Duration::from_secs(1);

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/repo-hosts", get(list_repo_hosts))
        .route("/repos/{host}", get(list_repositories))
        .route("/project-setup/analyses", post(start_analysis))
        .route("/project-setup/analyses/{id}", get(get_analysis))
        .route("/project-setup/preview", post(preview))
        .route("/project-setup/apply", post(apply))
}

pub(in crate::server) fn not_configured() -> ApiError {
    ApiError::with_code(
        StatusCode::SERVICE_UNAVAILABLE,
        "GitHub is not configured on this server. Configure the GitHub integration first.",
        "host_not_configured",
    )
}

/// The GitHub host over the server's current credential, and a key naming
/// that credential for the repository list cache.
pub(in crate::server) async fn github_host(
    state: &AppState,
) -> Result<(Arc<dyn Host>, String), ApiError> {
    if let Some(host) = state.project_setup.host_override() {
        return Ok((host, "override".to_string()));
    }
    let settings = state.server_settings();
    let github = &settings.server.integrations.github;
    let credentials = match state.github_credentials(github).await {
        Ok(Some(credentials)) => credentials,
        Ok(None) => return Err(not_configured()),
        Err(err) => {
            tracing::error!(error = %format!("{err:#}"), "Loading GitHub credentials failed");
            return Err(not_configured());
        }
    };
    let client = state.http_client().map_err(|err| {
        tracing::error!(error = %err, "Building the GitHub HTTP client failed");
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "The server could not reach GitHub.",
        )
    })?;
    let key = format!(
        "{}:{}",
        strategy_name(github.strategy),
        github.app_id.as_deref().unwrap_or_default()
    );
    let host = GithubRepoHost::new(
        credentials,
        state.github_api_base_url.clone(),
        client,
        state.project_setup.scratch_root().join("initial-commits"),
    );
    Ok((Arc::new(host), key))
}

fn strategy_name(strategy: GithubIntegrationStrategy) -> &'static str {
    match strategy {
        GithubIntegrationStrategy::App => "app",
        GithubIntegrationStrategy::Token => "token",
    }
}

async fn list_repo_hosts(_auth: RequiredUser, State(state): State<Arc<AppState>>) -> Response {
    let settings = state.server_settings();
    let github = &settings.server.integrations.github;
    let host = github_host(&state).await.ok();
    let configured = host.is_some();
    let capabilities = host.map_or_else(repo_host::github_capabilities, |(host, _)| {
        host.capabilities()
    });
    let install_url = match github.strategy {
        GithubIntegrationStrategy::App => github
            .slug
            .as_deref()
            .map(repositories::app_installation_url),
        GithubIntegrationStrategy::Token => None,
    };
    Json(RepoHostList {
        data: vec![RepoHost {
            id: RepoHostId::Github,
            name: "GitHub".to_string(),
            configured,
            strategy: Some(strategy_name(github.strategy).to_string()),
            install_url,
            new_repository_url: "https://github.com/new".to_string(),
            capabilities,
        }],
    })
    .into_response()
}

#[derive(serde::Deserialize)]
struct ListRepositoriesParams {
    query:  Option<String>,
    #[serde(rename = "page[limit]", default = "default_page_limit")]
    limit:  u32,
    #[serde(rename = "page[offset]", default)]
    offset: u32,
}

fn parse_host(host: &str) -> Result<RepoHostId, ApiError> {
    match host {
        "github" => Ok(RepoHostId::Github),
        _ => Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "Unknown repository host.",
            "unknown_host",
        )),
    }
}

async fn list_repositories(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(host): Path<String>,
    Query(params): Query<ListRepositoriesParams>,
) -> Result<Response, ApiError> {
    parse_host(&host)?;
    let (host, key) = github_host(&state).await?;
    let limit = clamp_page_limit(params.limit) as usize;
    let offset = clamp_page_offset(params.offset) as usize;
    let (data, has_more, total) = state
        .project_setup
        .list_repositories(host.as_ref(), &key, params.query.as_deref(), limit, offset)
        .await?;
    Ok(Json(PaginatedRepoSummaryList {
        data,
        meta: PaginationMeta {
            has_more,
            total: i64::try_from(total).ok(),
        },
    })
    .into_response())
}

async fn start_analysis(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Json(request): Json<StartProjectSetupAnalysisRequest>,
) -> Result<Response, ApiError> {
    let (host, _) = github_host(&state).await?;
    let started = project_setup::start_analysis(
        &state.project_setup,
        host,
        &request.repository,
        request.branch.as_deref(),
    )
    .await?;
    let location = format!("/api/v1/project-setup/analyses/{}", started.id);
    let mut response = (
        StatusCode::ACCEPTED,
        Json(ProjectSetupAnalysisAccepted {
            id:     started.id,
            status: started.status,
        }),
    )
        .into_response();
    response.headers_mut().insert(
        header::LOCATION,
        HeaderValue::try_from(location).expect("analysis ids are header-safe ASCII"),
    );
    response.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from(ANALYSIS_RETRY_AFTER.as_secs()),
    );
    Ok(response)
}

async fn get_analysis(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let analysis = state.project_setup.analysis(&id).ok_or_else(|| {
        ApiError::with_code(
            StatusCode::NOT_FOUND,
            "The analysis was not found. It may have expired; start a new one.",
            "analysis_not_found",
        )
    })?;
    Ok(Json(analysis).into_response())
}

async fn preview(
    _auth: RequiredUser,
    State(state): State<Arc<AppState>>,
    Json(request): Json<ProjectSetupPreviewRequest>,
) -> Result<Response, ApiError> {
    let (host, _) = github_host(&state).await?;
    let preview = project_setup::preview(
        &state.project_setup,
        host.as_ref(),
        &SetupRequest::from(request),
    )
    .await?;
    Ok(Json(preview).into_response())
}

async fn apply(
    RequiredUser(user): RequiredUser,
    State(state): State<Arc<AppState>>,
    Json(request): Json<ProjectSetupApplyRequest>,
) -> Result<Response, ApiError> {
    let (host, _) = github_host(&state).await?;
    let (request, mode) = SetupRequest::from_apply(request);
    let result = project_setup::apply(
        &state.project_setup,
        host.as_ref(),
        &request,
        mode,
        &user.login,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(result)).into_response())
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    use super::*;
    use crate::project_setup::test_support::{FakeRepoHost, empty_upstream, push_commit};
    use crate::test_support::{build_test_router, test_app_state};

    fn json_request(method: &str, uri: &str, body: &serde_json::Value) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    #[tokio::test]
    async fn the_setup_flow_runs_over_http_with_server_side_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let upstream = empty_upstream(dir.path());
        let head = push_commit(
            &upstream,
            &[(
                "Cargo.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            )],
            &[],
        );
        let state = test_app_state();
        state
            .project_setup
            .set_host_override(Arc::new(FakeRepoHost::new(upstream)));
        let app = build_test_router(Arc::clone(&state));

        let response = app
            .clone()
            .oneshot(json_request(
                "POST",
                "/api/v1/project-setup/analyses",
                &serde_json::json!({"host": "github", "repository": "acme/app"}),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let location = response.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .to_string();
        assert!(response.headers().contains_key(header::RETRY_AFTER));

        let mut analysis = serde_json::Value::Null;
        for _ in 0..400 {
            let response = app
                .clone()
                .oneshot(Request::get(&location).body(Body::empty()).unwrap())
                .await
                .unwrap();
            analysis = fabro_test::expect_axum_json(response, StatusCode::OK, "GET analysis").await;
            if analysis["status"] == "succeeded" || analysis["status"] == "failed" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(analysis["status"], "succeeded", "{analysis}");
        assert_eq!(analysis["head_sha"], head.as_str());

        // A client-supplied profile or file list is refused, not used.
        let mut body = serde_json::json!({
            "host": "github",
            "repository": "acme/app",
            "head_sha": head,
            "pack": "sdlc",
            "gates": {"spec": "required", "architecture": "optional", "pre_pr": "off"},
        });
        for (field, value) in [
            ("profile", serde_json::json!({"ecosystems": []})),
            ("files", serde_json::json!([{"path": "x", "contents": "y"}])),
        ] {
            let mut injected = body.clone();
            injected[field] = value;
            let response = app
                .clone()
                .oneshot(json_request(
                    "POST",
                    "/api/v1/project-setup/preview",
                    &injected,
                ))
                .await
                .unwrap();
            assert!(
                response.status().is_client_error(),
                "{field}: {}",
                response.status()
            );
        }

        let response = app
            .clone()
            .oneshot(json_request("POST", "/api/v1/project-setup/preview", &body))
            .await
            .unwrap();
        let preview = fabro_test::expect_axum_json(response, StatusCode::OK, "preview").await;
        assert_eq!(preview["mode"], "pull_request");
        assert!(preview["files"].as_array().unwrap().len() > 3);

        body["mode"] = serde_json::json!("pull_request");
        let response = app
            .oneshot(json_request("POST", "/api/v1/project-setup/apply", &body))
            .await
            .unwrap();
        let result = fabro_test::expect_axum_json(response, StatusCode::CREATED, "apply").await;
        assert_eq!(result["branch"], "fabro/project-setup");
        assert_eq!(result["pull_request"]["number"], 7);
    }

    #[tokio::test]
    async fn an_unconfigured_server_says_so() {
        let app = build_test_router(test_app_state());
        let response = app
            .clone()
            .oneshot(
                Request::get("/api/v1/repos/github")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = fabro_test::expect_axum_json(
            response,
            StatusCode::SERVICE_UNAVAILABLE,
            "GET /repos/github",
        )
        .await;
        assert_eq!(body["errors"][0]["code"], "host_not_configured");

        let response = app
            .clone()
            .oneshot(
                Request::get("/api/v1/repos/gitlab")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = app
            .oneshot(
                Request::get("/api/v1/repo-hosts")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = fabro_test::expect_axum_json(response, StatusCode::OK, "GET /repo-hosts").await;
        assert_eq!(body["data"][0]["id"], "github");
        assert_eq!(body["data"][0]["configured"], false);
    }
}
