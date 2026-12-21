//! Project setup from the web: analyze a repository the server's GitHub
//! credential reaches, preview the Fabro files for it, and apply them as a
//! pull request or, for an empty repository, as its initial commit.
//!
//! The server never takes a profile or file contents from the client: each
//! preview and apply detects the repository again at the analyzed commit,
//! applies the client's validated command overrides, and renders the files
//! itself.

mod analysis;
mod pipeline;
pub mod validate;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use fabro_api::types::{ProjectSetupAnalysis, ProjectSetupError, RepoSummary};
use fabro_scaffold::preset;
use fabro_types::GitHubRepositorySlug;
use fabro_util::error;
use tokio::sync::{Mutex as AsyncMutex, OnceCell, Semaphore};
use tokio::{fs, time};

pub(crate) use self::analysis::start_analysis;
pub(crate) use self::pipeline::{SetupRequest, apply, parse_changelog, preview};
use crate::error::ApiError;
use crate::git_checkout::{GitCheckoutSelector, GitIsolation, GitRepoCache, WorktreePrepareInput};
use crate::repo_host::{RepoHost, RepoHostError};

/// The branch name, before any numeric suffix, of a setup pull request.
pub(crate) const SETUP_BRANCH_PREFIX: &str = "fabro/project-setup";

/// The bounds on what project setup takes on.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ProjectSetupLimits {
    /// The largest repository, as the host reports it, that is cloned.
    pub(crate) max_repository_bytes: u64,
    /// Analyses kept at once, finished ones included.
    pub(crate) max_jobs:             usize,
    /// How long a finished analysis can still be read.
    pub(crate) job_ttl:              Duration,
    /// The longest one analysis or checkout may take.
    pub(crate) checkout_timeout:     Duration,
    /// Checkouts running at once.
    pub(crate) concurrent_checkouts: usize,
    /// Repositories listed per host.
    pub(crate) max_listed:           usize,
    /// How long a host's repository list is reused.
    pub(crate) list_ttl:             Duration,
    /// How long an unused cached clone is kept.
    pub(crate) clone_idle:           Duration,
}

impl Default for ProjectSetupLimits {
    fn default() -> Self {
        Self {
            max_repository_bytes: 2 * 1024 * 1024 * 1024,
            max_jobs:             64,
            job_ttl:              Duration::from_mins(30),
            checkout_timeout:     Duration::from_mins(2),
            concurrent_checkouts: 2,
            max_listed:           1000,
            list_ttl:             Duration::from_mins(1),
            clone_idle:           Duration::from_hours(1),
        }
    }
}

/// A failure the client can act on: a status, a stable code and a message
/// that names no credential, URL or git output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SetupError {
    pub(crate) status:  StatusCode,
    pub(crate) code:    &'static str,
    pub(crate) message: String,
}

impl SetupError {
    pub(crate) fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", message)
    }

    pub(crate) fn host(err: RepoHostError) -> Self {
        match err {
            RepoHostError::NotFound => Self::new(
                StatusCode::NOT_FOUND,
                "repository_not_found",
                "The repository was not found, or the server's GitHub credential cannot reach it.",
            ),
            RepoHostError::NoLongerEmpty => Self::new(
                StatusCode::CONFLICT,
                "repository_no_longer_empty",
                "The repository gained commits since it was analyzed. Analyze it again.",
            ),
            RepoHostError::BranchNamesExhausted => Self::new(
                StatusCode::CONFLICT,
                "setup_branch_unavailable",
                "Every setup branch name is taken. Delete old `fabro/project-setup` branches.",
            ),
            RepoHostError::Git(err) => {
                // Only which git step failed is logged: raw git output is
                // never traced.
                tracing::error!(reason = %err, "Project setup git command failed");
                Self::new(
                    StatusCode::BAD_GATEWAY,
                    "host_request_failed",
                    "The request to GitHub failed. Try again.",
                )
            }
            err @ RepoHostError::Upstream(_) => {
                tracing::error!(
                    error = %fabro_redact::redact_string(&error::collect_chain(&err).join(": ")),
                    "Project setup host request failed"
                );
                Self::new(
                    StatusCode::BAD_GATEWAY,
                    "host_request_failed",
                    "The request to GitHub failed. Try again.",
                )
            }
        }
    }
}

impl From<SetupError> for ApiError {
    fn from(err: SetupError) -> Self {
        Self::with_code(err.status, err.message, err.code)
    }
}

impl From<SetupError> for ProjectSetupError {
    fn from(err: SetupError) -> Self {
        Self {
            code:    err.code.to_string(),
            message: err.message,
        }
    }
}

struct AnalysisJob {
    analysis:    ProjectSetupAnalysis,
    finished_at: Option<Instant>,
}

struct ListedRepositories {
    key:        String,
    fetched_at: Instant,
    data:       Arc<[RepoSummary]>,
}

/// The server's project setup state: analysis jobs, the clone cache and the
/// repository list cache.
pub struct ProjectSetup {
    limits:            ProjectSetupLimits,
    jobs:              Mutex<HashMap<String, AnalysisJob>>,
    cache:             GitRepoCache,
    last_used:         Mutex<HashMap<GitHubRepositorySlug, Instant>>,
    checkouts:         Arc<Semaphore>,
    listed:            AsyncMutex<Option<ListedRepositories>>,
    scratch_root:      PathBuf,
    cleared_leftovers: OnceCell<()>,
    #[cfg(test)]
    host_override:     Mutex<Option<Arc<dyn RepoHost>>>,
}

impl ProjectSetup {
    /// State under the server's storage: clones in its cache directory,
    /// checkouts in its scratch directory.
    pub(crate) fn new(cache_root: PathBuf, scratch_root: PathBuf) -> Self {
        // In-crate tests fetch from local bare repositories; the strict
        // options' refusal of local paths is covered in `git_checkout`.
        #[cfg(test)]
        let isolation = GitIsolation::allowing_local_transport();
        #[cfg(not(test))]
        let isolation = GitIsolation::strict();
        Self::with_options(
            cache_root,
            scratch_root,
            isolation,
            ProjectSetupLimits::default(),
        )
    }

    pub(crate) fn with_options(
        cache_root: PathBuf,
        scratch_root: PathBuf,
        isolation: GitIsolation,
        limits: ProjectSetupLimits,
    ) -> Self {
        Self {
            limits,
            jobs: Mutex::new(HashMap::new()),
            cache: GitRepoCache::isolated(cache_root, isolation),
            last_used: Mutex::new(HashMap::new()),
            checkouts: Arc::new(Semaphore::new(limits.concurrent_checkouts)),
            listed: AsyncMutex::new(None),
            scratch_root,
            cleared_leftovers: OnceCell::new(),
            #[cfg(test)]
            host_override: Mutex::new(None),
        }
    }

    pub(crate) fn scratch_root(&self) -> &Path {
        &self.scratch_root
    }

    #[cfg(test)]
    pub(crate) fn set_host_override(&self, host: Arc<dyn RepoHost>) {
        *self.host_override.lock().expect("host override lock") = Some(host);
    }

    #[cfg(test)]
    pub(crate) fn host_override(&self) -> Option<Arc<dyn RepoHost>> {
        self.host_override
            .lock()
            .expect("host override lock")
            .clone()
    }

    #[cfg(not(test))]
    #[expect(
        clippy::unused_self,
        reason = "the test build answers from a fake host here"
    )]
    pub(crate) fn host_override(&self) -> Option<Arc<dyn RepoHost>> {
        None
    }

    /// The repositories `host` reaches whose slug contains `query`, a page
    /// at a time. The host's full list is reused for a minute.
    pub(crate) async fn list_repositories(
        &self,
        host: &dyn RepoHost,
        cache_key: &str,
        query: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<RepoSummary>, bool, usize), SetupError> {
        let data = {
            let mut listed = self.listed.lock().await;
            match listed.as_ref() {
                Some(cached)
                    if cached.key == cache_key
                        && cached.fetched_at.elapsed() < self.limits.list_ttl =>
                {
                    Arc::clone(&cached.data)
                }
                _ => {
                    let data: Arc<[RepoSummary]> = host
                        .list_repositories(self.limits.max_listed)
                        .await
                        .map_err(SetupError::host)?
                        .into();
                    *listed = Some(ListedRepositories {
                        key:        cache_key.to_string(),
                        fetched_at: Instant::now(),
                        data:       Arc::clone(&data),
                    });
                    data
                }
            }
        };
        let needle = query.map(|query| query.trim().to_lowercase());
        let matching: Vec<&RepoSummary> = data
            .iter()
            .filter(|repository| {
                needle
                    .as_deref()
                    .is_none_or(|needle| repository.slug.to_lowercase().contains(needle))
            })
            .collect();
        let total = matching.len();
        let page = matching
            .into_iter()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect::<Vec<_>>();
        let has_more = offset.saturating_add(page.len()) < total;
        Ok((page, has_more, total))
    }

    /// Check out `branch` of `slug` into a new directory under the scratch
    /// root, with every isolation option on, and return it with the commit
    /// it holds. The directory is removed when the returned guard drops.
    pub(crate) async fn checkout(
        &self,
        host: &dyn RepoHost,
        slug: &GitHubRepositorySlug,
        branch: &str,
    ) -> Result<(tempfile::TempDir, String), SetupError> {
        let _permit = Arc::clone(&self.checkouts)
            .acquire_owned()
            .await
            .map_err(|_| SetupError::internal("The checkout queue is closed."))?;
        self.sweep().await;
        fs::create_dir_all(&self.scratch_root)
            .await
            .map_err(|err| {
                tracing::error!(error = %err, "Creating the project setup scratch directory failed");
                SetupError::internal("The server could not prepare a checkout.")
            })?;
        let dir = tempfile::Builder::new()
            .prefix("project-setup-")
            .tempdir_in(&self.scratch_root)
            .map_err(|err| {
                tracing::error!(error = %err, "Creating a project setup checkout directory failed");
                SetupError::internal("The server could not prepare a checkout.")
            })?;
        let worktree = dir.path().join("repo");
        let auth = host.read_auth(slug).await.map_err(SetupError::host)?;
        self.last_used
            .lock()
            .expect("last used lock")
            .insert(slug.clone(), Instant::now());
        let prepared = time::timeout(
            self.limits.checkout_timeout,
            self.cache.prepare_worktree(
                WorktreePrepareInput {
                    repo:         slug,
                    selector:     GitCheckoutSelector::Branch(branch),
                    auth:         auth.as_ref(),
                    worktree_dir: &worktree,
                },
                &host.clone_url(slug),
            ),
        )
        .await;
        match prepared {
            Ok(Ok(sha)) => Ok((dir, sha)),
            Ok(Err(err)) => {
                // Only which git step failed is logged: raw git output is
                // never traced.
                tracing::warn!(reason = %err, "Project setup checkout failed");
                Err(SetupError::new(
                    StatusCode::BAD_GATEWAY,
                    "checkout_failed",
                    "The repository could not be fetched. Try again.",
                ))
            }
            Err(_) => Err(SetupError::new(
                StatusCode::GATEWAY_TIMEOUT,
                "checkout_timed_out",
                "Fetching the repository took too long.",
            )),
        }
    }

    /// Drop finished analyses past their lifetime and cached clones unused
    /// for longer than the idle limit.
    async fn sweep(&self) {
        // Clones and checkouts left by an earlier server process are not in
        // `last_used`, so nothing else would ever remove them.
        self.cleared_leftovers
            .get_or_init(|| async {
                for dir in [self.cache.root(), self.scratch_root.as_path()] {
                    match fs::remove_dir_all(dir).await {
                        Ok(()) => {}
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                        Err(err) => {
                            tracing::warn!(error = %err, "Clearing old project setup files failed");
                        }
                    }
                }
            })
            .await;
        let now = Instant::now();
        self.jobs.lock().expect("jobs lock").retain(|_, job| {
            job.finished_at
                .is_none_or(|finished| now.duration_since(finished) < self.limits.job_ttl)
        });
        let idle: Vec<GitHubRepositorySlug> = {
            let mut last_used = self.last_used.lock().expect("last used lock");
            let idle = last_used
                .iter()
                .filter(|(_, used)| now.duration_since(**used) >= self.limits.clone_idle)
                .map(|(slug, _)| slug.clone())
                .collect::<Vec<_>>();
            for slug in &idle {
                last_used.remove(slug);
            }
            idle
        };
        for slug in idle {
            if let Err(err) = self.cache.evict(&slug).await {
                tracing::warn!(error = %err, "Evicting a cached project setup clone failed");
            }
        }
    }
}

/// `owner/name`, checked the way GitHub names repositories.
pub(crate) fn parse_slug(repository: &str) -> Result<GitHubRepositorySlug, SetupError> {
    let invalid = || {
        SetupError::new(
            StatusCode::BAD_REQUEST,
            "invalid_repository",
            "The repository must be `owner/name`.",
        )
    };
    GitHubRepositorySlug::try_new(repository).ok_or_else(invalid)
}

/// A branch name safe to place in generated files and git commands.
pub(crate) fn is_safe_branch(branch: &str) -> bool {
    !branch.is_empty()
        && branch.len() <= 200
        && branch.split('/').all(|part| {
            preset::is_safe_name(part)
                && !part.starts_with('.')
                && !part.ends_with('.')
                && !part.to_ascii_lowercase().ends_with(".lock")
        })
        && !branch.starts_with('-')
        && !branch.contains(':')
        && !branch.contains("..")
        && !Path::new(branch)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("lock"))
}

pub(crate) fn parse_branch(branch: Option<&str>) -> Result<Option<String>, SetupError> {
    match branch.map(str::trim).filter(|branch| !branch.is_empty()) {
        None => Ok(None),
        Some(branch) if is_safe_branch(branch) => Ok(Some(branch.to_string())),
        Some(_) => Err(SetupError::new(
            StatusCode::BAD_REQUEST,
            "invalid_branch",
            "The branch name holds characters project setup does not accept.",
        )),
    }
}

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod tests;
