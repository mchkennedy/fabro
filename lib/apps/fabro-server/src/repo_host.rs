//! The provider seam for project setup: a narrow trait over the repository
//! host, and its GitHub implementation.
//!
//! Clone, detection, rendering and validation are provider neutral and live
//! in [`crate::project_setup`]; a second host adds an implementation of
//! [`RepoHost`], not a redesign. A host without a commit API can implement
//! [`RepoHost::commit_files`] with clone-and-push.

use std::path::PathBuf;

use async_trait::async_trait;
use fabro_api::types::{ProjectSetupPullRequest, RepoHostCapabilities, RepoHostId, RepoSummary};
use fabro_github::repositories::{self, CreateRefOutcome, GitHubRepository, RepositoryHead};
use fabro_github::{GitHubContext, GitHubCredentials};
use fabro_scaffold::RenderedFile;
use fabro_types::{GitHubRepositorySlug, GitIdentity};
use tokio::{fs, task};

use crate::git_checkout::{self, CommitIdentity, GitAuthConfig, GitCheckoutError, GitIsolation};

/// How many suffixed setup branch names are tried before giving up.
const MAX_BRANCH_ATTEMPTS: usize = 20;

/// A failure talking to a repository host.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RepoHostError {
    /// The repository does not exist or the credential cannot reach it.
    #[error("the repository was not found or the server's credential cannot reach it")]
    NotFound,
    /// An initial commit found the default branch already populated.
    #[error("the repository is no longer empty")]
    NoLongerEmpty,
    #[error("no free setup branch name was found after {MAX_BRANCH_ATTEMPTS} attempts")]
    BranchNamesExhausted,
    #[error("the host request failed")]
    Upstream(#[source] anyhow::Error),
    #[error("the initial commit failed")]
    Git(#[source] GitCheckoutError),
}

/// What the host says about one repository and one of its branches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RepoDetail {
    pub(crate) default_branch: String,
    pub(crate) private:        bool,
    /// Stored size in bytes, as the host reports it.
    pub(crate) size_bytes:     u64,
    /// The newest commit of the requested branch, or [`RepositoryHead::Empty`].
    pub(crate) head:           RepositoryHead,
}

/// Where [`RepoHost::commit_files`] puts the commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CommitTarget {
    /// A new branch named `branch_prefix`, or `branch_prefix-N` when taken,
    /// whose commit has `base_sha` as its parent. No existing branch is
    /// touched.
    NewBranch {
        base_sha:      String,
        branch_prefix: String,
    },
    /// The root commit of `branch` in an empty repository.
    InitialCommit { branch: String },
}

pub(crate) struct CommitFiles<'a> {
    pub(crate) slug:    &'a GitHubRepositorySlug,
    pub(crate) files:   &'a [RenderedFile],
    pub(crate) message: &'a str,
    pub(crate) target:  CommitTarget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommitRef {
    pub(crate) sha:    String,
    pub(crate) branch: String,
}

pub(crate) struct OpenPullRequest<'a> {
    pub(crate) slug:  &'a GitHubRepositorySlug,
    pub(crate) base:  &'a str,
    pub(crate) head:  &'a str,
    pub(crate) title: &'a str,
    pub(crate) body:  &'a str,
}

#[async_trait]
pub(crate) trait RepoHost: Send + Sync {
    fn id(&self) -> RepoHostId;

    fn capabilities(&self) -> RepoHostCapabilities;

    /// Every repository the credential reaches, up to `limit`.
    async fn list_repositories(&self, limit: usize) -> Result<Vec<RepoSummary>, RepoHostError>;

    /// The repository and the head of `branch` (the default branch when
    /// `None`), decided through the API without cloning.
    async fn repository(
        &self,
        slug: &GitHubRepositorySlug,
        branch: Option<&str>,
    ) -> Result<RepoDetail, RepoHostError>;

    /// The URL to fetch from. It never carries a credential.
    fn clone_url(&self, slug: &GitHubRepositorySlug) -> String;

    /// Read-only credentials for fetching, passed to git through its
    /// environment.
    async fn read_auth(
        &self,
        slug: &GitHubRepositorySlug,
    ) -> Result<Option<GitAuthConfig>, RepoHostError>;

    async fn commit_files(&self, request: CommitFiles<'_>) -> Result<CommitRef, RepoHostError>;

    /// Open pull requests from an earlier setup branch.
    async fn open_setup_pull_requests(
        &self,
        slug: &GitHubRepositorySlug,
        branch_prefix: &str,
    ) -> Result<Vec<ProjectSetupPullRequest>, RepoHostError>;

    async fn open_pull_request(
        &self,
        request: OpenPullRequest<'_>,
    ) -> Result<ProjectSetupPullRequest, RepoHostError>;
}

/// The GitHub host, over the server's configured credential.
pub(crate) struct GithubRepoHost {
    credentials:  GitHubCredentials,
    base_url:     String,
    client:       fabro_http::HttpClient,
    /// Where an initial commit is assembled before it is pushed.
    scratch_root: PathBuf,
    isolation:    GitIsolation,
}

impl GithubRepoHost {
    pub(crate) fn new(
        credentials: GitHubCredentials,
        base_url: String,
        client: fabro_http::HttpClient,
        scratch_root: PathBuf,
    ) -> Self {
        Self {
            credentials,
            base_url,
            client,
            scratch_root,
            isolation: GitIsolation::strict(),
        }
    }

    async fn token(
        &self,
        slug: &GitHubRepositorySlug,
        permissions: serde_json::Value,
    ) -> Result<String, RepoHostError> {
        self.credentials
            .resolve_bearer_token(
                &self.client,
                slug.owner(),
                slug.repo(),
                &self.base_url,
                permissions,
            )
            .await
            .map_err(|err| {
                // An App that is not installed on the repository cannot
                // mint a token for it: to the user that is "out of reach".
                if format!("{err:#}").contains("is not installed") {
                    RepoHostError::NotFound
                } else {
                    RepoHostError::Upstream(err)
                }
            })
    }

    async fn commit_to_new_branch(
        &self,
        request: &CommitFiles<'_>,
        base_sha: &str,
        branch_prefix: &str,
    ) -> Result<CommitRef, RepoHostError> {
        let slug = request.slug;
        let (owner, repo) = (slug.owner(), slug.repo());
        let token = self
            .token(slug, serde_json::json!({ "contents": "write" }))
            .await?;
        let base = self.base_url.as_str();
        let client = &self.client;
        let base_tree =
            repositories::commit_tree_sha_with_client(client, base, &token, owner, repo, base_sha)
                .await
                .map_err(RepoHostError::Upstream)?;
        let mut entries = Vec::with_capacity(request.files.len());
        for file in request.files {
            let blob = repositories::create_blob_with_client(
                client,
                base,
                &token,
                owner,
                repo,
                &file.contents,
            )
            .await
            .map_err(RepoHostError::Upstream)?;
            entries.push((file.path.clone(), blob));
        }
        let tree = repositories::create_tree_with_client(
            client,
            base,
            &token,
            owner,
            repo,
            Some(&base_tree),
            &entries,
        )
        .await
        .map_err(RepoHostError::Upstream)?;
        // No author: a commit made with an App installation token is then
        // attributed to, and verified for, the App.
        let sha = repositories::create_commit_with_client(
            client,
            base,
            &token,
            owner,
            repo,
            request.message,
            &tree,
            &[base_sha.to_string()],
            None,
        )
        .await
        .map_err(RepoHostError::Upstream)?;
        for branch in branch_candidates(branch_prefix) {
            match repositories::create_branch_ref_with_client(
                client, base, &token, owner, repo, &branch, &sha,
            )
            .await
            .map_err(RepoHostError::Upstream)?
            {
                CreateRefOutcome::Created => return Ok(CommitRef { sha, branch }),
                CreateRefOutcome::AlreadyExists => {}
            }
        }
        Err(RepoHostError::BranchNamesExhausted)
    }

    async fn initial_commit(
        &self,
        request: &CommitFiles<'_>,
        branch: &str,
    ) -> Result<CommitRef, RepoHostError> {
        let credentials = fabro_github::resolve_clone_credentials(
            &GitHubContext::with_http_client(
                &self.credentials,
                &self.base_url,
                self.client.clone(),
            ),
            request.slug.owner(),
            request.slug.repo(),
        )
        .await
        .map_err(RepoHostError::Upstream)?;
        let auth = GitAuthConfig::new(&credentials);
        fs::create_dir_all(&self.scratch_root)
            .await
            .map_err(|err| RepoHostError::Upstream(anyhow::Error::new(err)))?;
        let dir = tempfile::Builder::new()
            .prefix("initial-commit-")
            .tempdir_in(&self.scratch_root)
            .map_err(|err| RepoHostError::Upstream(anyhow::Error::new(err)))?;
        let root = dir.path().to_path_buf();
        let files = request.files.to_vec();
        task::spawn_blocking(move || fabro_scaffold::write_files(&root, &files, false))
            .await
            .map_err(|err| RepoHostError::Upstream(anyhow::Error::new(err)))?
            .map_err(|err| RepoHostError::Upstream(anyhow::Error::new(err)))?;
        push_initial(
            dir.path(),
            &self.clone_url(request.slug),
            branch,
            request.message,
            Some(&auth),
            self.isolation,
        )
        .await
    }
}

/// Commit and push a filled directory as the initial commit of `branch`.
/// A rejected push means the branch gained commits: never forced.
pub(crate) async fn push_initial(
    dir: &std::path::Path,
    remote_url: &str,
    branch: &str,
    message: &str,
    auth: Option<&GitAuthConfig>,
    isolation: GitIsolation,
) -> Result<CommitRef, RepoHostError> {
    let identity = CommitIdentity {
        name:  GitIdentity::DEFAULT_NAME,
        email: GitIdentity::DEFAULT_EMAIL,
    };
    match git_checkout::push_initial_commit(
        dir, remote_url, branch, message, &identity, auth, isolation,
    )
    .await
    {
        Ok(sha) => Ok(CommitRef {
            sha,
            branch: branch.to_string(),
        }),
        Err(GitCheckoutError::Push { source }) if source.is_push_rejection() => {
            Err(RepoHostError::NoLongerEmpty)
        }
        Err(err) => Err(RepoHostError::Git(err)),
    }
}

/// What the GitHub host can do: everything project setup needs.
pub(crate) fn github_capabilities() -> RepoHostCapabilities {
    RepoHostCapabilities {
        list_repositories: true,
        commit_files:      true,
        pull_requests:     true,
        initial_commit:    true,
    }
}

fn branch_candidates(prefix: &str) -> impl Iterator<Item = String> + '_ {
    (1..=MAX_BRANCH_ATTEMPTS).map(move |attempt| {
        if attempt == 1 {
            prefix.to_string()
        } else {
            format!("{prefix}-{attempt}")
        }
    })
}

fn summary(repository: GitHubRepository) -> RepoSummary {
    RepoSummary {
        slug:           repository.full_name,
        owner:          repository.owner.login,
        name:           repository.name,
        private:        repository.private,
        default_branch: repository.default_branch,
        pushed_at:      repository.pushed_at,
        empty_hint:     repository.size == 0,
        archived:       repository.archived,
    }
}

#[async_trait]
impl RepoHost for GithubRepoHost {
    fn id(&self) -> RepoHostId {
        RepoHostId::Github
    }

    fn capabilities(&self) -> RepoHostCapabilities {
        github_capabilities()
    }

    async fn list_repositories(&self, limit: usize) -> Result<Vec<RepoSummary>, RepoHostError> {
        let base = self.base_url.as_str();
        let client = &self.client;
        let mut found = match &self.credentials {
            GitHubCredentials::App(app) => {
                let jwt = fabro_github::sign_app_jwt(&app.app_id, &app.private_key_pem)
                    .map_err(RepoHostError::Upstream)?;
                let installations =
                    repositories::list_app_installations_with_client(client, base, &jwt, limit)
                        .await
                        .map_err(RepoHostError::Upstream)?;
                let mut found = Vec::new();
                for installation in installations {
                    if found.len() >= limit {
                        break;
                    }
                    let token =
                        repositories::create_installation_token_for_installation_with_client(
                            client,
                            base,
                            &jwt,
                            installation.id,
                            serde_json::json!({ "metadata": "read" }),
                        )
                        .await
                        .map_err(RepoHostError::Upstream)?;
                    found.extend(
                        repositories::list_installation_repositories_with_client(
                            client,
                            base,
                            &token.token,
                            limit - found.len(),
                        )
                        .await
                        .map_err(RepoHostError::Upstream)?,
                    );
                }
                found
            }
            GitHubCredentials::Pat(token) => {
                repositories::list_user_repositories_with_client(client, base, token, limit)
                    .await
                    .map_err(RepoHostError::Upstream)?
            }
            GitHubCredentials::Installation(token) => {
                let token = token.valid_token().map_err(RepoHostError::Upstream)?;
                repositories::list_installation_repositories_with_client(client, base, token, limit)
                    .await
                    .map_err(RepoHostError::Upstream)?
            }
        };
        // Newest push first; RFC 3339 timestamps sort as text.
        found.sort_by(|a, b| b.pushed_at.cmp(&a.pushed_at));
        found.truncate(limit);
        Ok(found.into_iter().map(summary).collect())
    }

    async fn repository(
        &self,
        slug: &GitHubRepositorySlug,
        branch: Option<&str>,
    ) -> Result<RepoDetail, RepoHostError> {
        let token = self
            .token(slug, serde_json::json!({ "contents": "read" }))
            .await?;
        let base = self.base_url.as_str();
        let repository = repositories::repository_with_client(
            &self.client,
            base,
            &token,
            slug.owner(),
            slug.repo(),
        )
        .await
        .map_err(RepoHostError::Upstream)?
        .ok_or(RepoHostError::NotFound)?;
        let head = repositories::repository_head_with_client(
            &self.client,
            base,
            &token,
            slug.owner(),
            slug.repo(),
            branch,
        )
        .await
        .map_err(RepoHostError::Upstream)?;
        Ok(RepoDetail {
            default_branch: repository.default_branch,
            private: repository.private,
            size_bytes: repository.size.saturating_mul(1024),
            head,
        })
    }

    fn clone_url(&self, slug: &GitHubRepositorySlug) -> String {
        git_checkout::github_clone_url(slug)
    }

    async fn read_auth(
        &self,
        slug: &GitHubRepositorySlug,
    ) -> Result<Option<GitAuthConfig>, RepoHostError> {
        git_checkout::resolve_git_read_auth_config(
            Some(&self.credentials),
            slug,
            &self.base_url,
            Some(self.client.clone()),
        )
        .await
        .map_err(RepoHostError::Upstream)
    }

    async fn commit_files(&self, request: CommitFiles<'_>) -> Result<CommitRef, RepoHostError> {
        match &request.target {
            CommitTarget::NewBranch {
                base_sha,
                branch_prefix,
            } => {
                self.commit_to_new_branch(&request, base_sha, branch_prefix)
                    .await
            }
            CommitTarget::InitialCommit { branch } => self.initial_commit(&request, branch).await,
        }
    }

    async fn open_setup_pull_requests(
        &self,
        slug: &GitHubRepositorySlug,
        branch_prefix: &str,
    ) -> Result<Vec<ProjectSetupPullRequest>, RepoHostError> {
        let token = self
            .token(
                slug,
                serde_json::json!({ "contents": "read", "pull_requests": "read" }),
            )
            .await?;
        let found = repositories::list_open_pull_requests_with_head_prefix_with_client(
            &self.client,
            &self.base_url,
            &token,
            slug.owner(),
            slug.repo(),
            branch_prefix,
        )
        .await
        .map_err(RepoHostError::Upstream)?;
        Ok(found
            .into_iter()
            .map(|pull_request| ProjectSetupPullRequest {
                number:   i64::try_from(pull_request.number).unwrap_or(i64::MAX),
                html_url: pull_request.html_url,
                title:    pull_request.title,
                branch:   pull_request.head_ref,
            })
            .collect())
    }

    async fn open_pull_request(
        &self,
        request: OpenPullRequest<'_>,
    ) -> Result<ProjectSetupPullRequest, RepoHostError> {
        let context =
            GitHubContext::with_http_client(&self.credentials, &self.base_url, self.client.clone());
        let created = fabro_github::create_pull_request_with_client(
            &self.client,
            &context,
            request.slug.owner(),
            request.slug.repo(),
            request.base,
            request.head,
            request.title,
            request.body,
            false,
        )
        .await
        .map_err(RepoHostError::Upstream)?;
        Ok(ProjectSetupPullRequest {
            number:   i64::try_from(created.number).unwrap_or(i64::MAX),
            html_url: created.html_url,
            title:    created.title,
            branch:   request.head.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use fabro_scaffold::RenderedFile;
    use httpmock::Method::{GET, POST};
    use httpmock::MockServer;

    use super::*;

    fn host(server: &MockServer) -> GithubRepoHost {
        GithubRepoHost::new(
            GitHubCredentials::Pat("ghp_test_token".to_string()),
            server.base_url(),
            fabro_http::test_http_client().unwrap(),
            std::env::temp_dir(),
        )
    }

    fn slug() -> GitHubRepositorySlug {
        GitHubRepositorySlug::try_new("acme/app").unwrap()
    }

    #[tokio::test]
    async fn a_taken_setup_branch_gets_a_suffix_and_is_never_moved() {
        let server = MockServer::start_async().await;
        server.mock(|when, then| {
            when.method(GET).path("/repos/acme/app/git/commits/base");
            then.status(200)
                .body(r#"{"sha": "base", "tree": {"sha": "base-tree"}}"#);
        });
        server.mock(|when, then| {
            when.method(POST)
                .path("/repos/acme/app/git/blobs")
                .header("authorization", "Bearer ghp_test_token");
            then.status(201).body(r#"{"sha": "blob"}"#);
        });
        server.mock(|when, then| {
            when.method(POST).path("/repos/acme/app/git/trees");
            then.status(201).body(r#"{"sha": "tree"}"#);
        });
        server.mock(|when, then| {
            when.method(POST).path("/repos/acme/app/git/commits");
            then.status(201).body(r#"{"sha": "commit"}"#);
        });
        let taken = server.mock(|when, then| {
            when.method(POST)
                .path("/repos/acme/app/git/refs")
                .json_body(
                    serde_json::json!({"ref": "refs/heads/fabro/project-setup", "sha": "commit"}),
                );
            then.status(422)
                .body(r#"{"message": "Reference already exists"}"#);
        });
        let created = server.mock(|when, then| {
            when.method(POST)
                .path("/repos/acme/app/git/refs")
                .json_body(
                    serde_json::json!({"ref": "refs/heads/fabro/project-setup-2", "sha": "commit"}),
                );
            then.status(201).body("{}");
        });
        let files = [RenderedFile {
            path:     ".fabro/project.toml".to_string(),
            contents: "_version = 1\n".to_string(),
        }];
        let commit = host(&server)
            .commit_files(CommitFiles {
                slug:    &slug(),
                files:   &files,
                message: "Set up Fabro",
                target:  CommitTarget::NewBranch {
                    base_sha:      "base".to_string(),
                    branch_prefix: "fabro/project-setup".to_string(),
                },
            })
            .await
            .unwrap();
        assert_eq!(commit, CommitRef {
            sha:    "commit".to_string(),
            branch: "fabro/project-setup-2".to_string(),
        });
        taken.assert_async().await;
        created.assert_async().await;
        // Updating a ref is a PATCH; none was ever sent.
        assert_eq!(
            server
                .mock(|when, then| {
                    when.method(httpmock::Method::PATCH);
                    then.status(500);
                })
                .calls(),
            0
        );
    }

    #[tokio::test]
    async fn emptiness_is_decided_through_the_api() {
        let server = MockServer::start_async().await;
        server.mock(|when, then| {
            when.method(GET).path("/repos/acme/app");
            then.status(200).body(
                r#"{"full_name": "acme/app", "name": "app", "owner": {"login": "acme"},
                    "private": false, "default_branch": "main", "size": 0}"#,
            );
        });
        server.mock(|when, then| {
            when.method(GET).path("/repos/acme/app/commits");
            then.status(409)
                .body(r#"{"message": "Git Repository is empty."}"#);
        });
        let detail = host(&server).repository(&slug(), None).await.unwrap();
        assert_eq!(detail.head, RepositoryHead::Empty);
        assert_eq!(detail.default_branch, "main");
    }

    #[tokio::test]
    async fn an_unreachable_repository_is_not_found() {
        let server = MockServer::start_async().await;
        server.mock(|when, then| {
            when.method(GET).path("/repos/acme/app");
            then.status(404).body("{}");
        });
        assert!(matches!(
            host(&server).repository(&slug(), None).await,
            Err(RepoHostError::NotFound)
        ));
    }
}
