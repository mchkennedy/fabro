//! Repository listing, inspection and Git Data API commits.
//!
//! These calls back project setup: list the repositories a credential
//! reaches, tell an empty repository from one with commits, and commit
//! generated files onto a new branch without a clone. Each takes an already
//! resolved bearer token (an App JWT for the installation listing), so a
//! caller making several calls resolves the token once. The token travels
//! only in the `Authorization` header, never in a URL.

use anyhow::{Context as _, bail};
use fabro_redact::DisplaySafeUrl;
use serde::{Deserialize, Serialize};

use crate::{HttpClient, HttpMethod, InstallationToken, github_headers, http_client};

/// GitHub's largest page size.
const PAGE_SIZE: usize = 100;
/// Open pull requests scanned for an existing setup branch.
const MAX_PULL_REQUEST_PAGES: usize = 5;

/// The page where a user installs a GitHub App on more accounts or
/// repositories. Unlike [`crate::GitHubAppCredentials::installation_url`] it
/// works for personal accounts as well as organizations.
#[must_use]
pub fn app_installation_url(slug: &str) -> String {
    format!("https://github.com/apps/{slug}/installations/new")
}

/// One installation of the GitHub App.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInstallation {
    pub id:            u64,
    pub account_login: String,
}

/// A repository as GitHub describes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GitHubRepository {
    pub full_name:      String,
    pub name:           String,
    pub owner:          RepositoryOwner,
    pub private:        bool,
    pub default_branch: String,
    #[serde(default)]
    pub pushed_at:      Option<String>,
    /// Size in KiB, as GitHub reports it.
    #[serde(default)]
    pub size:           u64,
    #[serde(default)]
    pub archived:       bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RepositoryOwner {
    pub login: String,
}

/// Whether a branch, or the default branch, has any commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepositoryHead {
    /// GitHub answers 409: the repository has no commits.
    Empty,
    Commit(String),
}

/// What creating a branch ref did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateRefOutcome {
    Created,
    /// The ref already exists. It was not touched.
    AlreadyExists,
}

/// A commit author or committer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommitIdentity {
    pub name:  String,
    pub email: String,
}

/// An open pull request whose head is a branch of the repository itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPullRequest {
    pub number:   u64,
    pub html_url: String,
    pub title:    String,
    pub head_ref: String,
}

fn auth(token: &str) -> String {
    format!("Bearer {token}")
}

// ---------------------------------------------------------------------------
// Listing
// ---------------------------------------------------------------------------

/// List the installations of the GitHub App the JWT signs for.
pub async fn list_app_installations(
    base_url: &str,
    jwt: &str,
    limit: usize,
) -> anyhow::Result<Vec<AppInstallation>> {
    list_app_installations_with_client(&http_client()?, base_url, jwt, limit).await
}

pub async fn list_app_installations_with_client(
    client: &impl HttpClient,
    base_url: &str,
    jwt: &str,
    limit: usize,
) -> anyhow::Result<Vec<AppInstallation>> {
    #[derive(Deserialize)]
    struct Account {
        login: String,
    }
    #[derive(Deserialize)]
    struct Installation {
        id:      u64,
        account: Account,
    }

    let auth = auth(jwt);
    let mut installations = Vec::new();
    for page in 1.. {
        let url = format!("{base_url}/app/installations?per_page={PAGE_SIZE}&page={page}");
        let resp = client
            .request(HttpMethod::Get, &url, &github_headers(&auth), None)
            .await
            .context("Failed to list GitHub App installations")?;
        match resp.status {
            200 => {}
            401 => bail!(
                "GitHub App authentication failed. \
                 Check that app_id and GITHUB_APP_PRIVATE_KEY are correct."
            ),
            status => bail!("Unexpected status {status} listing GitHub App installations"),
        }
        let batch: Vec<Installation> = resp
            .json()
            .context("Failed to parse GitHub App installations")?;
        let full = batch.len() == PAGE_SIZE;
        installations.extend(batch.into_iter().map(|installation| AppInstallation {
            id:            installation.id,
            account_login: installation.account.login,
        }));
        if !full || installations.len() >= limit {
            break;
        }
    }
    installations.truncate(limit);
    Ok(installations)
}

/// Mint a token for an installation covering every repository it grants,
/// for listing them. Unlike the repository-scoped mints it names no
/// repository.
pub async fn create_installation_token_for_installation(
    base_url: &str,
    jwt: &str,
    installation_id: u64,
    permissions: serde_json::Value,
) -> anyhow::Result<InstallationToken> {
    create_installation_token_for_installation_with_client(
        &http_client()?,
        base_url,
        jwt,
        installation_id,
        permissions,
    )
    .await
}

pub async fn create_installation_token_for_installation_with_client(
    client: &impl HttpClient,
    base_url: &str,
    jwt: &str,
    installation_id: u64,
    permissions: serde_json::Value,
) -> anyhow::Result<InstallationToken> {
    #[derive(Deserialize)]
    struct AccessToken {
        token:      String,
        expires_at: chrono::DateTime<chrono::Utc>,
    }

    let auth = auth(jwt);
    let url = format!("{base_url}/app/installations/{installation_id}/access_tokens");
    let body = serde_json::json!({ "permissions": permissions });
    let resp = client
        .request(HttpMethod::Post, &url, &github_headers(&auth), Some(&body))
        .await
        .context("Failed to create installation access token")?;
    match resp.status {
        201 => {}
        401 => bail!(
            "GitHub App authentication failed. \
             Check that app_id and GITHUB_APP_PRIVATE_KEY are correct."
        ),
        status => bail!("Unexpected status {status} creating installation access token"),
    }
    let token: AccessToken = resp
        .json()
        .context("Failed to parse access token response")?;
    Ok(InstallationToken {
        token:      token.token,
        expires_at: token.expires_at,
    })
}

/// List the repositories an installation token reaches, up to `limit`.
pub async fn list_installation_repositories(
    base_url: &str,
    token: &str,
    limit: usize,
) -> anyhow::Result<Vec<GitHubRepository>> {
    list_installation_repositories_with_client(&http_client()?, base_url, token, limit).await
}

pub async fn list_installation_repositories_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    limit: usize,
) -> anyhow::Result<Vec<GitHubRepository>> {
    #[derive(Deserialize)]
    struct Page {
        repositories: Vec<GitHubRepository>,
    }

    let auth = auth(token);
    let mut repositories = Vec::new();
    for page in 1.. {
        let url = format!("{base_url}/installation/repositories?per_page={PAGE_SIZE}&page={page}");
        let resp = client
            .request(HttpMethod::Get, &url, &github_headers(&auth), None)
            .await
            .context("Failed to list installation repositories")?;
        if resp.status != 200 {
            bail!(
                "Unexpected status {} listing installation repositories",
                resp.status
            );
        }
        let batch: Page = resp
            .json()
            .context("Failed to parse installation repositories")?;
        let full = batch.repositories.len() == PAGE_SIZE;
        repositories.extend(batch.repositories);
        if !full || repositories.len() >= limit {
            break;
        }
    }
    repositories.truncate(limit);
    Ok(repositories)
}

/// List the repositories a personal access token reaches, most recently
/// pushed first, up to `limit`.
pub async fn list_user_repositories(
    base_url: &str,
    token: &str,
    limit: usize,
) -> anyhow::Result<Vec<GitHubRepository>> {
    list_user_repositories_with_client(&http_client()?, base_url, token, limit).await
}

pub async fn list_user_repositories_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    limit: usize,
) -> anyhow::Result<Vec<GitHubRepository>> {
    let auth = auth(token);
    let mut repositories = Vec::new();
    for page in 1.. {
        let url = format!(
            "{base_url}/user/repos?per_page={PAGE_SIZE}&page={page}&sort=pushed&affiliation=owner,collaborator,organization_member"
        );
        let resp = client
            .request(HttpMethod::Get, &url, &github_headers(&auth), None)
            .await
            .context("Failed to list repositories")?;
        match resp.status {
            200 => {}
            401 => bail!("The GitHub token is invalid or expired"),
            status => bail!("Unexpected status {status} listing repositories"),
        }
        let batch: Vec<GitHubRepository> =
            resp.json().context("Failed to parse repository list")?;
        let full = batch.len() == PAGE_SIZE;
        repositories.extend(batch);
        if !full || repositories.len() >= limit {
            break;
        }
    }
    repositories.truncate(limit);
    Ok(repositories)
}

// ---------------------------------------------------------------------------
// Inspection
// ---------------------------------------------------------------------------

/// Describe one repository. `None` when the token cannot see it (404 or 403).
pub async fn repository(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
) -> anyhow::Result<Option<GitHubRepository>> {
    repository_with_client(&http_client()?, base_url, token, owner, repo).await
}

pub async fn repository_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
) -> anyhow::Result<Option<GitHubRepository>> {
    let auth = auth(token);
    let url = format!("{base_url}/repos/{owner}/{repo}");
    let resp = client
        .request(HttpMethod::Get, &url, &github_headers(&auth), None)
        .await
        .context("Failed to read repository")?;
    match resp.status {
        200 => Ok(Some(
            resp.json().context("Failed to parse repository response")?,
        )),
        403 | 404 => Ok(None),
        401 => bail!("GitHub authentication failed reading {owner}/{repo}"),
        status => bail!("Unexpected status {status} reading {owner}/{repo}"),
    }
}

/// The newest commit on `branch`, or on the default branch when `None`.
/// GitHub answers 409 for a repository with no commits, which is
/// [`RepositoryHead::Empty`]; nothing is cloned to find out.
pub async fn repository_head(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    branch: Option<&str>,
) -> anyhow::Result<RepositoryHead> {
    repository_head_with_client(&http_client()?, base_url, token, owner, repo, branch).await
}

pub async fn repository_head_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    branch: Option<&str>,
) -> anyhow::Result<RepositoryHead> {
    #[derive(Deserialize)]
    struct CommitItem {
        sha: String,
    }

    let mut url = DisplaySafeUrl::parse(&format!("{base_url}/repos/{owner}/{repo}/commits"))
        .context("Failed to build commits URL")?;
    url.query_pairs_mut().append_pair("per_page", "1");
    if let Some(branch) = branch {
        url.query_pairs_mut().append_pair("sha", branch);
    }
    let auth = auth(token);
    let resp = client
        .request(
            HttpMethod::Get,
            &url.raw_string(),
            &github_headers(&auth),
            None,
        )
        .await
        .context("Failed to read the latest commit")?;
    match resp.status {
        200 => {
            let commits: Vec<CommitItem> =
                resp.json().context("Failed to parse the commit list")?;
            Ok(commits
                .into_iter()
                .next()
                .map_or(RepositoryHead::Empty, |commit| {
                    RepositoryHead::Commit(commit.sha)
                }))
        }
        409 => Ok(RepositoryHead::Empty),
        404 => bail!("{owner}/{repo} or its branch was not found"),
        status => bail!("Unexpected status {status} reading commits of {owner}/{repo}"),
    }
}

/// List open pull requests whose head branch is in the repository itself and
/// starts with `prefix`.
pub async fn list_open_pull_requests_with_head_prefix(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    prefix: &str,
) -> anyhow::Result<Vec<OpenPullRequest>> {
    list_open_pull_requests_with_head_prefix_with_client(
        &http_client()?,
        base_url,
        token,
        owner,
        repo,
        prefix,
    )
    .await
}

pub async fn list_open_pull_requests_with_head_prefix_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    prefix: &str,
) -> anyhow::Result<Vec<OpenPullRequest>> {
    #[derive(Deserialize)]
    struct HeadRepo {
        full_name: String,
    }
    #[derive(Deserialize)]
    struct Head {
        #[serde(rename = "ref")]
        ref_name: String,
        repo:     Option<HeadRepo>,
    }
    #[derive(Deserialize)]
    struct Item {
        number:   u64,
        html_url: String,
        title:    String,
        head:     Head,
    }

    let full_name = format!("{owner}/{repo}");
    let auth = auth(token);
    let mut found = Vec::new();
    for page in 1..=MAX_PULL_REQUEST_PAGES {
        let url = format!(
            "{base_url}/repos/{owner}/{repo}/pulls?state=open&per_page={PAGE_SIZE}&page={page}"
        );
        let resp = client
            .request(HttpMethod::Get, &url, &github_headers(&auth), None)
            .await
            .context("Failed to list open pull requests")?;
        if resp.status != 200 {
            bail!(
                "Unexpected status {} listing open pull requests of {full_name}",
                resp.status
            );
        }
        let batch: Vec<Item> = resp.json().context("Failed to parse open pull requests")?;
        let full = batch.len() == PAGE_SIZE;
        found.extend(
            batch
                .into_iter()
                .filter(|item| {
                    item.head.ref_name.starts_with(prefix)
                        && item
                            .head
                            .repo
                            .as_ref()
                            .is_some_and(|head| head.full_name.eq_ignore_ascii_case(&full_name))
                })
                .map(|item| OpenPullRequest {
                    number:   item.number,
                    html_url: item.html_url,
                    title:    item.title,
                    head_ref: item.head.ref_name,
                }),
        );
        if !full {
            break;
        }
    }
    Ok(found)
}

// ---------------------------------------------------------------------------
// Git Data API
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct Sha {
    sha: String,
}

/// The tree of a commit.
pub async fn commit_tree_sha(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    commit_sha: &str,
) -> anyhow::Result<String> {
    commit_tree_sha_with_client(&http_client()?, base_url, token, owner, repo, commit_sha).await
}

pub async fn commit_tree_sha_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    commit_sha: &str,
) -> anyhow::Result<String> {
    #[derive(Deserialize)]
    struct Commit {
        tree: Sha,
    }
    let auth = auth(token);
    let url = format!("{base_url}/repos/{owner}/{repo}/git/commits/{commit_sha}");
    let resp = client
        .request(HttpMethod::Get, &url, &github_headers(&auth), None)
        .await
        .context("Failed to read commit")?;
    if resp.status != 200 {
        bail!(
            "Unexpected status {} reading commit {commit_sha}",
            resp.status
        );
    }
    let commit: Commit = resp.json().context("Failed to parse commit")?;
    Ok(commit.tree.sha)
}

/// Store `content` as a blob and return its SHA.
pub async fn create_blob(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    content: &str,
) -> anyhow::Result<String> {
    create_blob_with_client(&http_client()?, base_url, token, owner, repo, content).await
}

pub async fn create_blob_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    content: &str,
) -> anyhow::Result<String> {
    let auth = auth(token);
    let url = format!("{base_url}/repos/{owner}/{repo}/git/blobs");
    let body = serde_json::json!({ "content": content, "encoding": "utf-8" });
    let resp = client
        .request(HttpMethod::Post, &url, &github_headers(&auth), Some(&body))
        .await
        .context("Failed to create blob")?;
    expect_created(resp.status, "creating a blob")?;
    Ok(resp.json::<Sha>().context("Failed to parse blob")?.sha)
}

/// Create a tree that adds or replaces regular files on top of `base_tree`.
/// Each entry is `(path, blob_sha)`.
pub async fn create_tree(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    base_tree: Option<&str>,
    entries: &[(String, String)],
) -> anyhow::Result<String> {
    create_tree_with_client(
        &http_client()?,
        base_url,
        token,
        owner,
        repo,
        base_tree,
        entries,
    )
    .await
}

pub async fn create_tree_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    base_tree: Option<&str>,
    entries: &[(String, String)],
) -> anyhow::Result<String> {
    let tree: Vec<serde_json::Value> = entries
        .iter()
        .map(|(path, sha)| {
            serde_json::json!({ "path": path, "mode": "100644", "type": "blob", "sha": sha })
        })
        .collect();
    let mut body = serde_json::json!({ "tree": tree });
    if let Some(base_tree) = base_tree {
        body["base_tree"] = serde_json::Value::String(base_tree.to_string());
    }
    let auth = auth(token);
    let url = format!("{base_url}/repos/{owner}/{repo}/git/trees");
    let resp = client
        .request(HttpMethod::Post, &url, &github_headers(&auth), Some(&body))
        .await
        .context("Failed to create tree")?;
    expect_created(resp.status, "creating a tree")?;
    Ok(resp.json::<Sha>().context("Failed to parse tree")?.sha)
}

/// Create a commit of `tree` on `parents`.
pub async fn create_commit(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    message: &str,
    tree: &str,
    parents: &[String],
    author: Option<&CommitIdentity>,
) -> anyhow::Result<String> {
    create_commit_with_client(
        &http_client()?,
        base_url,
        token,
        owner,
        repo,
        message,
        tree,
        parents,
        author,
    )
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "A commit needs its repository, message, tree, parents and author."
)]
pub async fn create_commit_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    message: &str,
    tree: &str,
    parents: &[String],
    author: Option<&CommitIdentity>,
) -> anyhow::Result<String> {
    let mut body = serde_json::json!({ "message": message, "tree": tree, "parents": parents });
    // With no author an App token's commit is attributed to, and verified
    // for, the App itself.
    if let Some(author) = author {
        body["author"] = serde_json::to_value(author).context("Failed to encode author")?;
    }
    let auth = auth(token);
    let url = format!("{base_url}/repos/{owner}/{repo}/git/commits");
    let resp = client
        .request(HttpMethod::Post, &url, &github_headers(&auth), Some(&body))
        .await
        .context("Failed to create commit")?;
    expect_created(resp.status, "creating a commit")?;
    Ok(resp.json::<Sha>().context("Failed to parse commit")?.sha)
}

/// Create `refs/heads/{branch}` at `sha`. An existing ref is reported, never
/// moved: there is no force option.
pub async fn create_branch_ref(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    branch: &str,
    sha: &str,
) -> anyhow::Result<CreateRefOutcome> {
    create_branch_ref_with_client(&http_client()?, base_url, token, owner, repo, branch, sha).await
}

pub async fn create_branch_ref_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    branch: &str,
    sha: &str,
) -> anyhow::Result<CreateRefOutcome> {
    let auth = auth(token);
    let url = format!("{base_url}/repos/{owner}/{repo}/git/refs");
    let body = serde_json::json!({ "ref": format!("refs/heads/{branch}"), "sha": sha });
    let resp = client
        .request(HttpMethod::Post, &url, &github_headers(&auth), Some(&body))
        .await
        .context("Failed to create branch")?;
    match resp.status {
        201 => Ok(CreateRefOutcome::Created),
        422 if resp.text().contains("already exists") => Ok(CreateRefOutcome::AlreadyExists),
        status => bail!("Unexpected status {status} creating branch {branch}"),
    }
}

fn expect_created(status: u16, action: &str) -> anyhow::Result<()> {
    match status {
        201 => Ok(()),
        401 | 403 => {
            bail!("GitHub refused {action} ({status}); check the credential's contents permission")
        }
        404 => bail!("GitHub answered 404 {action}; the repository may be empty or out of reach"),
        status => bail!("Unexpected status {status} {action}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests_mock::MockHttpClient;

    const BASE: &str = "https://api.test";

    fn repo_json(name: &str) -> String {
        format!(
            r#"{{"full_name": "acme/{name}", "name": "{name}", "owner": {{"login": "acme"}},
                "private": true, "default_branch": "main", "pushed_at": "2026-01-01T00:00:00Z",
                "size": 12, "archived": false}}"#
        )
    }

    #[test]
    fn the_install_link_works_for_any_account() {
        assert_eq!(
            app_installation_url("fabro-app"),
            "https://github.com/apps/fabro-app/installations/new"
        );
    }

    #[tokio::test]
    async fn installations_are_listed_with_the_app_jwt() {
        let mock = MockHttpClient::new()
            .on(
                HttpMethod::Get,
                "/app/installations?per_page=100&page=1",
                200,
                r#"[{"id": 7, "account": {"login": "acme"}}, {"id": 9, "account": {"login": "ada"}}]"#,
            )
            .with_req_header("Authorization", "Bearer the-jwt");
        let installations = list_app_installations_with_client(&mock, BASE, "the-jwt", 1000)
            .await
            .unwrap();
        assert_eq!(installations, vec![
            AppInstallation {
                id:            7,
                account_login: "acme".to_string(),
            },
            AppInstallation {
                id:            9,
                account_login: "ada".to_string(),
            },
        ]);
    }

    #[tokio::test]
    async fn an_installation_token_for_listing_names_no_repository() {
        let mock = MockHttpClient::new()
            .on(
                HttpMethod::Post,
                "/app/installations/7/access_tokens",
                201,
                r#"{"token": "ghs_list", "expires_at": "2099-01-01T00:00:00Z"}"#,
            )
            .with_req_body(r#"{"permissions": {"metadata": "read"}}"#);
        let token = create_installation_token_for_installation_with_client(
            &mock,
            BASE,
            "jwt",
            7,
            serde_json::json!({ "metadata": "read" }),
        )
        .await
        .unwrap();
        assert_eq!(token.token, "ghs_list");
    }

    #[tokio::test]
    async fn installation_repositories_page_until_a_short_page() {
        let first: Vec<String> = (0..100).map(|i| repo_json(&format!("r{i}"))).collect();
        let mock = MockHttpClient::new()
            .on(
                HttpMethod::Get,
                "/installation/repositories?per_page=100&page=1",
                200,
                &format!(
                    r#"{{"total_count": 101, "repositories": [{}]}}"#,
                    first.join(",")
                ),
            )
            .on(
                HttpMethod::Get,
                "/installation/repositories?per_page=100&page=2",
                200,
                &format!(
                    r#"{{"total_count": 101, "repositories": [{}]}}"#,
                    repo_json("last")
                ),
            );
        let repositories = list_installation_repositories_with_client(&mock, BASE, "ghs", 1000)
            .await
            .unwrap();
        assert_eq!(repositories.len(), 101);
        assert_eq!(repositories[100].full_name, "acme/last");
        assert_eq!(mock.request_count(), 2);
    }

    #[tokio::test]
    async fn repository_listing_stops_at_the_cap() {
        let first: Vec<String> = (0..100).map(|i| repo_json(&format!("r{i}"))).collect();
        let mock = MockHttpClient::new().on(
            HttpMethod::Get,
            "/user/repos?per_page=100&page=1&sort=pushed&affiliation=owner,collaborator,organization_member",
            200,
            &format!("[{}]", first.join(",")),
        );
        let repositories = list_user_repositories_with_client(&mock, BASE, "ghp", 50)
            .await
            .unwrap();
        assert_eq!(repositories.len(), 50);
        assert_eq!(mock.request_count(), 1);
    }

    #[tokio::test]
    async fn a_repository_out_of_reach_is_none() {
        let mock = MockHttpClient::new()
            .on(HttpMethod::Get, "/repos/acme/app", 200, &repo_json("app"))
            .on(HttpMethod::Get, "/repos/acme/hidden", 404, "{}");
        let found = repository_with_client(&mock, BASE, "t", "acme", "app")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.default_branch, "main");
        assert_eq!(found.size, 12);
        assert!(
            repository_with_client(&mock, BASE, "t", "acme", "hidden")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn an_empty_repository_answers_409_for_its_commits() {
        let mock = MockHttpClient::new()
            .on(
                HttpMethod::Get,
                "/repos/acme/empty/commits?per_page=1",
                409,
                r#"{"message": "Git Repository is empty."}"#,
            )
            .on(
                HttpMethod::Get,
                "/repos/acme/app/commits?per_page=1&sha=release%2F1",
                200,
                r#"[{"sha": "abc123"}]"#,
            );
        assert_eq!(
            repository_head_with_client(&mock, BASE, "t", "acme", "empty", None)
                .await
                .unwrap(),
            RepositoryHead::Empty
        );
        assert_eq!(
            repository_head_with_client(&mock, BASE, "t", "acme", "app", Some("release/1"))
                .await
                .unwrap(),
            RepositoryHead::Commit("abc123".to_string())
        );
    }

    #[tokio::test]
    async fn setup_pull_requests_match_the_prefix_and_the_repository() {
        let mock = MockHttpClient::new().on(
            HttpMethod::Get,
            "/repos/acme/app/pulls?state=open&per_page=100&page=1",
            200,
            r#"[
                {"number": 1, "html_url": "u1", "title": "Set up", "head": {"ref": "fabro/project-setup", "repo": {"full_name": "acme/app"}}},
                {"number": 2, "html_url": "u2", "title": "Fork", "head": {"ref": "fabro/project-setup", "repo": {"full_name": "someone/app"}}},
                {"number": 3, "html_url": "u3", "title": "Other", "head": {"ref": "feature", "repo": {"full_name": "acme/app"}}},
                {"number": 4, "html_url": "u4", "title": "Again", "head": {"ref": "fabro/project-setup-2", "repo": {"full_name": "Acme/App"}}},
                {"number": 5, "html_url": "u5", "title": "Gone", "head": {"ref": "fabro/project-setup-3", "repo": null}}
            ]"#,
        );
        let found = list_open_pull_requests_with_head_prefix_with_client(
            &mock,
            BASE,
            "t",
            "acme",
            "app",
            "fabro/project-setup",
        )
        .await
        .unwrap();
        let numbers: Vec<u64> = found.iter().map(|pr| pr.number).collect();
        assert_eq!(numbers, vec![1, 4]);
    }

    #[tokio::test]
    async fn a_commit_is_built_from_blobs_a_tree_and_a_new_ref() {
        let mock = MockHttpClient::new()
            .on(
                HttpMethod::Get,
                "/repos/acme/app/git/commits/base",
                200,
                r#"{"sha": "base", "tree": {"sha": "base-tree"}}"#,
            )
            .on(HttpMethod::Post, "/repos/acme/app/git/blobs", 201, r#"{"sha": "blob1"}"#)
            .with_req_body(r#"{"content": "hello\n", "encoding": "utf-8"}"#)
            .on(HttpMethod::Post, "/repos/acme/app/git/trees", 201, r#"{"sha": "tree1"}"#)
            .with_req_body(
                r#"{"base_tree": "base-tree", "tree": [{"path": ".fabro/project.toml", "mode": "100644", "type": "blob", "sha": "blob1"}]}"#,
            )
            .on(HttpMethod::Post, "/repos/acme/app/git/commits", 201, r#"{"sha": "commit1"}"#)
            .with_req_body(r#"{"message": "Set up Fabro", "tree": "tree1", "parents": ["base"]}"#)
            .on(HttpMethod::Post, "/repos/acme/app/git/refs", 201, "{}")
            .with_req_body(r#"{"ref": "refs/heads/fabro/project-setup", "sha": "commit1"}"#)
            .with_req_header("Authorization", "Bearer ghs_write");
        let tree = commit_tree_sha_with_client(&mock, BASE, "ghs_write", "acme", "app", "base")
            .await
            .unwrap();
        let blob = create_blob_with_client(&mock, BASE, "ghs_write", "acme", "app", "hello\n")
            .await
            .unwrap();
        let tree =
            create_tree_with_client(&mock, BASE, "ghs_write", "acme", "app", Some(&tree), &[(
                ".fabro/project.toml".to_string(),
                blob,
            )])
            .await
            .unwrap();
        let commit = create_commit_with_client(
            &mock,
            BASE,
            "ghs_write",
            "acme",
            "app",
            "Set up Fabro",
            &tree,
            &["base".to_string()],
            None,
        )
        .await
        .unwrap();
        assert_eq!(commit, "commit1");
        assert_eq!(
            create_branch_ref_with_client(
                &mock,
                BASE,
                "ghs_write",
                "acme",
                "app",
                "fabro/project-setup",
                &commit
            )
            .await
            .unwrap(),
            CreateRefOutcome::Created
        );
    }

    #[tokio::test]
    async fn an_existing_branch_is_reported_not_moved() {
        let mock = MockHttpClient::new().on(
            HttpMethod::Post,
            "/repos/acme/app/git/refs",
            422,
            r#"{"message": "Reference already exists"}"#,
        );
        assert_eq!(
            create_branch_ref_with_client(
                &mock,
                BASE,
                "t",
                "acme",
                "app",
                "fabro/project-setup",
                "c"
            )
            .await
            .unwrap(),
            CreateRefOutcome::AlreadyExists
        );
    }

    #[tokio::test]
    async fn a_refused_write_names_the_action_not_the_token() {
        let mock = MockHttpClient::new().on(
            HttpMethod::Post,
            "/repos/acme/app/git/blobs",
            403,
            r#"{"message": "Resource not accessible by integration"}"#,
        );
        let error = create_blob_with_client(&mock, BASE, "ghs_secret_value", "acme", "app", "x")
            .await
            .unwrap_err();
        let rendered = format!("{error:#}");
        assert!(rendered.contains("creating a blob"), "{rendered}");
        assert!(!rendered.contains("ghs_secret_value"), "{rendered}");
    }
}
