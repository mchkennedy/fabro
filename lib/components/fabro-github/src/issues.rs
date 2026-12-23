//! Issue-side calls for team project triggers: a sender's permission on a
//! repository, an issue (or pull request) comment, and the conditional list
//! calls a server without a public URL polls instead of receiving webhooks.

use anyhow::{Context, anyhow, bail};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;

use crate::{GitHubContext, HttpClient, HttpMethod, github_headers};

/// A collaborator's effective permission on a repository, as GitHub's
/// `GET /repos/{owner}/{repo}/collaborators/{username}/permission` reports
/// it: `admin`, `maintain`, `write`, `triage`, `read` or `none`.
pub async fn collaborator_permission(
    ctx: &GitHubContext<'_>,
    owner: &str,
    repo: &str,
    username: &str,
) -> anyhow::Result<String> {
    let client = ctx.http_client()?;
    collaborator_permission_with_client(&client, ctx, owner, repo, username).await
}

pub async fn collaborator_permission_with_client(
    client: &impl HttpClient,
    ctx: &GitHubContext<'_>,
    owner: &str,
    repo: &str,
    username: &str,
) -> anyhow::Result<String> {
    #[derive(Deserialize)]
    struct Permission {
        permission: String,
    }

    let token = ctx
        .creds
        .resolve_bearer_token(
            client,
            owner,
            repo,
            ctx.base_url,
            serde_json::json!({ "metadata": "read" }),
        )
        .await?;
    let url = format!(
        "{}/repos/{owner}/{repo}/collaborators/{username}/permission",
        ctx.base_url
    );
    let auth = format!("Bearer {token}");
    let resp = client
        .request(HttpMethod::Get, &url, &github_headers(&auth), None)
        .await
        .context("Failed to fetch collaborator permission")?;
    match resp.status {
        200 => Ok(resp
            .json::<Permission>()
            .context("Failed to parse collaborator permission")?
            .permission),
        // Not a collaborator at all.
        404 => Ok("none".to_string()),
        status => bail!("Unexpected status {status} fetching collaborator permission"),
    }
}

/// Whether `permission` lets its holder start runs: write or above.
#[must_use]
pub fn permission_allows_triggers(permission: &str) -> bool {
    matches!(permission, "write" | "maintain" | "admin")
}

/// Post `body` as a comment on issue or pull request `number`.
pub async fn create_issue_comment(
    ctx: &GitHubContext<'_>,
    owner: &str,
    repo: &str,
    number: u64,
    body: &str,
) -> anyhow::Result<()> {
    let client = ctx.http_client()?;
    create_issue_comment_with_client(&client, ctx, owner, repo, number, body).await
}

pub async fn create_issue_comment_with_client(
    client: &impl HttpClient,
    ctx: &GitHubContext<'_>,
    owner: &str,
    repo: &str,
    number: u64,
    body: &str,
) -> anyhow::Result<()> {
    let token = ctx
        .creds
        .resolve_bearer_token(
            client,
            owner,
            repo,
            ctx.base_url,
            serde_json::json!({ "issues": "write", "pull_requests": "write" }),
        )
        .await?;
    let url = format!(
        "{}/repos/{owner}/{repo}/issues/{number}/comments",
        ctx.base_url
    );
    let auth = format!("Bearer {token}");
    let payload = serde_json::json!({ "body": body });
    let resp = client
        .request(
            HttpMethod::Post,
            &url,
            &github_headers(&auth),
            Some(&payload),
        )
        .await
        .context("Failed to create issue comment")?;
    match resp.status {
        201 => Ok(()),
        status => Err(anyhow!("Unexpected status {status} creating issue comment")),
    }
}

/// The author of a comment or the actor of an issue event.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GitHubUser {
    pub login:     String,
    /// The numeric user id: what a GitHub sign-in's identity is keyed on.
    #[serde(default)]
    pub id:        Option<u64>,
    #[serde(rename = "type", default)]
    pub user_type: String,
}

impl GitHubUser {
    /// Whether the account is a bot (an App or a `[bot]` account).
    #[must_use]
    pub fn is_bot(&self) -> bool {
        self.user_type.eq_ignore_ascii_case("bot") || self.login.ends_with("[bot]")
    }
}

/// An issue or pull request comment, as
/// `GET /repos/{owner}/{repo}/issues/comments` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct IssueComment {
    pub id:         u64,
    #[serde(default)]
    pub body:       String,
    pub user:       GitHubUser,
    /// The API URL of the issue the comment is on; its last segment is the
    /// issue number.
    pub issue_url:  String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl IssueComment {
    /// The number of the issue or pull request the comment is on.
    #[must_use]
    pub fn issue_number(&self) -> Option<u64> {
        self.issue_url.rsplit('/').next()?.parse().ok()
    }
}

/// An issue or pull request, as much of it as a trigger needs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct IssueRef {
    pub number:   u64,
    #[serde(default)]
    pub title:    String,
    pub html_url: String,
}

/// A label on an issue event.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EventLabel {
    pub name: String,
}

/// An issue event, as `GET /repos/{owner}/{repo}/issues/events` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct IssueEvent {
    pub id:         u64,
    pub event:      String,
    /// Absent for deleted accounts.
    pub actor:      Option<GitHubUser>,
    pub label:      Option<EventLabel>,
    pub issue:      Option<IssueRef>,
    pub created_at: DateTime<Utc>,
}

/// A conditional list call's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Polled<T> {
    /// `304 Not Modified`: nothing changed since the `ETag` sent.
    NotModified,
    Changed {
        items: Vec<T>,
        etag:  Option<String>,
    },
}

/// The most items a poll reads in one call.
pub const POLL_PAGE_SIZE: u32 = 100;

/// Comments on the repository's issues and pull requests updated at or
/// after `since`, oldest update first, sent with `If-None-Match: etag` so
/// an unchanged poll costs no rate limit.
pub async fn list_issue_comments_since(
    ctx: &GitHubContext<'_>,
    owner: &str,
    repo: &str,
    since: DateTime<Utc>,
    etag: Option<&str>,
) -> anyhow::Result<Polled<IssueComment>> {
    let client = ctx.http_client()?;
    list_issue_comments_since_with_client(&client, ctx, owner, repo, since, etag).await
}

pub async fn list_issue_comments_since_with_client(
    client: &impl HttpClient,
    ctx: &GitHubContext<'_>,
    owner: &str,
    repo: &str,
    since: DateTime<Utc>,
    etag: Option<&str>,
) -> anyhow::Result<Polled<IssueComment>> {
    let since = since.to_rfc3339_opts(SecondsFormat::Secs, true);
    let path = format!(
        "/repos/{owner}/{repo}/issues/comments?sort=updated&direction=asc&since={since}&per_page={POLL_PAGE_SIZE}"
    );
    conditional_list(client, ctx, owner, repo, &path, etag, "issue comments").await
}

/// The repository's most recent issue events, newest first, sent with
/// `If-None-Match: etag`.
pub async fn list_issue_events(
    ctx: &GitHubContext<'_>,
    owner: &str,
    repo: &str,
    etag: Option<&str>,
) -> anyhow::Result<Polled<IssueEvent>> {
    let client = ctx.http_client()?;
    list_issue_events_with_client(&client, ctx, owner, repo, etag).await
}

pub async fn list_issue_events_with_client(
    client: &impl HttpClient,
    ctx: &GitHubContext<'_>,
    owner: &str,
    repo: &str,
    etag: Option<&str>,
) -> anyhow::Result<Polled<IssueEvent>> {
    let path = format!("/repos/{owner}/{repo}/issues/events?per_page={POLL_PAGE_SIZE}");
    conditional_list(client, ctx, owner, repo, &path, etag, "issue events").await
}

async fn conditional_list<T: for<'de> Deserialize<'de>>(
    client: &impl HttpClient,
    ctx: &GitHubContext<'_>,
    owner: &str,
    repo: &str,
    path: &str,
    etag: Option<&str>,
    what: &str,
) -> anyhow::Result<Polled<T>> {
    let token = ctx
        .creds
        .resolve_bearer_token(
            client,
            owner,
            repo,
            ctx.base_url,
            serde_json::json!({ "issues": "read", "pull_requests": "read" }),
        )
        .await?;
    let url = format!("{}{path}", ctx.base_url);
    let auth = format!("Bearer {token}");
    let mut headers = github_headers(&auth).to_vec();
    if let Some(etag) = etag {
        headers.push(("If-None-Match", etag));
    }
    let resp = client
        .request(HttpMethod::Get, &url, &headers, None)
        .await
        .with_context(|| format!("Failed to list {what}"))?;
    match resp.status {
        304 => Ok(Polled::NotModified),
        200 => Ok(Polled::Changed {
            items: resp
                .json::<Vec<T>>()
                .with_context(|| format!("Failed to parse {what}"))?,
            etag:  resp.etag().map(str::to_string),
        }),
        status => bail!("Unexpected status {status} listing {what}"),
    }
}

/// Issue or pull request `number`.
pub async fn get_issue(
    ctx: &GitHubContext<'_>,
    owner: &str,
    repo: &str,
    number: u64,
) -> anyhow::Result<IssueRef> {
    let client = ctx.http_client()?;
    get_issue_with_client(&client, ctx, owner, repo, number).await
}

pub async fn get_issue_with_client(
    client: &impl HttpClient,
    ctx: &GitHubContext<'_>,
    owner: &str,
    repo: &str,
    number: u64,
) -> anyhow::Result<IssueRef> {
    let token = ctx
        .creds
        .resolve_bearer_token(
            client,
            owner,
            repo,
            ctx.base_url,
            serde_json::json!({ "issues": "read" }),
        )
        .await?;
    let url = format!("{}/repos/{owner}/{repo}/issues/{number}", ctx.base_url);
    let auth = format!("Bearer {token}");
    let resp = client
        .request(HttpMethod::Get, &url, &github_headers(&auth), None)
        .await
        .context("Failed to fetch issue")?;
    match resp.status {
        200 => resp.json::<IssueRef>().context("Failed to parse issue"),
        status => bail!("Unexpected status {status} fetching issue"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GitHubCredentials;
    use crate::tests_mock::MockHttpClient;

    fn creds() -> GitHubCredentials {
        GitHubCredentials::Pat("test-token".to_string())
    }

    #[tokio::test]
    async fn permission_is_read_and_a_non_collaborator_has_none() {
        let creds = creds();
        let ctx = GitHubContext::new(&creds, "https://api.github.test");
        let client = MockHttpClient::new()
            .on(
                HttpMethod::Get,
                "/repos/acme/app/collaborators/ada/permission",
                200,
                r#"{"permission":"write","role_name":"write"}"#,
            )
            .with_req_header("Authorization", "Bearer test-token")
            .on(
                HttpMethod::Get,
                "/repos/acme/app/collaborators/eve/permission",
                404,
                r#"{"message":"Not Found"}"#,
            );

        let ada = collaborator_permission_with_client(&client, &ctx, "acme", "app", "ada")
            .await
            .unwrap();
        let eve = collaborator_permission_with_client(&client, &ctx, "acme", "app", "eve")
            .await
            .unwrap();

        assert_eq!(ada, "write");
        assert_eq!(eve, "none");
        assert!(permission_allows_triggers(&ada));
        assert!(!permission_allows_triggers(&eve));
        assert!(!permission_allows_triggers("triage"));
        assert!(permission_allows_triggers("admin"));
    }

    #[tokio::test]
    async fn a_comment_is_posted_to_the_issue() {
        let creds = creds();
        let ctx = GitHubContext::new(&creds, "https://api.github.test");
        let client = MockHttpClient::new()
            .on(
                HttpMethod::Post,
                "/repos/acme/app/issues/7/comments",
                201,
                r#"{"id":1}"#,
            )
            .with_req_body(r#"{"body":"Started"}"#);

        create_issue_comment_with_client(&client, &ctx, "acme", "app", 7, "Started")
            .await
            .unwrap();
        assert_eq!(client.request_count(), 1);
    }

    #[tokio::test]
    async fn an_unchanged_poll_sends_if_none_match_and_reads_not_modified() {
        let creds = creds();
        let ctx = GitHubContext::new(&creds, "https://api.github.test");
        let since = "2026-12-01T10:00:00Z".parse().unwrap();
        let client = MockHttpClient::new()
            .on(
                HttpMethod::Get,
                "/repos/acme/app/issues/comments?sort=updated&direction=asc&since=2026-12-01T10:00:00Z&per_page=100",
                304,
                "",
            )
            .with_req_header("If-None-Match", "W/\"abc\"");

        let polled = list_issue_comments_since_with_client(
            &client,
            &ctx,
            "acme",
            "app",
            since,
            Some("W/\"abc\""),
        )
        .await
        .unwrap();
        assert_eq!(polled, Polled::NotModified);
    }

    #[tokio::test]
    async fn a_changed_poll_returns_comments_and_the_new_etag() {
        let creds = creds();
        let ctx = GitHubContext::new(&creds, "https://api.github.test");
        let since = "2026-12-01T10:00:00Z".parse().unwrap();
        let client = MockHttpClient::new()
            .on(
                HttpMethod::Get,
                "/repos/acme/app/issues/comments?sort=updated&direction=asc&since=2026-12-01T10:00:00Z&per_page=100",
                200,
                r#"[{"id":9,"body":"/fabro brief","user":{"login":"ada","type":"User"},
                    "issue_url":"https://api.github.test/repos/acme/app/issues/7",
                    "created_at":"2026-12-01T10:01:00Z","updated_at":"2026-12-01T10:01:00Z"}]"#,
            )
            .with_resp_etag("W/\"def\"");

        let Polled::Changed { items, etag } =
            list_issue_comments_since_with_client(&client, &ctx, "acme", "app", since, None)
                .await
                .unwrap()
        else {
            panic!("expected a changed poll");
        };
        assert_eq!(etag.as_deref(), Some("W/\"def\""));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].issue_number(), Some(7));
        assert!(!items[0].user.is_bot());
    }

    #[tokio::test]
    async fn issue_events_are_listed() {
        let creds = creds();
        let ctx = GitHubContext::new(&creds, "https://api.github.test");
        let client = MockHttpClient::new().on(
            HttpMethod::Get,
            "/repos/acme/app/issues/events?per_page=100",
            200,
            r#"[{"id":3,"event":"labeled","actor":{"login":"renovate[bot]","type":"Bot"},
                "label":{"name":"fabro:brief"},
                "issue":{"number":7,"title":"Add a thing","html_url":"https://github.com/acme/app/issues/7"},
                "created_at":"2026-12-01T10:01:00Z"}]"#,
        );

        let Polled::Changed { items, .. } =
            list_issue_events_with_client(&client, &ctx, "acme", "app", None)
                .await
                .unwrap()
        else {
            panic!("expected a changed poll");
        };
        assert_eq!(items[0].label.as_ref().unwrap().name, "fabro:brief");
        assert!(items[0].actor.as_ref().unwrap().is_bot());
    }
}
