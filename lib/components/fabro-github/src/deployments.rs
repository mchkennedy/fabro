//! Reading where a repository is deployed.
//!
//! The deployments and their statuses are read with one GraphQL request, since
//! the REST API needs one for each deployment's statuses. It needs the
//! `deployments` permission, read only.

use std::fmt::Write as _;

use anyhow::{Context as _, anyhow};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{HttpClient, HttpMethod, github_headers};

/// The most deployments read of the repository as a whole, and of each named
/// environment: the newest ones.
const MAX_DEPLOYMENTS: usize = 100;
/// The most environments that are asked for by name.
pub const MAX_NAMED_ENVIRONMENTS: usize = 10;
/// The most statuses read of a deployment.
const MAX_STATUSES: usize = 30;

const TAG_REFS: &str = "refs/tags/";

#[derive(Debug, thiserror::Error)]
pub enum DeploymentApiError {
    /// The credentials may not read deployments.
    #[error("the GitHub credentials may not read the deployments of {owner}/{repo}")]
    Forbidden { owner: String, repo: String },
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// GitHub's name for how a deployment is going.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DeploymentStatusState {
    Success,
    Inactive,
    Failure,
    Error,
    /// Queued, pending, waiting, in progress, or a name that is new.
    #[serde(other)]
    Pending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentStatus {
    pub state:           DeploymentStatusState,
    pub created_at:      DateTime<Utc>,
    pub environment_url: Option<String>,
    pub log_url:         Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployment {
    pub id:          u64,
    pub environment: String,
    pub commit:      String,
    /// The tag it was made for; `None` for a branch or a bare commit.
    pub tag:         Option<String>,
    pub created_at:  DateTime<Utc>,
    /// Oldest first.
    pub statuses:    Vec<DeploymentStatus>,
}

/// A repository's newest deployments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Deployments {
    /// Each once, in no particular order.
    pub deployments: Vec<Deployment>,
    /// Whether there are older ones that were not read.
    pub truncated:   bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    nodes:     Vec<Option<Node>>,
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    database_id: Option<u64>,
    environment: Option<String>,
    commit_oid:  String,
    created_at:  DateTime<Utc>,
    #[serde(rename = "ref")]
    reference:   Option<Reference>,
    statuses:    Option<Statuses>,
}

#[derive(Deserialize)]
struct Reference {
    name:   String,
    prefix: String,
}

#[derive(Deserialize)]
struct Statuses {
    nodes: Vec<Option<StatusNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusNode {
    state:           DeploymentStatusState,
    created_at:      DateTime<Utc>,
    environment_url: Option<String>,
    log_url:         Option<String>,
}

impl Node {
    /// `None` for one that names no environment.
    fn deployment(self) -> Option<Deployment> {
        let mut statuses = self
            .statuses
            .into_iter()
            .flat_map(|statuses| statuses.nodes)
            .flatten()
            .map(|status| DeploymentStatus {
                state:           status.state,
                created_at:      status.created_at,
                environment_url: status.environment_url.filter(|url| !url.is_empty()),
                log_url:         status.log_url.filter(|url| !url.is_empty()),
            })
            .collect::<Vec<_>>();
        // GitHub lists the newest first. Two of the same second stay in the
        // order they were made.
        statuses.reverse();
        statuses.sort_by_key(|status| status.created_at);
        Some(Deployment {
            id: self.database_id?,
            environment: self.environment?,
            commit: self.commit_oid,
            tag: self
                .reference
                .filter(|reference| reference.prefix == TAG_REFS)
                .map(|reference| reference.name),
            created_at: self.created_at,
            statuses,
        })
    }
}

/// The query and its variables. Every environment has its own list, so that
/// one with many deployments does not push another's out.
fn query(owner: &str, repo: &str, environments: &[String]) -> Value {
    let mut parameters = "$owner: String!, $name: String!".to_string();
    let mut variables = Map::from_iter([
        ("owner".to_string(), json!(owner)),
        ("name".to_string(), json!(repo)),
    ]);
    let order =
        format!("first: {MAX_DEPLOYMENTS}, orderBy: {{field: CREATED_AT, direction: DESC}}");
    let mut lists = format!("recent: deployments({order}) {{ ...Listed }}");
    for (index, environment) in environments.iter().take(MAX_NAMED_ENVIRONMENTS).enumerate() {
        let _ = write!(parameters, ", $e{index}: [String!]");
        let _ = write!(
            lists,
            " e{index}: deployments({order}, environments: $e{index}) {{ ...Listed }}"
        );
        variables.insert(format!("e{index}"), json!([environment]));
    }
    let query = format!(
        "query({parameters}) {{ repository(owner: $owner, name: $name) {{ {lists} }} }}
fragment Listed on DeploymentConnection {{
  nodes {{
    databaseId environment commitOid createdAt
    ref {{ name prefix }}
    statuses(first: {MAX_STATUSES}) {{ nodes {{ state createdAt environmentUrl logUrl }} }}
  }}
  pageInfo {{ hasNextPage }}
}}"
    );
    json!({ "query": query, "variables": variables })
}

/// Whether a GraphQL error says that the credentials are not enough.
fn is_forbidden(error: &Value) -> bool {
    matches!(
        error["type"].as_str(),
        Some("FORBIDDEN" | "INSUFFICIENT_SCOPES")
    ) || error["message"]
        .as_str()
        .is_some_and(|message| message.starts_with("Resource not accessible"))
}

/// The newest deployments of the repository, and the newest ones to each of
/// `environments`, with their statuses.
pub async fn list_deployments_with_client(
    client: &impl HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
    environments: &[String],
) -> Result<Deployments, DeploymentApiError> {
    let auth = format!("Bearer {token}");
    let url = format!("{base_url}/graphql");
    let resp = client
        .request(
            HttpMethod::Post,
            &url,
            &github_headers(&auth),
            Some(&query(owner, repo, environments)),
        )
        .await
        .context("Failed to list deployments")?;
    if resp.status != 200 {
        return Err(anyhow!(
            "Unexpected status {} reading the deployments of {owner}/{repo}",
            resp.status
        )
        .into());
    }
    let mut body: Value = resp.json().context("Failed to parse the deployments")?;
    if let Some(errors) = body["errors"]
        .as_array()
        .filter(|errors| !errors.is_empty())
    {
        if errors.iter().any(is_forbidden) {
            return Err(DeploymentApiError::Forbidden {
                owner: owner.to_string(),
                repo:  repo.to_string(),
            });
        }
        let message = errors[0]["message"].as_str().unwrap_or("no message");
        return Err(
            anyhow!("GitHub could not list the deployments of {owner}/{repo}: {message}").into(),
        );
    }
    let Value::Object(lists) = body["data"]["repository"].take() else {
        return Err(anyhow!(
            "{owner}/{repo} was not found, or the GitHub credentials cannot read it"
        )
        .into());
    };

    let mut found = Deployments::default();
    for (_, list) in lists {
        let page: Page = serde_json::from_value(list).context("Failed to parse the deployments")?;
        found.truncated |= page.page_info.has_next_page;
        for deployment in page
            .nodes
            .into_iter()
            .flatten()
            .filter_map(Node::deployment)
        {
            if !found
                .deployments
                .iter()
                .any(|known| known.id == deployment.id)
            {
                found.deployments.push(deployment);
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::tests_mock::MockHttpClient;

    const BASE: &str = "https://api.test";

    fn node(id: u64, environment: &str, reference: &Value) -> Value {
        json!({
            "databaseId": id,
            "environment": environment,
            "commitOid": format!("{id:040x}"),
            "createdAt": "2026-12-20T10:00:00Z",
            "ref": reference,
            "statuses": { "nodes": [
                { "state": "SUCCESS", "createdAt": "2026-12-20T10:05:00Z",
                  "environmentUrl": "https://app.example.com", "logUrl": "" },
                { "state": "IN_PROGRESS", "createdAt": "2026-12-20T10:01:00Z",
                  "environmentUrl": null, "logUrl": null },
            ] },
        })
    }

    fn list(nodes: &[Value], more: bool) -> Value {
        json!({ "nodes": nodes, "pageInfo": { "hasNextPage": more } })
    }

    async fn read(status: u16, body: &Value) -> Result<Deployments, DeploymentApiError> {
        let mock =
            MockHttpClient::new().on(HttpMethod::Post, "/graphql", status, &body.to_string());
        list_deployments_with_client(&mock, BASE, "t", "acme", "app", &["production".to_string()])
            .await
    }

    #[tokio::test]
    async fn deployments_are_read_once_with_their_statuses_in_order() {
        let tag = json!({ "name": "v1.4.0", "prefix": "refs/tags/" });
        let branch = json!({ "name": "main", "prefix": "refs/heads/" });
        let found = read(
            200,
            &json!({ "data": { "repository": {
                "recent": list(&[node(2, "preview", &branch), node(1, "production", &tag)], true),
                "e0": list(&[node(1, "production", &tag), node(3, "production", &Value::Null)], false),
            } } }),
        )
        .await
        .unwrap();
        assert!(found.truncated);
        let mut ids = found.deployments.iter().map(|d| d.id).collect::<Vec<_>>();
        ids.sort_unstable();
        assert_eq!(ids, [1, 2, 3]);
        let first = found.deployments.iter().find(|d| d.id == 1).unwrap();
        assert_eq!(first.tag.as_deref(), Some("v1.4.0"));
        assert_eq!(
            first
                .statuses
                .iter()
                .map(|status| status.state)
                .collect::<Vec<_>>(),
            [
                DeploymentStatusState::Pending,
                DeploymentStatusState::Success
            ]
        );
        assert_eq!(first.statuses[1].log_url, None);
        let of_branch = found.deployments.iter().find(|d| d.id == 2).unwrap();
        assert_eq!(of_branch.tag, None);
    }

    #[tokio::test]
    async fn a_missing_permission_is_told_from_another_failure() {
        let refused = read(
            200,
            &json!({ "data": { "repository": null }, "errors": [
                { "type": "FORBIDDEN", "message": "Resource not accessible by integration" }
            ] }),
        )
        .await;
        assert!(matches!(refused, Err(DeploymentApiError::Forbidden { .. })));
        for (status, body) in [
            (502, json!({})),
            (
                200,
                json!({ "errors": [{ "message": "Something went wrong" }] }),
            ),
            (200, json!({ "data": { "repository": null } })),
        ] {
            assert!(
                matches!(read(status, &body).await, Err(DeploymentApiError::Other(_))),
                "{body}"
            );
        }
    }

    #[test]
    fn an_environment_is_a_variable_and_not_part_of_the_query() {
        let body = query("acme", "app", &["prod\") { x }".to_string()]);
        assert!(!body["query"].as_str().unwrap().contains("prod"));
        assert_eq!(body["variables"]["e0"], json!(["prod\") { x }"]));
    }
}
