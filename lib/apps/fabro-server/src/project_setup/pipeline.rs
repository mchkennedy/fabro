//! Preview and apply: one pipeline that re-checks the repository, detects it
//! at the analyzed commit, applies the client's command overrides, renders
//! and validates the files, and, for apply, commits them.

use std::fmt::Write as _;

use axum::http::StatusCode;
use fabro_api::types::{
    ProjectSetupApplyRequest, ProjectSetupApplyResult, ProjectSetupDiagnostic, ProjectSetupFile,
    ProjectSetupFileStatus, ProjectSetupMode, ProjectSetupPreview, ProjectSetupPreviewRequest,
    WorkflowDiagnosticSeverity,
};
use fabro_github::repositories::RepositoryHead;
use fabro_scaffold::{
    ChangelogPath, CommandOverride, ExistingFile, Gates, Pack, Profile, RenderedFile, RepoFacts,
    ScaffoldError, ScaffoldRequest, Stack, render,
};
use fabro_types::GitHubRepositorySlug;
use fabro_util::error;
use tokio::task;

use super::analysis::{detect_profile, inspect};
use super::{ProjectSetup, SETUP_BRANCH_PREFIX, SetupError, parse_branch, parse_slug, validate};
use crate::repo_host::{CommitFiles, CommitTarget, OpenPullRequest, RepoHost};

const COMMIT_MESSAGE: &str = "Set up Fabro";
const PULL_REQUEST_TITLE: &str = "Set up Fabro";

/// What the client chose. It never carries a profile or file contents.
#[derive(Debug, Clone)]
pub(crate) struct SetupRequest {
    pub(crate) repository:        String,
    pub(crate) branch:            Option<String>,
    pub(crate) head_sha:          Option<String>,
    pub(crate) pack:              Pack,
    pub(crate) stack:             Option<Stack>,
    pub(crate) gates:             Gates,
    pub(crate) pull_requests:     fabro_scaffold::PullRequests,
    /// Where the release workflow also keeps the changelog; empty means
    /// nowhere.
    pub(crate) changelog_path:    String,
    pub(crate) command_overrides: Vec<CommandOverride>,
    pub(crate) overwrite:         bool,
}

impl From<ProjectSetupPreviewRequest> for SetupRequest {
    fn from(request: ProjectSetupPreviewRequest) -> Self {
        Self {
            repository:        request.repository,
            branch:            request.branch,
            head_sha:          request.head_sha,
            pack:              request.pack,
            stack:             request.stack,
            gates:             request.gates,
            pull_requests:     request.pull_requests.unwrap_or_default(),
            changelog_path:    request.changelog_path.unwrap_or_default(),
            command_overrides: request.command_overrides,
            overwrite:         request.overwrite,
        }
    }
}

impl SetupRequest {
    pub(crate) fn from_apply(request: ProjectSetupApplyRequest) -> (Self, ProjectSetupMode) {
        (
            Self {
                repository:        request.repository,
                branch:            request.branch,
                head_sha:          request.head_sha,
                pack:              request.pack,
                stack:             request.stack,
                gates:             request.gates,
                pull_requests:     request.pull_requests.unwrap_or_default(),
                changelog_path:    request.changelog_path.unwrap_or_default(),
                command_overrides: request.command_overrides,
                overwrite:         request.overwrite,
            },
            request.mode,
        )
    }
}

/// The rendered setup of one repository at one commit.
struct Prepared {
    slug:           GitHubRepositorySlug,
    default_branch: String,
    base_branch:    String,
    head_sha:       Option<String>,
    mode:           ProjectSetupMode,
    profile:        Profile,
    rendered:       Vec<RenderedFile>,
    files:          Vec<ProjectSetupFile>,
    diagnostics:    Vec<ProjectSetupDiagnostic>,
    warnings:       Vec<String>,
}

fn head_moved() -> SetupError {
    SetupError::new(
        StatusCode::CONFLICT,
        "head_moved",
        "The branch moved since it was analyzed. Analyze the repository again.",
    )
}

/// Where the changelog is kept in the repository, when it is.
pub(crate) fn parse_changelog(path: &str) -> Result<Option<ChangelogPath>, SetupError> {
    if path.trim().is_empty() {
        return Ok(None);
    }
    path.parse().map(Some).map_err(|err: ScaffoldError| {
        SetupError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_changelog_path",
            err.to_string(),
        )
    })
}

fn no_longer_empty() -> SetupError {
    SetupError::new(
        StatusCode::CONFLICT,
        "repository_no_longer_empty",
        "The repository gained commits since it was analyzed. Analyze it again.",
    )
}

async fn prepare(
    setup: &ProjectSetup,
    host: &dyn RepoHost,
    request: &SetupRequest,
) -> Result<Prepared, SetupError> {
    let slug = parse_slug(&request.repository)?;
    let branch = parse_branch(request.branch.as_deref())?;
    if request.pack == Pack::Minimal && !request.command_overrides.is_empty() {
        return Err(SetupError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_command_override",
            "The minimal pack has no project commands to override.",
        ));
    }
    let changelog = parse_changelog(&request.changelog_path)?;
    let detail = inspect(setup, host, &slug, branch.as_deref()).await?;
    let base_branch = branch.unwrap_or_else(|| detail.default_branch.clone());
    let (mode, head_sha, mut profile, existing) = match (&detail.head, request.head_sha.as_deref())
    {
        (RepositoryHead::Empty, None) => {
            let profile = Profile {
                ecosystems: request
                    .stack
                    .and_then(Stack::ecosystem)
                    .into_iter()
                    .collect(),
                repo:       RepoFacts {
                    github_remote: true,
                    default_branch: detail.default_branch.clone(),
                    ..RepoFacts::default()
                },
            };
            (ProjectSetupMode::InitialCommit, None, profile, None)
        }
        (RepositoryHead::Empty, Some(_)) => return Err(head_moved()),
        (RepositoryHead::Commit(_), None) => return Err(no_longer_empty()),
        (RepositoryHead::Commit(current), Some(expected)) if current != expected => {
            return Err(head_moved());
        }
        (RepositoryHead::Commit(_), Some(expected)) => {
            let (dir, sha) = setup.checkout(host, &slug, &base_branch).await?;
            if sha != expected {
                return Err(head_moved());
            }
            let default_branch = detail.default_branch.clone();
            let stack = request.stack;
            let (profile, dir) = task::spawn_blocking(move || {
                let mut profile = detect_profile(&dir.path().join("repo"), &default_branch);
                if let Some(stack) = stack {
                    profile.ecosystems = stack.ecosystem().into_iter().collect();
                }
                (profile, dir)
            })
            .await
            .map_err(|_| SetupError::internal("Detecting the repository failed."))?;
            (ProjectSetupMode::PullRequest, Some(sha), profile, Some(dir))
        }
    };
    fabro_scaffold::apply_overrides(&mut profile, &request.command_overrides).map_err(|err| {
        SetupError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_command_override",
            err.to_string(),
        )
    })?;
    let render_profile = match request.pack {
        // The minimal pack is the same for every repository.
        Pack::Minimal => Profile::default(),
        Pack::Sdlc => profile.clone(),
    };
    let rendered = fabro_scaffold::render(&ScaffoldRequest {
        pack:         request.pack,
        project_name: slug.repo().to_string(),
        gates:        request.gates,
        pull_requests: request.pull_requests,
        changelog,
        profile:      render_profile,
    })
    .map_err(|err| {
        tracing::error!(error = %error::collect_chain(&err).join(": "), "Rendering project setup files failed");
        SetupError::internal("The setup files could not be rendered.")
    })?;
    let overwrite = request.overwrite;
    let to_check = rendered.clone();
    let (files, diagnostics) = task::spawn_blocking(move || {
        let files = to_check
            .iter()
            .map(|file| file_status(existing.as_ref(), file, overwrite))
            .collect::<Vec<_>>();
        drop(existing);
        let diagnostics = validate::validate_rendered(&to_check);
        (files, diagnostics)
    })
    .await
    .map_err(|_| SetupError::internal("Checking the setup files failed."))?;
    let diagnostics = diagnostics.map_err(|err| {
        tracing::error!(error = %format!("{err:#}"), "Validating project setup files failed");
        SetupError::internal("The generated workflows could not be checked.")
    })?;
    let files = files.into_iter().collect::<Result<Vec<_>, _>>()?;
    let warnings = match request.pack {
        Pack::Minimal => Vec::new(),
        Pack::Sdlc => render::warnings(&profile),
    };
    let base_branch = match mode {
        ProjectSetupMode::InitialCommit => detail.default_branch.clone(),
        ProjectSetupMode::PullRequest => base_branch,
    };
    Ok(Prepared {
        slug,
        default_branch: detail.default_branch,
        base_branch,
        head_sha,
        mode,
        profile,
        rendered,
        files,
        diagnostics,
        warnings,
    })
}

/// How a rendered file lands on the checkout at `existing`, which is `None`
/// for an empty repository.
fn file_status(
    existing: Option<&tempfile::TempDir>,
    file: &RenderedFile,
    overwrite: bool,
) -> Result<ProjectSetupFile, SetupError> {
    let found = existing.map_or(ExistingFile::Missing, |dir| {
        fabro_scaffold::existing_file(&dir.path().join("repo"), &file.path)
    });
    let (status, existing_contents) = match found {
        ExistingFile::Missing => (ProjectSetupFileStatus::Create, None),
        ExistingFile::File(contents) if overwrite => (ProjectSetupFileStatus::Overwrite, contents),
        ExistingFile::File(contents) => (ProjectSetupFileStatus::Skip, contents),
        ExistingFile::Refused => {
            return Err(SetupError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "unsafe_existing_path",
                format!(
                    "`{}` or one of its parent directories is a symlink or not a regular file, \
                     so project setup will not write it.",
                    file.path
                ),
            ));
        }
    };
    Ok(ProjectSetupFile {
        path: file.path.clone(),
        status,
        contents: file.contents.clone(),
        existing_contents,
    })
}

/// The files the setup would write, without writing anything.
pub(crate) async fn preview(
    setup: &ProjectSetup,
    host: &dyn RepoHost,
    request: &SetupRequest,
) -> Result<ProjectSetupPreview, SetupError> {
    let prepared = prepare(setup, host, request).await?;
    let open_setup_pull_requests = match prepared.mode {
        ProjectSetupMode::InitialCommit => Vec::new(),
        ProjectSetupMode::PullRequest => host
            .open_setup_pull_requests(&prepared.slug, SETUP_BRANCH_PREFIX)
            .await
            .unwrap_or_else(|err| {
                // Only a hint for the review step; the preview stands.
                tracing::warn!(
                    error = %error::collect_chain(&err).join(": "),
                    "Listing open project setup pull requests failed"
                );
                Vec::new()
            }),
    };
    Ok(ProjectSetupPreview {
        repository: prepared.slug.to_string(),
        default_branch: prepared.default_branch,
        base_branch: prepared.base_branch,
        head_sha: prepared.head_sha,
        mode: prepared.mode,
        profile: prepared.profile,
        files: prepared.files,
        diagnostics: prepared.diagnostics,
        warnings: prepared.warnings,
        open_setup_pull_requests,
    })
}

/// Commit the setup: a new branch and a pull request for a repository with
/// commits, or the initial commit of an empty one. The mode must match what
/// the server finds now.
pub(crate) async fn apply(
    setup: &ProjectSetup,
    host: &dyn RepoHost,
    request: &SetupRequest,
    mode: ProjectSetupMode,
    actor: &str,
) -> Result<ProjectSetupApplyResult, SetupError> {
    let prepared = prepare(setup, host, request).await?;
    if prepared.mode != mode {
        return Err(match prepared.mode {
            ProjectSetupMode::PullRequest => no_longer_empty(),
            ProjectSetupMode::InitialCommit => head_moved(),
        });
    }
    if prepared
        .diagnostics
        .iter()
        .any(|entry| entry.diagnostic.severity == WorkflowDiagnosticSeverity::Error)
    {
        return Err(SetupError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
            format!(
                "The generated workflows did not validate, so nothing was written: {}",
                validate::error_lines(&prepared.diagnostics).join("; ")
            ),
        ));
    }
    let to_write = prepared
        .rendered
        .iter()
        .zip(&prepared.files)
        .filter(|(_, file)| file.status != ProjectSetupFileStatus::Skip)
        .map(|(rendered, _)| rendered.clone())
        .collect::<Vec<_>>();
    if to_write.is_empty() {
        return Err(SetupError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "nothing_to_write",
            "Every setup file already exists. Choose to replace existing files to write them.",
        ));
    }
    let paths = to_write
        .iter()
        .map(|file| file.path.clone())
        .collect::<Vec<_>>();
    let result = match mode {
        ProjectSetupMode::InitialCommit => {
            // Confirm emptiness again just before the push; the push itself
            // is never forced, so a commit landing in between makes it fail.
            let detail = host
                .repository(&prepared.slug, None)
                .await
                .map_err(SetupError::host)?;
            if detail.head != RepositoryHead::Empty {
                return Err(no_longer_empty());
            }
            let commit = host
                .commit_files(CommitFiles {
                    slug:    &prepared.slug,
                    files:   &to_write,
                    message: COMMIT_MESSAGE,
                    target:  CommitTarget::InitialCommit {
                        branch: prepared.default_branch.clone(),
                    },
                })
                .await
                .map_err(SetupError::host)?;
            ProjectSetupApplyResult {
                mode,
                repository: prepared.slug.to_string(),
                branch: commit.branch,
                commit_sha: commit.sha,
                pull_request: None,
                files: paths,
            }
        }
        ProjectSetupMode::PullRequest => {
            let base_sha = prepared.head_sha.clone().ok_or_else(head_moved)?;
            let commit = host
                .commit_files(CommitFiles {
                    slug:    &prepared.slug,
                    files:   &to_write,
                    message: COMMIT_MESSAGE,
                    target:  CommitTarget::NewBranch {
                        base_sha,
                        branch_prefix: SETUP_BRANCH_PREFIX.to_string(),
                    },
                })
                .await
                .map_err(SetupError::host)?;
            let body = pull_request_body(&paths, &prepared.warnings);
            let pull_request = host
                .open_pull_request(OpenPullRequest {
                    slug:  &prepared.slug,
                    base:  &prepared.base_branch,
                    head:  &commit.branch,
                    title: PULL_REQUEST_TITLE,
                    body:  &body,
                })
                .await
                .map_err(|err| {
                    let mut error = SetupError::host(err);
                    error.status = StatusCode::BAD_GATEWAY;
                    error.code = "pull_request_failed";
                    error.message = format!(
                        "The files were committed to branch `{}`, but the pull request could \
                         not be opened. Open it on GitHub.",
                        commit.branch
                    );
                    error
                })?;
            ProjectSetupApplyResult {
                mode,
                repository: prepared.slug.to_string(),
                branch: commit.branch,
                commit_sha: commit.sha,
                pull_request: Some(pull_request),
                files: paths,
            }
        }
    };
    tracing::info!(
        actor,
        repository = %prepared.slug,
        mode = ?mode,
        branch = %result.branch,
        files = result.files.len(),
        "Project setup applied"
    );
    Ok(result)
}

fn pull_request_body(paths: &[String], warnings: &[String]) -> String {
    let mut body = String::from(
        "This pull request adds the Fabro project files.\n\nReview the project commands in \
         `.fabro/workflows/_shared/` before merging.\n\nFiles:\n",
    );
    for path in paths {
        let _ = write!(body, "\n- `{path}`");
    }
    if !warnings.is_empty() {
        body.push_str("\n\nCheck:\n");
        for warning in warnings {
            let _ = write!(body, "\n- {warning}");
        }
    }
    body
}
