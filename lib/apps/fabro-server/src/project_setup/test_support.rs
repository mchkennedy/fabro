//! A fake repository host over a local bare repository, for project setup
//! tests.

#![expect(
    clippy::disallowed_methods,
    reason = "test fixtures build local git repositories synchronously"
)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use fabro_api::types::{ProjectSetupPullRequest, RepoHostCapabilities, RepoHostId, RepoSummary};
use fabro_github::repositories::RepositoryHead;
use fabro_types::GitHubRepositorySlug;

use super::{ProjectSetup, ProjectSetupLimits};
use crate::git_checkout::{GitAuthConfig, GitIsolation};
use crate::repo_host::{
    self, CommitFiles, CommitRef, CommitTarget, OpenPullRequest, RepoDetail, RepoHost,
    RepoHostError,
};

/// A commit the fake host was asked to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecordedCommit {
    pub(crate) target: CommitTarget,
    pub(crate) paths:  Vec<String>,
}

pub(crate) struct FakeRepoHost {
    pub(crate) upstream:      PathBuf,
    pub(crate) size_bytes:    Mutex<u64>,
    pub(crate) repositories:  Vec<RepoSummary>,
    pub(crate) commits:       Mutex<Vec<RecordedCommit>>,
    pub(crate) pull_requests: Mutex<Vec<(String, String)>>,
    pub(crate) list_calls:    Mutex<usize>,
    pub(crate) repo_calls:    Mutex<usize>,
}

impl FakeRepoHost {
    pub(crate) fn new(upstream: PathBuf) -> Self {
        Self {
            upstream,
            size_bytes: Mutex::new(1024),
            repositories: Vec::new(),
            commits: Mutex::new(Vec::new()),
            pull_requests: Mutex::new(Vec::new()),
            list_calls: Mutex::new(0),
            repo_calls: Mutex::new(0),
        }
    }

    pub(crate) fn commits(&self) -> Vec<RecordedCommit> {
        self.commits.lock().unwrap().clone()
    }
}

#[async_trait]
impl RepoHost for FakeRepoHost {
    fn id(&self) -> RepoHostId {
        RepoHostId::Github
    }

    fn capabilities(&self) -> RepoHostCapabilities {
        RepoHostCapabilities {
            list_repositories: true,
            commit_files:      true,
            pull_requests:     true,
            initial_commit:    true,
        }
    }

    async fn list_repositories(&self, limit: usize) -> Result<Vec<RepoSummary>, RepoHostError> {
        *self.list_calls.lock().unwrap() += 1;
        Ok(self.repositories.iter().take(limit).cloned().collect())
    }

    async fn repository(
        &self,
        slug: &GitHubRepositorySlug,
        branch: Option<&str>,
    ) -> Result<RepoDetail, RepoHostError> {
        *self.repo_calls.lock().unwrap() += 1;
        if slug.repo() == "missing" {
            return Err(RepoHostError::NotFound);
        }
        let head = git_output(&self.upstream, &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{}", branch.unwrap_or("main")),
        ])
        .map_or(RepositoryHead::Empty, RepositoryHead::Commit);
        Ok(RepoDetail {
            default_branch: "main".to_string(),
            private: true,
            size_bytes: *self.size_bytes.lock().unwrap(),
            head,
        })
    }

    fn clone_url(&self, _slug: &GitHubRepositorySlug) -> String {
        self.upstream.display().to_string()
    }

    async fn read_auth(
        &self,
        _slug: &GitHubRepositorySlug,
    ) -> Result<Option<GitAuthConfig>, RepoHostError> {
        Ok(None)
    }

    async fn commit_files(&self, request: CommitFiles<'_>) -> Result<CommitRef, RepoHostError> {
        self.commits.lock().unwrap().push(RecordedCommit {
            target: request.target.clone(),
            paths:  request.files.iter().map(|file| file.path.clone()).collect(),
        });
        match &request.target {
            CommitTarget::NewBranch { branch_prefix, .. } => Ok(CommitRef {
                sha:    "c0ffee".to_string(),
                branch: branch_prefix.clone(),
            }),
            CommitTarget::InitialCommit { branch } => {
                let dir = tempfile::tempdir().unwrap();
                fabro_scaffold::write_files(dir.path(), request.files, false).unwrap();
                repo_host::push_initial(
                    dir.path(),
                    &self.upstream.display().to_string(),
                    branch,
                    request.message,
                    None,
                    GitIsolation::allowing_local_transport(),
                )
                .await
            }
        }
    }

    async fn open_setup_pull_requests(
        &self,
        _slug: &GitHubRepositorySlug,
        _branch_prefix: &str,
    ) -> Result<Vec<ProjectSetupPullRequest>, RepoHostError> {
        Ok(Vec::new())
    }

    async fn open_pull_request(
        &self,
        request: OpenPullRequest<'_>,
    ) -> Result<ProjectSetupPullRequest, RepoHostError> {
        self.pull_requests
            .lock()
            .unwrap()
            .push((request.base.to_string(), request.head.to_string()));
        Ok(ProjectSetupPullRequest {
            number:   7,
            html_url: "https://github.com/acme/app/pull/7".to_string(),
            title:    request.title.to_string(),
            branch:   request.head.to_string(),
        })
    }
}

/// Project setup state in `dir`, allowed to fetch from local paths.
pub(crate) fn test_project_setup(dir: &Path) -> Arc<ProjectSetup> {
    Arc::new(ProjectSetup::with_options(
        dir.join("cache"),
        dir.join("scratch"),
        GitIsolation::allowing_local_transport(),
        ProjectSetupLimits::default(),
    ))
}

fn git_output(dir: &Path, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap().trim().to_string();
    (output.status.success() && !text.is_empty()).then_some(text)
}

/// An empty bare repository at `dir/upstream.git`.
pub(crate) fn empty_upstream(dir: &Path) -> PathBuf {
    let upstream = dir.join("upstream.git");
    let status = std::process::Command::new("git")
        .args(["init", "--quiet", "--bare", "--initial-branch=main"])
        .arg(&upstream)
        .status()
        .unwrap();
    assert!(status.success());
    upstream
}

/// Push a commit holding `files` (path, contents) and `links` (path, target)
/// onto `main` of `upstream`, and return its SHA.
pub(crate) fn push_commit(
    upstream: &Path,
    files: &[(&str, &str)],
    links: &[(&str, &str)],
) -> String {
    let work = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(work.path())
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    git(&["init", "--quiet", "--initial-branch=main"]);
    git(&["config", "user.email", "test@fabro.sh"]);
    git(&["config", "user.name", "Fabro Test"]);
    if git_output(upstream, &[
        "rev-parse",
        "--verify",
        "--quiet",
        "refs/heads/main",
    ])
    .is_some()
    {
        git(&["pull", "--quiet", upstream.to_str().unwrap(), "main"]);
    }
    for (path, contents) in files {
        let path = work.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }
    #[cfg(unix)]
    for (path, target) in links {
        std::os::unix::fs::symlink(target, work.path().join(path)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = links;
    git(&["add", "--all"]);
    git(&[
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--quiet",
        "-m",
        "seed",
    ]);
    git(&["push", "--quiet", upstream.to_str().unwrap(), "main"]);
    git_output(upstream, &["rev-parse", "refs/heads/main"]).unwrap()
}

pub(crate) fn upstream_head(upstream: &Path) -> Option<String> {
    git_output(upstream, &[
        "rev-parse",
        "--verify",
        "--quiet",
        "refs/heads/main",
    ])
}
