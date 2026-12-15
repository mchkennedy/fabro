//! Issue-side calls for team project triggers: a sender's permission on a
//! repository, and an issue (or pull request) comment.

use anyhow::{Context, anyhow, bail};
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
}
