//! Repository analysis as a short-lived background job.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use axum::http::StatusCode;
use fabro_api::types::{ProjectSetupAnalysis, ProjectSetupAnalysisStatus};
use fabro_github::repositories::RepositoryHead;
use fabro_scaffold::{Profile, detect, render};
use fabro_types::GitHubRepositorySlug;
use tokio::{task, time};

use super::{AnalysisJob, ProjectSetup, SetupError, is_safe_branch, parse_branch, parse_slug};
use crate::repo_host::{RepoDetail, RepoHost};

/// What a start request answered with: a new job or one already running for
/// the same repository and branch.
#[derive(Debug, Clone)]
pub(crate) struct AnalysisStart {
    pub(crate) id:     String,
    pub(crate) status: ProjectSetupAnalysisStatus,
}

/// Queue an analysis of `repository` at `branch`.
pub(crate) async fn start_analysis(
    setup: &Arc<ProjectSetup>,
    host: Arc<dyn RepoHost>,
    repository: &str,
    branch: Option<&str>,
) -> Result<AnalysisStart, SetupError> {
    let slug = parse_slug(repository)?;
    let branch = parse_branch(branch)?;
    setup.sweep().await;
    let id = {
        let mut jobs = setup.jobs.lock().expect("jobs lock");
        let running = jobs.values().find(|job| {
            job.finished_at.is_none()
                && job
                    .analysis
                    .repository
                    .eq_ignore_ascii_case(&slug.to_string())
                && job.analysis.branch == branch
        });
        if let Some(job) = running {
            return Ok(AnalysisStart {
                id:     job.analysis.id.clone(),
                status: job.analysis.status,
            });
        }
        // Finished analyses only hold results for a client still on the
        // review step; the oldest give way before a new one is refused.
        while jobs.len() >= setup.limits.max_jobs {
            let oldest = jobs
                .iter()
                .filter_map(|(id, job)| job.finished_at.map(|finished| (finished, id.clone())))
                .min();
            match oldest {
                Some((_, id)) => jobs.remove(&id),
                None => break,
            };
        }
        if jobs.len() >= setup.limits.max_jobs {
            return Err(SetupError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_analyses",
                "Too many repository analyses are in progress. Try again shortly.",
            ));
        }
        let id = ulid::Ulid::new().to_string();
        jobs.insert(id.clone(), AnalysisJob {
            analysis:    ProjectSetupAnalysis {
                id:                   id.clone(),
                status:               ProjectSetupAnalysisStatus::Queued,
                host:                 host.id(),
                repository:           slug.to_string(),
                branch:               branch.clone(),
                default_branch:       None,
                head_sha:             None,
                empty:                None,
                profile:              None,
                warnings:             Vec::new(),
                existing_fabro_files: Vec::new(),
                error:                None,
            },
            finished_at: None,
        });
        id
    };
    tracing::info!(analysis = %id, repository = %slug, branch = ?branch, "Project setup analysis started");
    let task_setup = Arc::clone(setup);
    let task_id = id.clone();
    tokio::spawn(async move {
        task_setup.update(&task_id, |analysis| {
            analysis.status = ProjectSetupAnalysisStatus::Running;
        });
        let outcome = time::timeout(
            task_setup.limits.checkout_timeout,
            analyze(&task_setup, host.as_ref(), &slug, branch.as_deref()),
        )
        .await
        .unwrap_or_else(|_| {
            Err(SetupError::new(
                StatusCode::GATEWAY_TIMEOUT,
                "analysis_timed_out",
                "Analyzing the repository took too long.",
            ))
        });
        task_setup.finish(&task_id, outcome);
    });
    Ok(AnalysisStart {
        id,
        status: ProjectSetupAnalysisStatus::Queued,
    })
}

/// What a finished analysis learned.
struct Analyzed {
    default_branch:       String,
    head_sha:             Option<String>,
    profile:              Option<Profile>,
    warnings:             Vec<String>,
    existing_fabro_files: Vec<String>,
}

impl ProjectSetup {
    /// The analysis `id`, when it is still kept.
    pub(crate) fn analysis(&self, id: &str) -> Option<ProjectSetupAnalysis> {
        self.jobs
            .lock()
            .expect("jobs lock")
            .get(id)
            .filter(|job| {
                job.finished_at
                    .is_none_or(|finished| finished.elapsed() < self.limits.job_ttl)
            })
            .map(|job| job.analysis.clone())
    }

    fn update(&self, id: &str, change: impl FnOnce(&mut ProjectSetupAnalysis)) {
        if let Some(job) = self.jobs.lock().expect("jobs lock").get_mut(id) {
            change(&mut job.analysis);
        }
    }

    fn finish(&self, id: &str, outcome: Result<Analyzed, SetupError>) {
        let mut jobs = self.jobs.lock().expect("jobs lock");
        let Some(job) = jobs.get_mut(id) else {
            return;
        };
        job.finished_at = Some(Instant::now());
        let analysis = &mut job.analysis;
        match &outcome {
            Ok(analyzed) => tracing::info!(
                analysis = %id,
                repository = %analysis.repository,
                empty = analyzed.head_sha.is_none(),
                "Project setup analysis finished"
            ),
            Err(err) => tracing::info!(
                analysis = %id,
                repository = %analysis.repository,
                code = err.code,
                "Project setup analysis failed"
            ),
        }
        match outcome {
            Ok(analyzed) => {
                analysis.status = ProjectSetupAnalysisStatus::Succeeded;
                analysis.empty = Some(analyzed.head_sha.is_none());
                analysis.default_branch = Some(analyzed.default_branch);
                analysis.head_sha = analyzed.head_sha;
                analysis.profile = analyzed.profile;
                analysis.warnings = analyzed.warnings;
                analysis.existing_fabro_files = analyzed.existing_fabro_files;
            }
            Err(err) => {
                analysis.status = ProjectSetupAnalysisStatus::Failed;
                analysis.error = Some(err.into());
            }
        }
    }
}

/// The repository facts `host` reports, refused when the repository is too
/// large to clone or its default branch is not a safe name.
pub(super) async fn inspect(
    setup: &ProjectSetup,
    host: &dyn RepoHost,
    slug: &GitHubRepositorySlug,
    branch: Option<&str>,
) -> Result<RepoDetail, SetupError> {
    let detail = host
        .repository(slug, branch)
        .await
        .map_err(SetupError::host)?;
    if detail.size_bytes > setup.limits.max_repository_bytes {
        return Err(SetupError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "repository_too_large",
            format!(
                "The repository is larger than the {} GiB project setup clones. Run `fabro repo \
                 init` in a local checkout instead.",
                setup.limits.max_repository_bytes / (1024 * 1024 * 1024)
            ),
        ));
    }
    if !is_safe_branch(&detail.default_branch) {
        return Err(SetupError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unsupported_default_branch",
            "The repository's default branch name holds characters project setup does not accept.",
        ));
    }
    Ok(detail)
}

/// Detect the repository at `root` as a GitHub repository whose default
/// branch is `default_branch`.
pub(super) fn detect_profile(root: &Path, default_branch: &str) -> Profile {
    let mut profile = detect::detect(root);
    profile.repo.github_remote = true;
    profile.repo.default_branch = default_branch.to_string();
    profile
}

async fn analyze(
    setup: &ProjectSetup,
    host: &dyn RepoHost,
    slug: &GitHubRepositorySlug,
    branch: Option<&str>,
) -> Result<Analyzed, SetupError> {
    let detail = inspect(setup, host, slug, branch).await?;
    let RepositoryHead::Commit(_) = detail.head else {
        return Ok(Analyzed {
            default_branch:       detail.default_branch,
            head_sha:             None,
            profile:              None,
            warnings:             Vec::new(),
            existing_fabro_files: Vec::new(),
        });
    };
    let checkout_branch = branch.unwrap_or(&detail.default_branch).to_string();
    let (dir, sha) = setup.checkout(host, slug, &checkout_branch).await?;
    let default_branch = detail.default_branch.clone();
    let (profile, existing) = task::spawn_blocking(move || {
        let root = dir.path().join("repo");
        let profile = detect_profile(&root, &default_branch);
        let existing = existing_fabro_files(&root);
        drop(dir);
        (profile, existing)
    })
    .await
    .map_err(|_| SetupError::internal("Analyzing the repository failed."))?;
    let warnings = render::warnings(&profile);
    Ok(Analyzed {
        default_branch: detail.default_branch,
        head_sha: Some(sha),
        profile: Some(profile),
        warnings,
        existing_fabro_files: existing,
    })
}

/// The regular files under `.fabro/`, at most 200, reached through no
/// symlink.
fn existing_fabro_files(root: &Path) -> Vec<String> {
    let base = root.join(".fabro");
    match std::fs::symlink_metadata(&base) {
        Ok(metadata) if metadata.is_dir() => {}
        _ => return Vec::new(),
    }
    let mut found = walkdir::WalkDir::new(&base)
        .follow_links(false)
        .max_depth(8)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter_map(|entry| {
            entry
                .path()
                .strip_prefix(root)
                .ok()
                .map(|path| path.to_string_lossy().replace('\\', "/"))
        })
        .take(200)
        .collect::<Vec<_>>();
    found.sort();
    found
}
