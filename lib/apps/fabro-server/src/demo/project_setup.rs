//! Demo project setup: two repositories, one empty and one with Rust and
//! Node code, whose files are rendered for real but never committed.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use fabro_api::types::{
    PaginatedRepoSummaryList, PaginationMeta, ProjectSetupAnalysis, ProjectSetupAnalysisAccepted,
    ProjectSetupAnalysisStatus, ProjectSetupApplyRequest, ProjectSetupApplyResult,
    ProjectSetupFile, ProjectSetupFileStatus, ProjectSetupMode, ProjectSetupPreview,
    ProjectSetupPreviewRequest, ProjectSetupPullRequest, RepoHost, RepoHostCapabilities,
    RepoHostId, RepoHostList, RepoSummary, StartProjectSetupAnalysisRequest,
};
use fabro_scaffold::{Pack, Profile, RepoFacts, ScaffoldRequest, Stack};

use crate::error::ApiError;
use crate::principal_middleware::RequiredUser;
use crate::project_setup::parse_changelog;
use crate::server::AppState;

const EMPTY_REPOSITORY: &str = "acme/greenfield";
const CODE_REPOSITORY: &str = "acme/storefront";
const DEMO_HEAD: &str = "5f1c2d3e4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d";

fn summary(slug: &str, empty: bool) -> RepoSummary {
    let (owner, name) = slug.split_once('/').unwrap_or(("acme", slug));
    RepoSummary {
        slug:           slug.to_string(),
        owner:          owner.to_string(),
        name:           name.to_string(),
        private:        true,
        default_branch: "main".to_string(),
        pushed_at:      Some("2026-01-01T00:00:00Z".to_string()),
        empty_hint:     empty,
        archived:       false,
    }
}

fn demo_profile(repository: &str) -> Option<Profile> {
    (repository == CODE_REPOSITORY).then(|| Profile {
        ecosystems: [Stack::Rust, Stack::Node]
            .into_iter()
            .filter_map(Stack::ecosystem)
            .enumerate()
            .map(|(index, mut ecosystem)| {
                if index == 1 {
                    ecosystem.root = "web".to_string();
                }
                ecosystem
            })
            .collect(),
        repo:       RepoFacts {
            github_remote: true,
            ..RepoFacts::default()
        },
    })
}

fn unknown_repository() -> ApiError {
    ApiError::with_code(
        StatusCode::NOT_FOUND,
        "The repository was not found, or the server's GitHub credential cannot reach it.",
        "repository_not_found",
    )
}

pub(crate) async fn list_repo_hosts(_auth: RequiredUser) -> Response {
    Json(RepoHostList {
        data: vec![RepoHost {
            id:                 RepoHostId::Github,
            name:               "GitHub".to_string(),
            configured:         true,
            strategy:           Some("app".to_string()),
            install_url:        Some(fabro_github::repositories::app_installation_url("fabro")),
            new_repository_url: "https://github.com/new".to_string(),
            capabilities:       RepoHostCapabilities {
                list_repositories: true,
                commit_files:      true,
                pull_requests:     true,
                initial_commit:    true,
            },
        }],
    })
    .into_response()
}

pub(crate) async fn list_repositories(_auth: RequiredUser, Path(_host): Path<String>) -> Response {
    let data = vec![
        summary(CODE_REPOSITORY, false),
        summary(EMPTY_REPOSITORY, true),
    ];
    Json(PaginatedRepoSummaryList {
        meta: PaginationMeta {
            has_more: false,
            total:    Some(2),
        },
        data,
    })
    .into_response()
}

pub(crate) async fn start_analysis(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Json(request): Json<StartProjectSetupAnalysisRequest>,
) -> Response {
    let id = match request.repository.as_str() {
        CODE_REPOSITORY => "demo-storefront",
        EMPTY_REPOSITORY => "demo-greenfield",
        _ => return unknown_repository().into_response(),
    };
    let mut response = (
        StatusCode::ACCEPTED,
        Json(ProjectSetupAnalysisAccepted {
            id:     id.to_string(),
            status: ProjectSetupAnalysisStatus::Queued,
        }),
    )
        .into_response();
    response.headers_mut().insert(
        header::LOCATION,
        HeaderValue::from_str(&format!("/api/v1/project-setup/analyses/{id}"))
            .expect("demo ids are header-safe"),
    );
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(1_u64));
    response
}

pub(crate) async fn get_analysis(_auth: RequiredUser, Path(id): Path<String>) -> Response {
    let repository = match id.as_str() {
        "demo-storefront" => CODE_REPOSITORY,
        "demo-greenfield" => EMPTY_REPOSITORY,
        _ => {
            return ApiError::with_code(
                StatusCode::NOT_FOUND,
                "The analysis was not found. It may have expired; start a new one.",
                "analysis_not_found",
            )
            .into_response();
        }
    };
    let profile = demo_profile(repository);
    let warnings = profile
        .as_ref()
        .map(fabro_scaffold::render::warnings)
        .unwrap_or_default();
    Json(ProjectSetupAnalysis {
        id,
        status: ProjectSetupAnalysisStatus::Succeeded,
        host: RepoHostId::Github,
        repository: repository.to_string(),
        branch: None,
        default_branch: Some("main".to_string()),
        head_sha: profile.as_ref().map(|_| DEMO_HEAD.to_string()),
        empty: Some(profile.is_none()),
        profile,
        warnings,
        existing_fabro_files: Vec::new(),
        error: None,
    })
    .into_response()
}

fn demo_preview(request: &ProjectSetupPreviewRequest) -> Result<ProjectSetupPreview, ApiError> {
    let (mode, mut profile) = match request.repository.as_str() {
        CODE_REPOSITORY => (
            ProjectSetupMode::PullRequest,
            demo_profile(CODE_REPOSITORY).unwrap_or_default(),
        ),
        EMPTY_REPOSITORY => (ProjectSetupMode::InitialCommit, Profile {
            ecosystems: request
                .stack
                .and_then(Stack::ecosystem)
                .into_iter()
                .collect(),
            repo:       RepoFacts {
                github_remote: true,
                ..RepoFacts::default()
            },
        }),
        _ => return Err(unknown_repository()),
    };
    if let Some(stack) = request
        .stack
        .filter(|_| mode == ProjectSetupMode::PullRequest)
    {
        profile.ecosystems = stack.ecosystem().into_iter().collect();
    }
    fabro_scaffold::apply_overrides(&mut profile, &request.command_overrides).map_err(|err| {
        ApiError::with_code(
            StatusCode::UNPROCESSABLE_ENTITY,
            err.to_string(),
            "invalid_command_override",
        )
    })?;
    let changelog = parse_changelog(request.changelog_path.as_deref().unwrap_or_default())?;
    let rendered = fabro_scaffold::render(&ScaffoldRequest {
        pack: request.pack,
        project_name: request
            .repository
            .split_once('/')
            .map_or("project", |(_, name)| name)
            .to_string(),
        gates: request.gates,
        pull_requests: request.pull_requests.unwrap_or_default(),
        changelog,
        profile: match request.pack {
            Pack::Minimal => Profile::default(),
            Pack::Sdlc => profile.clone(),
        },
    })
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The setup files could not be rendered.",
        )
    })?;
    let warnings = match request.pack {
        Pack::Minimal => Vec::new(),
        Pack::Sdlc => fabro_scaffold::render::warnings(&profile),
    };
    Ok(ProjectSetupPreview {
        repository: request.repository.clone(),
        default_branch: "main".to_string(),
        base_branch: "main".to_string(),
        head_sha: (mode == ProjectSetupMode::PullRequest).then(|| DEMO_HEAD.to_string()),
        mode,
        profile,
        files: rendered
            .into_iter()
            .map(|file| ProjectSetupFile {
                path:              file.path,
                status:            ProjectSetupFileStatus::Create,
                contents:          file.contents,
                existing_contents: None,
            })
            .collect(),
        diagnostics: Vec::new(),
        warnings,
        open_setup_pull_requests: Vec::new(),
    })
}

pub(crate) async fn preview(
    _auth: RequiredUser,
    Json(request): Json<ProjectSetupPreviewRequest>,
) -> Response {
    match demo_preview(&request) {
        Ok(preview) => Json(preview).into_response(),
        Err(err) => err.into_response(),
    }
}

pub(crate) async fn apply(
    _auth: RequiredUser,
    Json(request): Json<ProjectSetupApplyRequest>,
) -> Response {
    let preview_request = ProjectSetupPreviewRequest {
        host:              request.host,
        repository:        request.repository.clone(),
        branch:            request.branch.clone(),
        head_sha:          request.head_sha.clone(),
        pack:              request.pack,
        stack:             request.stack,
        gates:             request.gates,
        pull_requests:     request.pull_requests,
        changelog_path:    request.changelog_path.clone(),
        command_overrides: request.command_overrides.clone(),
        overwrite:         request.overwrite,
    };
    let preview = match demo_preview(&preview_request) {
        Ok(preview) => preview,
        Err(err) => return err.into_response(),
    };
    if preview.mode != request.mode {
        return ApiError::with_code(
            StatusCode::CONFLICT,
            "The repository changed since it was analyzed. Analyze it again.",
            "head_moved",
        )
        .into_response();
    }
    let files = preview.files.into_iter().map(|file| file.path).collect();
    let pull_request =
        (request.mode == ProjectSetupMode::PullRequest).then(|| ProjectSetupPullRequest {
            number:   42,
            html_url: format!("https://github.com/{}/pull/42", request.repository),
            title:    "Set up Fabro".to_string(),
            branch:   "fabro/project-setup".to_string(),
        });
    (
        StatusCode::CREATED,
        Json(ProjectSetupApplyResult {
            mode: request.mode,
            repository: request.repository,
            branch: pull_request
                .as_ref()
                .map_or_else(|| "main".to_string(), |pr| pr.branch.clone()),
            commit_sha: "0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e".to_string(),
            pull_request,
            files,
        }),
    )
        .into_response()
}
