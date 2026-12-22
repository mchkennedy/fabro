//! Reading what a repository has released: its tags, its GitHub Releases, the
//! commits between two of them, and the pull request behind a commit.
//!
//! These calls only read, and need no more than the `contents` permission,
//! except [`pull_requests_of_commit`] and [`open_pull_requests`], which need
//! `pull_requests` to be readable. Each takes an already resolved bearer token,
//! as in [`crate::repositories`].
//!
//! Every listing is read to a stated limit and says when it was cut short.

use std::collections::{HashMap, HashSet};

use anyhow::{Context as _, anyhow};
use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::{HttpClient, HttpMethod, HttpResponse, github_headers, http_client};

/// GitHub's largest page size.
const PAGE_SIZE: usize = 100;
/// The most tags read: 5000.
const MAX_TAG_PAGES: usize = 50;
/// The most GitHub Releases read: the 1000 newest.
const MAX_RELEASE_PAGES: usize = 10;
/// The most open pull requests read: the 1000 newest.
const MAX_PULL_REQUEST_PAGES: usize = 10;
/// The most commits read of a range: the 1000 newest.
const MAX_COMMIT_PAGES: usize = 10;

/// Errors of the release reads. Callers branch on a range that GitHub cannot
/// compare; the rest is a failure to read the repository.
#[derive(Debug, thiserror::Error)]
pub enum ReleaseApiError {
    #[error("{owner}/{repo} was not found, or the GitHub credentials cannot read it")]
    RepositoryNotFound { owner: String, repo: String },
    /// One of the commits is not in the repository, or the two have no
    /// history in common.
    #[error("GitHub cannot compare {base} with {head}")]
    RangeNotFound { base: String, head: String },
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// A tag and the commit it names, through an annotated tag's object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitTag {
    pub name:   String,
    pub commit: String,
}

/// A repository's tags.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitTags {
    pub tags:      Vec<GitTag>,
    /// Whether the repository has more than were read.
    pub truncated: bool,
}

/// A published GitHub Release.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GitHubRelease {
    pub tag_name:     String,
    pub html_url:     String,
    #[serde(default)]
    pub body:         Option<String>,
    #[serde(default)]
    pub published_at: Option<DateTime<Utc>>,
    /// A draft has no tag yet, so [`list_releases`] leaves drafts out.
    #[serde(default)]
    draft:            bool,
}

/// A commit as a range lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeCommit {
    pub sha:          String,
    pub message:      String,
    pub author_name:  String,
    /// The author's GitHub account, when GitHub knows it.
    pub author_login: Option<String>,
    pub committed_at: Option<DateTime<Utc>>,
    pub parents:      Vec<String>,
}

/// The commits a branch gained, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitRange {
    /// The commits on the first-parent line: a merged branch is its merge
    /// commit, and not each of the commits on it.
    pub commits:   Vec<RangeCommit>,
    /// Whether the range has older commits than were read.
    pub truncated: bool,
}

/// A pull request that has a commit in it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CommitPullRequest {
    pub number:    u64,
    #[serde(default)]
    pub merged_at: Option<DateTime<Utc>>,
}

/// The numbers of a repository's open pull requests.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenPullRequests {
    pub numbers:   HashSet<u64>,
    /// Whether the repository has more than were read.
    pub truncated: bool,
}

async fn get(client: &impl HttpClient, url: &str, token: &str) -> anyhow::Result<HttpResponse> {
    let auth = format!("Bearer {token}");
    client
        .request(HttpMethod::Get, url, &github_headers(&auth), None)
        .await
}

/// What a status other than 200 means for a read of the repository.
fn failed(status: u16, owner: &str, repo: &str, what: &str) -> ReleaseApiError {
    match status {
        404 => ReleaseApiError::RepositoryNotFound {
            owner: owner.to_string(),
            repo:  repo.to_string(),
        },
        401 => anyhow!("GitHub authentication failed reading {what} of {owner}/{repo}").into(),
        403 | 429 => anyhow!(
            "GitHub refused to read {what} of {owner}/{repo} (status {status}): \
             the credentials may not allow it, or the rate limit is reached"
        )
        .into(),
        status => anyhow!("Unexpected status {status} reading {what} of {owner}/{repo}").into(),
    }
}

/// Every tag of the repository, up to 5000.
pub async fn list_tags(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
) -> Result<GitTags, ReleaseApiError> {
    list_tags_with_client(&http_client()?, base_url, token, owner, repo).await
}

pub async fn list_tags_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
) -> Result<GitTags, ReleaseApiError> {
    #[derive(Deserialize)]
    struct Item {
        name:   String,
        commit: Commit,
    }
    #[derive(Deserialize)]
    struct Commit {
        sha: String,
    }

    let mut tags = GitTags::default();
    for page in 1..=MAX_TAG_PAGES {
        let url = format!("{base_url}/repos/{owner}/{repo}/tags?per_page={PAGE_SIZE}&page={page}");
        let resp = get(client, &url, token)
            .await
            .context("Failed to list tags")?;
        if resp.status != 200 {
            return Err(failed(resp.status, owner, repo, "the tags"));
        }
        let batch: Vec<Item> = resp.json().context("Failed to parse the tag list")?;
        let full = batch.len() == PAGE_SIZE;
        tags.tags.extend(batch.into_iter().map(|item| GitTag {
            name:   item.name,
            commit: item.commit.sha,
        }));
        if !full {
            return Ok(tags);
        }
    }
    tags.truncated = true;
    Ok(tags)
}

/// The repository's published GitHub Releases, up to the 1000 newest.
pub async fn list_releases(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
) -> Result<Vec<GitHubRelease>, ReleaseApiError> {
    list_releases_with_client(&http_client()?, base_url, token, owner, repo).await
}

pub async fn list_releases_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
) -> Result<Vec<GitHubRelease>, ReleaseApiError> {
    let mut releases = Vec::new();
    for page in 1..=MAX_RELEASE_PAGES {
        let url =
            format!("{base_url}/repos/{owner}/{repo}/releases?per_page={PAGE_SIZE}&page={page}");
        let resp = get(client, &url, token)
            .await
            .context("Failed to list releases")?;
        if resp.status != 200 {
            return Err(failed(resp.status, owner, repo, "the releases"));
        }
        let batch: Vec<GitHubRelease> = resp.json().context("Failed to parse the release list")?;
        let full = batch.len() == PAGE_SIZE;
        releases.extend(batch.into_iter().filter(|release| !release.draft));
        if !full {
            break;
        }
    }
    Ok(releases)
}

/// The commit at the head of `branch`, or `None` when the repository has no
/// such branch, as an empty repository has none.
pub async fn branch_head(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    branch: &str,
) -> Result<Option<String>, ReleaseApiError> {
    branch_head_with_client(&http_client()?, base_url, token, owner, repo, branch).await
}

pub async fn branch_head_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    branch: &str,
) -> Result<Option<String>, ReleaseApiError> {
    #[derive(Deserialize)]
    struct Branch {
        commit: Commit,
    }
    #[derive(Deserialize)]
    struct Commit {
        sha: String,
    }

    let url = format!("{base_url}/repos/{owner}/{repo}/branches/{branch}");
    let resp = get(client, &url, token)
        .await
        .context("Failed to read the branch head")?;
    match resp.status {
        200 => {
            let branch: Branch = resp.json().context("Failed to parse the branch")?;
            Ok(Some(branch.commit.sha))
        }
        404 => Ok(None),
        status => Err(failed(status, owner, repo, "a branch")),
    }
}

/// GitHub's commit object, in a comparison and in a commit list.
#[derive(Deserialize)]
struct CommitItem {
    sha:     String,
    commit:  CommitDetail,
    /// Null for an author with no account.
    #[serde(default)]
    author:  Option<Account>,
    #[serde(default)]
    parents: Vec<Parent>,
}

#[derive(Deserialize)]
struct CommitDetail {
    message:   String,
    #[serde(default)]
    author:    Option<Signature>,
    #[serde(default)]
    committer: Option<Signature>,
}

#[derive(Deserialize)]
struct Signature {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    date: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct Account {
    #[serde(default)]
    login: Option<String>,
}

#[derive(Deserialize)]
struct Parent {
    sha: String,
}

impl From<CommitItem> for RangeCommit {
    fn from(item: CommitItem) -> Self {
        Self {
            sha:          item.sha,
            message:      item.commit.message,
            author_name:  item
                .commit
                .author
                .and_then(|author| author.name)
                .unwrap_or_default(),
            author_login: item.author.and_then(|account| account.login),
            committed_at: item.commit.committer.and_then(|committer| committer.date),
            parents:      item.parents.into_iter().map(|parent| parent.sha).collect(),
        }
    }
}

/// The commits of `items` on the first-parent line from `head`, newest first.
fn first_parent_line(items: Vec<CommitItem>, head: &str) -> Vec<RangeCommit> {
    let mut by_sha = items
        .into_iter()
        .map(|item| (item.sha.clone(), RangeCommit::from(item)))
        .collect::<HashMap<_, _>>();
    let mut line: Vec<RangeCommit> = Vec::new();
    let mut next = Some(head.to_string());
    while let Some(commit) = next.and_then(|sha| by_sha.remove(&sha)) {
        next = commit.parents.first().cloned();
        line.push(commit);
    }
    line
}

#[derive(Deserialize)]
struct Comparison {
    total_commits: usize,
    commits:       Vec<CommitItem>,
}

/// The two ends of a comparison in a repository.
struct Range<'a> {
    owner: &'a str,
    repo:  &'a str,
    base:  &'a str,
    head:  &'a str,
}

impl Range<'_> {
    async fn page(
        &self,
        client: &impl HttpClient,
        base_url: &str,
        token: &str,
        page: usize,
    ) -> Result<Comparison, ReleaseApiError> {
        let Self {
            owner,
            repo,
            base,
            head,
        } = self;
        let url = format!(
            "{base_url}/repos/{owner}/{repo}/compare/{base}...{head}?per_page={PAGE_SIZE}&page={page}"
        );
        let resp = get(client, &url, token)
            .await
            .context("Failed to compare commits")?;
        match resp.status {
            200 => Ok(resp.json().context("Failed to parse the comparison")?),
            404 => Err(ReleaseApiError::RangeNotFound {
                base: (*base).to_string(),
                head: (*head).to_string(),
            }),
            status => Err(failed(status, owner, repo, "a comparison")),
        }
    }
}

/// The commits reachable from `head` and not from `base`, on the first-parent
/// line of `head`. Both are full commit ids.
///
/// GitHub pages a comparison from its oldest commit. The 1000 newest commits
/// are read, side commits of merges included, and `truncated` says when there
/// are more.
pub async fn compare_commits(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    base: &str,
    head: &str,
) -> Result<CommitRange, ReleaseApiError> {
    compare_commits_with_client(&http_client()?, base_url, token, owner, repo, base, head).await
}

pub async fn compare_commits_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    base: &str,
    head: &str,
) -> Result<CommitRange, ReleaseApiError> {
    let range = Range {
        owner,
        repo,
        base,
        head,
    };
    let first = range.page(client, base_url, token, 1).await?;
    let pages = first.total_commits.div_ceil(PAGE_SIZE).max(1);
    let oldest_page = pages.saturating_sub(MAX_COMMIT_PAGES) + 1;
    let mut items = if oldest_page == 1 {
        first.commits
    } else {
        Vec::new()
    };
    for number in oldest_page.max(2)..=pages {
        items.extend(range.page(client, base_url, token, number).await?.commits);
    }
    Ok(CommitRange {
        commits:   first_parent_line(items, head),
        truncated: oldest_page > 1,
    })
}

/// How many commits `head` has that `base` does not, and how many `base` has
/// that `head` does not. Both are branches or full commit ids. Reads one
/// small page, whatever the size of the range.
pub async fn compare_counts_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    base: &str,
    head: &str,
) -> Result<AheadBehind, ReleaseApiError> {
    #[derive(Deserialize)]
    struct Counts {
        ahead_by:  u32,
        behind_by: u32,
    }

    let url = format!("{base_url}/repos/{owner}/{repo}/compare/{base}...{head}?per_page=1");
    let resp = get(client, &url, token)
        .await
        .context("Failed to compare commits")?;
    match resp.status {
        200 => {
            let counts: Counts = resp.json().context("Failed to parse the comparison")?;
            Ok(AheadBehind {
                ahead_by:  counts.ahead_by,
                behind_by: counts.behind_by,
            })
        }
        404 => Err(ReleaseApiError::RangeNotFound {
            base: base.to_string(),
            head: head.to_string(),
        }),
        status => Err(failed(status, owner, repo, "a comparison")),
    }
}

/// How far two commits are apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AheadBehind {
    pub ahead_by:  u32,
    pub behind_by: u32,
}

/// The commits of `head`'s whole history on its first-parent line: what a
/// first release contains. `head` is a full commit id. The 1000 newest
/// commits are read, as in [`compare_commits`].
pub async fn list_commits(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    head: &str,
) -> Result<CommitRange, ReleaseApiError> {
    list_commits_with_client(&http_client()?, base_url, token, owner, repo, head).await
}

pub async fn list_commits_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    head: &str,
) -> Result<CommitRange, ReleaseApiError> {
    let mut items: Vec<CommitItem> = Vec::new();
    for page in 1..=MAX_COMMIT_PAGES {
        let url = format!(
            "{base_url}/repos/{owner}/{repo}/commits?sha={head}&per_page={PAGE_SIZE}&page={page}"
        );
        let resp = get(client, &url, token)
            .await
            .context("Failed to list commits")?;
        if resp.status != 200 {
            return Err(failed(resp.status, owner, repo, "the commits"));
        }
        let batch: Vec<CommitItem> = resp.json().context("Failed to parse the commit list")?;
        let full = batch.len() == PAGE_SIZE;
        items.extend(batch);
        if !full {
            break;
        }
    }
    let commits = first_parent_line(items, head);
    // The line goes back to a commit without parents, unless it was cut.
    let truncated = commits
        .last()
        .is_some_and(|oldest| !oldest.parents.is_empty());
    Ok(CommitRange { commits, truncated })
}

/// The pull requests that have `sha` in them, or that it merged. Needs the
/// `pull_requests` permission to read.
pub async fn pull_requests_of_commit(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    sha: &str,
) -> Result<Vec<CommitPullRequest>, ReleaseApiError> {
    pull_requests_of_commit_with_client(&http_client()?, base_url, token, owner, repo, sha).await
}

pub async fn pull_requests_of_commit_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    sha: &str,
) -> Result<Vec<CommitPullRequest>, ReleaseApiError> {
    let url = format!("{base_url}/repos/{owner}/{repo}/commits/{sha}/pulls?per_page={PAGE_SIZE}");
    let resp = get(client, &url, token)
        .await
        .context("Failed to list the pull requests of a commit")?;
    if resp.status != 200 {
        return Err(failed(
            resp.status,
            owner,
            repo,
            "the pull requests of a commit",
        ));
    }
    Ok(resp
        .json()
        .context("Failed to parse the pull requests of a commit")?)
}

/// The repository's open pull requests, up to the 1000 newest. Needs the
/// `pull_requests` permission to read.
pub async fn open_pull_requests(
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
) -> Result<OpenPullRequests, ReleaseApiError> {
    open_pull_requests_with_client(&http_client()?, base_url, token, owner, repo).await
}

pub async fn open_pull_requests_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
) -> Result<OpenPullRequests, ReleaseApiError> {
    #[derive(Deserialize)]
    struct Item {
        number: u64,
    }

    let mut open = OpenPullRequests::default();
    for page in 1..=MAX_PULL_REQUEST_PAGES {
        let url = format!(
            "{base_url}/repos/{owner}/{repo}/pulls?state=open&per_page={PAGE_SIZE}&page={page}"
        );
        let resp = get(client, &url, token)
            .await
            .context("Failed to list the open pull requests")?;
        if resp.status != 200 {
            return Err(failed(resp.status, owner, repo, "the open pull requests"));
        }
        let batch: Vec<Item> = resp
            .json()
            .context("Failed to parse the open pull requests")?;
        let full = batch.len() == PAGE_SIZE;
        open.numbers
            .extend(batch.into_iter().map(|item| item.number));
        if !full {
            return Ok(open);
        }
    }
    open.truncated = true;
    Ok(open)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::tests_mock::MockHttpClient;

    const BASE: &str = "https://api.test";

    fn commit(sha: &str, parents: &[&str]) -> Value {
        json!({
            "sha": sha,
            "commit": {
                "message": format!("Commit {sha}"),
                "author": { "name": "Ada", "date": "2026-12-20T10:00:00Z" },
                "committer": { "name": "GitHub", "date": "2026-12-21T10:00:00Z" }
            },
            "author": null,
            "parents": parents.iter().map(|sha| json!({ "sha": sha })).collect::<Vec<_>>()
        })
    }

    /// The commits `c{from}` to `c{to}` in a line, oldest first.
    fn line(from: usize, to: usize) -> Vec<Value> {
        (from..=to)
            .map(|index| {
                let parent = format!("c{}", index - 1);
                commit(&format!("c{index}"), &[&parent])
            })
            .collect()
    }

    fn shas(range: &CommitRange) -> Vec<&str> {
        range
            .commits
            .iter()
            .map(|commit| commit.sha.as_str())
            .collect()
    }

    #[tokio::test]
    async fn a_comparison_counts_both_ways() {
        let mock = MockHttpClient::new().on(
            HttpMethod::Get,
            "/repos/acme/app/compare/m1...n1?per_page=1",
            200,
            r#"{"ahead_by":3,"behind_by":1,"total_commits":3,"commits":[]}"#,
        );
        assert_eq!(
            compare_counts_with_client(&mock, BASE, "t", "acme", "app", "m1", "n1")
                .await
                .unwrap(),
            AheadBehind {
                ahead_by:  3,
                behind_by: 1,
            }
        );
        let missing = MockHttpClient::new().on(HttpMethod::Get, "per_page=1", 404, "{}");
        assert!(matches!(
            compare_counts_with_client(&missing, BASE, "t", "acme", "app", "m1", "n1").await,
            Err(ReleaseApiError::RangeNotFound { .. })
        ));
    }

    #[tokio::test]
    async fn every_page_of_tags_is_read() {
        let tag =
            |index: usize| json!({ "name": format!("v0.{index}.0"), "commit": { "sha": "a" } });
        let first = Value::from((0..100).map(tag).collect::<Vec<_>>()).to_string();
        let second = json!([tag(100)]).to_string();
        let mock = MockHttpClient::new()
            .on(
                HttpMethod::Get,
                "/repos/acme/app/tags?per_page=100&page=1",
                200,
                &first,
            )
            .with_req_header("Authorization", "Bearer t")
            .on(
                HttpMethod::Get,
                "/repos/acme/app/tags?per_page=100&page=2",
                200,
                &second,
            );
        let tags = list_tags_with_client(&mock, BASE, "t", "acme", "app")
            .await
            .unwrap();
        assert_eq!(tags.tags.len(), 101);
        assert_eq!(tags.tags[100].name, "v0.100.0");
        assert!(!tags.truncated);
        assert_eq!(mock.request_count(), 2);
    }

    #[tokio::test]
    async fn a_repository_that_cannot_be_read_is_a_typed_error() {
        let mock = MockHttpClient::new().on(HttpMethod::Get, "&page=1", 404, "{}");
        let err = list_tags_with_client(&mock, BASE, "t", "acme", "app")
            .await
            .unwrap_err();
        assert!(
            matches!(err, ReleaseApiError::RepositoryNotFound { .. }),
            "{err:?}"
        );

        let mock = MockHttpClient::new().on(HttpMethod::Get, "&page=1", 403, "{}");
        let err = list_tags_with_client(&mock, BASE, "t", "acme", "app")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("rate limit"), "{err}");
    }

    #[tokio::test]
    async fn drafts_are_not_releases() {
        let body = json!([
            { "tag_name": "v2", "html_url": "https://github.test/v2", "draft": true },
            { "tag_name": "v1", "html_url": "https://github.test/v1", "body": "Notes",
              "published_at": "2026-12-21T10:00:00Z", "draft": false }
        ])
        .to_string();
        let mock = MockHttpClient::new().on(
            HttpMethod::Get,
            "/repos/acme/app/releases?per_page=100&page=1",
            200,
            &body,
        );
        let releases = list_releases_with_client(&mock, BASE, "t", "acme", "app")
            .await
            .unwrap();
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].tag_name, "v1");
        assert_eq!(releases[0].body.as_deref(), Some("Notes"));
    }

    #[tokio::test]
    async fn a_missing_branch_has_no_head() {
        let mock = MockHttpClient::new()
            .on(
                HttpMethod::Get,
                "/repos/acme/app/branches/main",
                200,
                r#"{"commit": {"sha": "abc"}}"#,
            )
            .on(HttpMethod::Get, "/repos/acme/app/branches/gone", 404, "{}");
        for (branch, head) in [("main", Some("abc".to_string())), ("gone", None)] {
            assert_eq!(
                branch_head_with_client(&mock, BASE, "t", "acme", "app", branch)
                    .await
                    .unwrap(),
                head
            );
        }
    }

    #[tokio::test]
    async fn a_merge_is_one_commit_of_the_range() {
        // main: base - m1 - merge; side: base - s1 - s2 - merge
        let body = json!({
            "total_commits": 4,
            "commits": [
                commit("s1", &["base"]),
                commit("m1", &["base"]),
                commit("s2", &["s1"]),
                commit("merge", &["m1", "s2"]),
            ]
        })
        .to_string();
        let mock = MockHttpClient::new().on(
            HttpMethod::Get,
            "/repos/acme/app/compare/base...merge?per_page=100&page=1",
            200,
            &body,
        );
        let range = compare_commits_with_client(&mock, BASE, "t", "acme", "app", "base", "merge")
            .await
            .unwrap();
        assert_eq!(shas(&range), ["merge", "m1"]);
        assert!(!range.truncated);
        assert_eq!(range.commits[0].author_name, "Ada");
        assert_eq!(range.commits[0].author_login, None);
        assert_eq!(
            range.commits[0].committed_at,
            "2026-12-21T10:00:00Z".parse().ok()
        );
    }

    fn page(mock: MockHttpClient, number: usize, total: usize) -> MockHttpClient {
        let last = (number * 100).min(total);
        mock.on(
            HttpMethod::Get,
            &format!("?per_page=100&page={number}"),
            200,
            &json!({
                "total_commits": total,
                "commits": line((number - 1) * 100 + 1, last)
            })
            .to_string(),
        )
    }

    #[tokio::test]
    async fn a_comparison_is_read_to_its_last_page() {
        let mock = (1..=3).fold(MockHttpClient::new(), |mock, number| {
            page(mock, number, 250)
        });
        let range = compare_commits_with_client(&mock, BASE, "t", "acme", "app", "c0", "c250")
            .await
            .unwrap();
        assert_eq!(range.commits.len(), 250);
        assert_eq!(range.commits[0].sha, "c250");
        assert_eq!(range.commits[249].sha, "c1");
        assert!(!range.truncated);
        assert_eq!(mock.request_count(), 3);
    }

    #[tokio::test]
    async fn a_long_comparison_keeps_its_newest_commits() {
        let mock = [1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]
            .into_iter()
            .fold(MockHttpClient::new(), |mock, number| {
                page(mock, number, 1150)
            });
        let range = compare_commits_with_client(&mock, BASE, "t", "acme", "app", "c0", "c1150")
            .await
            .unwrap();
        assert_eq!(range.commits.len(), 950);
        assert_eq!(range.commits[0].sha, "c1150");
        assert!(range.truncated);
        assert_eq!(mock.request_count(), 11);
    }

    #[tokio::test]
    async fn commits_without_a_common_history_are_a_typed_error() {
        let mock = MockHttpClient::new().on(HttpMethod::Get, "&page=1", 404, "{}");
        let err = compare_commits_with_client(&mock, BASE, "t", "acme", "app", "a", "b")
            .await
            .unwrap_err();
        assert!(
            matches!(err, ReleaseApiError::RangeNotFound { .. }),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn a_whole_history_ends_at_the_first_commit_or_is_truncated() {
        let whole = json!([commit("b", &["a"]), commit("a", &[])]).to_string();
        let mock = MockHttpClient::new().on(
            HttpMethod::Get,
            "/repos/acme/app/commits?sha=b&per_page=100&page=1",
            200,
            &whole,
        );
        let range = list_commits_with_client(&mock, BASE, "t", "acme", "app", "b")
            .await
            .unwrap();
        assert_eq!(shas(&range), ["b", "a"]);
        assert!(!range.truncated);

        let mock = (1..=10).fold(MockHttpClient::new(), |mock, number| {
            let newest = 2000 - (number - 1) * 100;
            let mut commits = line(newest - 99, newest);
            commits.reverse();
            mock.on(
                HttpMethod::Get,
                &format!("&page={number}"),
                200,
                &Value::from(commits).to_string(),
            )
        });
        let range = list_commits_with_client(&mock, BASE, "t", "acme", "app", "c2000")
            .await
            .unwrap();
        assert_eq!(range.commits.len(), 1000);
        assert!(range.truncated);
    }

    #[tokio::test]
    async fn every_page_of_open_pull_requests_is_read() {
        let page = |numbers: std::ops::RangeInclusive<u64>| {
            Value::from(
                numbers
                    .map(|number| json!({ "number": number }))
                    .collect::<Vec<_>>(),
            )
            .to_string()
        };
        let mock = MockHttpClient::new()
            .on(
                HttpMethod::Get,
                "/repos/acme/app/pulls?state=open&per_page=100&page=1",
                200,
                &page(1..=100),
            )
            .on(
                HttpMethod::Get,
                "/repos/acme/app/pulls?state=open&per_page=100&page=2",
                200,
                &page(101..=103),
            );
        let open = open_pull_requests_with_client(&mock, BASE, "t", "acme", "app")
            .await
            .unwrap();
        assert_eq!(open.numbers.len(), 103);
        assert!(!open.truncated);
    }

    #[tokio::test]
    async fn a_commit_names_its_pull_requests() {
        let mock = MockHttpClient::new().on(
            HttpMethod::Get,
            "/repos/acme/app/commits/abc/pulls?per_page=100",
            200,
            r#"[{"number": 7, "merged_at": "2026-12-21T10:00:00Z"}, {"number": 9, "merged_at": null}]"#,
        );
        let pulls = pull_requests_of_commit_with_client(&mock, BASE, "t", "acme", "app", "abc")
            .await
            .unwrap();
        assert_eq!(pulls.iter().map(|pull| pull.number).collect::<Vec<_>>(), [
            7, 9
        ]);
        assert!(pulls[0].merged_at.is_some());
    }
}
