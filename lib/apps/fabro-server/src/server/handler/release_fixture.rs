//! A server with one project, `acme/app`, and a GitHub in this process that
//! has its commits, tags, releases and pull requests.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};

use axum::body::{Body, Bytes};
use axum::extract::RawQuery;
use axum::http::{Method, Request, Uri, header};
use chrono::Utc;
use fabro_static::EnvVars;
use fabro_store::{RunProjection, RunSummaryStore};
use fabro_types::{
    BlockedReason, Conclusion, DirtyStatus, FailureReason, GitContext, GitRunTarget,
    InterviewQuestionRecord, PendingInterviewRecord, RunId, RunStatus, StageHandler, StageOutcome,
    SuccessReason, test_support as types_test_support,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tower::ServiceExt;

use super::super::{AppState, IntoResponse, Json, Response, Router, StatusCode, run_records};
use crate::github_webhooks::{WEBHOOK_SECRET_ENV, compute_signature};
use crate::project_setup::test_support::{FakeRepoHost, empty_upstream, push_commit};
use crate::test_support::{TestAppStateBuilder, TestAutomationRunMaterializer, build_test_router};

pub(super) const RELEASE_TOML: &str = r#"_version = 1
[workflow]
graph = "workflow.fabro"
[run.inputs]
tag = ""
base_tag = ""
head_sha = ""
track = ""
prerelease = ""
planned_items = ""
"#;
pub(super) const RELEASE_GRAPH: &str = r#"digraph Release {
    start [shape=Mdiamond]
    work [prompt="Release {{ inputs.version }}"]
    exit [shape=Msquare]
    start -> work -> exit
}"#;

pub(super) const ROLLBACK_TOML: &str = r#"_version = 1
[workflow]
graph = "workflow.fabro"
[run.inputs]
from_sha = ""
to_sha = ""
branch = ""
track = ""
deploy_target = ""
rollback_command = ""
"#;
pub(super) const ROLLBACK_GRAPH: &str = r#"digraph Rollback {
    start [shape=Mdiamond]
    work [prompt="Roll back {{ inputs.from_tag }} to {{ inputs.to_tag }}"]
    exit [shape=Msquare]
    start -> work -> exit
}"#;

pub(super) const IMPLEMENT_TOML: &str = r#"_version = 1
[workflow]
graph = "workflow.fabro"
[run.inputs]
slug = ""
request = ""
"#;
pub(super) const IMPLEMENT_GRAPH: &str = r#"digraph Implement {
    start [shape=Mdiamond]
    work [prompt="Implement {{ inputs.slug }}: {{ inputs.request }}"]
    exit [shape=Msquare]
    start -> work -> exit
}"#;

// -- A GitHub for one repository, acme/app ----------------------------------

#[derive(Clone)]
pub(super) struct FakeCommit {
    pub(super) message: String,
    pub(super) parents: Vec<String>,
}

#[derive(Default)]
pub(super) struct FakeRepository {
    pub(super) commits:          BTreeMap<String, FakeCommit>,
    /// In the order they were made, which is oldest first.
    pub(super) order:            Vec<String>,
    pub(super) tags:             Vec<(String, String)>,
    pub(super) releases:         Vec<Value>,
    pub(super) branches:         BTreeMap<String, String>,
    pub(super) pulls:            BTreeMap<String, Value>,
    pub(super) open:             Vec<u64>,
    /// Paths that answer 403.
    pub(super) refused:          Vec<&'static str>,
    pub(super) requests:         Vec<String>,
    /// Pull requests by number, as one is read.
    pub(super) proposed:         BTreeMap<u64, Value>,
    /// The tree of each commit that shares one with another.
    pub(super) trees:            BTreeMap<String, String>,
    /// Tag objects without a ref yet.
    pub(super) objects:          BTreeMap<String, String>,
    /// Deployments as GraphQL has them, newest first.
    pub(super) deployments:      Vec<Value>,
    /// What reading them answers instead: a status and a body.
    pub(super) deployments_fail: Option<(u16, Value)>,
    /// How often they were read.
    pub(super) deployment_reads: usize,
    /// What was written: the method and the path, and what for.
    pub(super) written:          Vec<String>,
    /// Whether merging one branch into another conflicts.
    pub(super) conflicts:        bool,
}

#[derive(Clone, Default)]
pub(super) struct FakeGitHub(Arc<Mutex<FakeRepository>>);

const WEBHOOK_SECRET: &str = "test-webhook-secret";

pub(super) fn sha(index: usize) -> String {
    format!("{index:040x}")
}

impl FakeGitHub {
    pub(super) fn with<T>(&self, act: impl FnOnce(&mut FakeRepository) -> T) -> T {
        act(&mut self.0.lock().unwrap())
    }

    /// Commit on `main` and return the commit's id.
    pub(super) fn commit(&self, message: &str) -> String {
        self.commit_with(message, &[])
    }

    /// Commit on `main`, merging `merged` into it.
    pub(super) fn commit_with(&self, message: &str, merged: &[&str]) -> String {
        self.with(|repository| {
            let id = sha(repository.order.len() + 1);
            let parents = repository
                .branches
                .get("main")
                .cloned()
                .into_iter()
                .chain(merged.iter().map(ToString::to_string))
                .collect();
            repository.commits.insert(id.clone(), FakeCommit {
                message: message.to_string(),
                parents,
            });
            repository.order.push(id.clone());
            repository.branches.insert("main".to_string(), id.clone());
            id
        })
    }

    /// Commit on `branch`, which must exist, and return the commit's id.
    pub(super) fn commit_on(&self, branch: &str, message: &str) -> String {
        self.with(|repository| {
            let id = sha(repository.order.len() + 1);
            let parent = repository.branches[branch].clone();
            repository.commits.insert(id.clone(), FakeCommit {
                message: message.to_string(),
                parents: vec![parent],
            });
            repository.order.push(id.clone());
            repository.branches.insert(branch.to_string(), id.clone());
            id
        })
    }

    /// Merge pull request `number`, as GitHub's merge button does: with a
    /// merge commit, or squashed into one new commit. Returns the commit it
    /// left on `main`.
    pub(super) fn merge_pull(&self, number: u64, squash: bool) -> String {
        let (head, branch, title) = self.with(|repository| {
            let pull = &repository.proposed[&number];
            let field = |value: &Value| value.as_str().unwrap_or_default().to_string();
            (
                field(&pull["head"]["sha"]),
                field(&pull["head"]["ref"]),
                field(&pull["title"]),
            )
        });
        let merged = if squash {
            self.commit(&format!("{title} (#{number})"))
        } else {
            let message = format!("Merge pull request #{number} from acme/{branch}\n\n{title}");
            self.commit_with(&message, &[&head])
        };
        self.close(number, Some(&merged));
        merged
    }

    /// Commit off `parent` and not on `main`.
    pub(super) fn side_commit(&self, message: &str, parent: &str) -> String {
        self.with(|repository| {
            let id = sha(repository.order.len() + 1);
            repository.commits.insert(id.clone(), FakeCommit {
                message: message.to_string(),
                parents: vec![parent.to_string()],
            });
            repository.order.push(id.clone());
            id
        })
    }

    pub(super) fn tag(&self, name: &str, commit: &str) {
        self.with(|repository| {
            repository.tags.push((name.to_string(), commit.to_string()));
        });
    }

    pub(super) fn release(&self, tag: &str) {
        self.with(|repository| {
            repository.releases.push(json!({
                "tag_name": tag,
                "html_url": format!("https://github.com/acme/app/releases/tag/{tag}"),
                "body": format!("Notes of {tag}"),
                "published_at": "2026-12-20T10:00:00Z",
                "draft": false,
            }));
        });
    }

    /// Deploy `reference`, a tag or a commit, to `environment` at a minute of
    /// the day. Returns the deployment's id.
    pub(super) fn deploy(&self, environment: &str, reference: &str, minute: u32) -> u64 {
        self.with(|repository| {
            let id = repository.deployments.len() as u64 + 1;
            let tagged = repository.tags.iter().find(|(tag, _)| tag == reference);
            let commit = tagged.map_or(reference, |(_, commit)| commit.as_str());
            let at = format!("2026-12-20T10:{minute:02}:00Z");
            repository.deployments.insert(
                0,
                json!({
                    "databaseId": id,
                    "environment": environment,
                    "commitOid": commit,
                    "createdAt": at,
                    "ref": tagged.map(|(tag, _)| json!({ "name": tag, "prefix": "refs/tags/" })),
                    "statuses": { "nodes": [{
                        "state": "SUCCESS", "createdAt": at,
                        "environmentUrl": format!("https://{environment}.example.com"),
                        "logUrl": null,
                    }] },
                }),
            );
            id
        })
    }

    fn deployed(&self, body: &Value) -> Response {
        self.with(|repository| {
            repository.deployment_reads += 1;
            if let Some((status, body)) = &repository.deployments_fail {
                return (StatusCode::from_u16(*status).unwrap(), Json(body.clone()))
                    .into_response();
            }
            let list = |only: Option<&Value>| {
                let nodes = repository
                    .deployments
                    .iter()
                    .filter(|node| only.is_none_or(|only| node["environment"] == *only))
                    .collect::<Vec<_>>();
                json!({ "nodes": nodes, "pageInfo": { "hasNextPage": false } })
            };
            let mut lists = serde_json::Map::from_iter([("recent".to_string(), list(None))]);
            for (name, value) in body["variables"].as_object().unwrap() {
                if let Some([environment]) = value.as_array().map(Vec::as_slice) {
                    lists.insert(name.clone(), list(Some(environment)));
                }
            }
            Json(json!({ "data": { "repository": lists } })).into_response()
        })
    }

    /// The requests made since the last call, without their query.
    pub(super) fn take_requests(&self) -> Vec<String> {
        self.with(|repository| std::mem::take(&mut repository.requests))
    }

    pub(super) async fn serve(&self) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let github = self.clone();
        let app = Router::new().fallback(
            move |method: Method, uri: Uri, RawQuery(query): RawQuery, body: Bytes| {
                let github = github.clone();
                async move {
                    if method == Method::GET {
                        github.answer(uri.path(), query.as_deref().unwrap_or_default())
                    } else {
                        let body = serde_json::from_slice(&body).unwrap();
                        if uri.path() == "/graphql" {
                            return github.deployed(&body);
                        }
                        github.write(&method, uri.path(), &body)
                    }
                }
            },
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{address}")
    }

    /// A pull request with `commit`, open against `main`.
    pub(super) fn propose(&self, number: u64, commit: &str) {
        self.with(|repository| {
            repository.proposed.insert(
                number,
                json!({
                    "state": "open",
                    "merged_at": null,
                    "merge_commit_sha": sha(999),
                    "head": { "sha": commit, "ref": format!("release/{number}") },
                    "base": { "ref": "main" },
                }),
            );
        });
    }

    pub(super) fn close(&self, number: u64, merged_as: Option<&str>) {
        self.with(|repository| {
            let pull = repository.proposed.get_mut(&number).unwrap();
            pull["state"] = json!("closed");
            if let Some(commit) = merged_as {
                pull["merged_at"] = json!("2026-12-20T10:00:00Z");
                pull["merge_commit_sha"] = json!(commit);
            }
        });
    }

    /// What was written since the last call.
    pub(super) fn take_written(&self) -> Vec<String> {
        self.with(|repository| std::mem::take(&mut repository.written))
    }

    fn write(&self, method: &Method, path: &str, body: &Value) -> Response {
        self.with(|repository| {
            let path = path.strip_prefix("/repos/acme/app").unwrap();
            if repository
                .refused
                .iter()
                .any(|refused| *refused == format!("{method} {path}"))
            {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "message": "Resource not accessible by integration" })),
                )
                    .into_response();
            }
            let text = |field: &str| body[field].as_str().unwrap().to_string();
            if let Some(branch) = path.strip_prefix("/git/refs/heads/") {
                assert_eq!(*method, Method::PATCH);
                let to = text("sha");
                let from = repository.branches[branch].clone();
                if !repository.reachable(&to).contains(&from) {
                    return (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({ "message": "Update is not a fast forward" })),
                    )
                        .into_response();
                }
                repository
                    .written
                    .push(format!("fast-forward {branch} to {to}"));
                repository.branches.insert(branch.to_string(), to.clone());
                return Json(json!({ "object": { "sha": to } })).into_response();
            }
            match path {
                "/git/tags" => {
                    let object = format!("object-{}", repository.objects.len());
                    repository
                        .written
                        .push(format!("tag object: {}", text("message")));
                    repository.objects.insert(object.clone(), text("object"));
                    (StatusCode::CREATED, Json(json!({ "sha": object }))).into_response()
                }
                "/git/refs" if text("ref").starts_with("refs/heads/") => {
                    let branch = text("ref").replace("refs/heads/", "");
                    if repository.branches.contains_key(&branch) {
                        return (
                            StatusCode::UNPROCESSABLE_ENTITY,
                            Json(json!({ "message": "Reference already exists" })),
                        )
                            .into_response();
                    }
                    let commit = text("sha");
                    repository
                        .written
                        .push(format!("branch {branch} at {commit}"));
                    repository.branches.insert(branch, commit.clone());
                    (
                        StatusCode::CREATED,
                        Json(json!({ "object": { "sha": commit } })),
                    )
                        .into_response()
                }
                "/merges" => {
                    let (base, head) = (text("base"), text("head"));
                    let at = repository.branches[&base].clone();
                    if repository.reachable(&at).contains(&head) {
                        return StatusCode::NO_CONTENT.into_response();
                    }
                    if repository.conflicts {
                        return (
                            StatusCode::CONFLICT,
                            Json(json!({ "message": "Merge conflict" })),
                        )
                            .into_response();
                    }
                    let id = sha(repository.order.len() + 1);
                    repository.commits.insert(id.clone(), FakeCommit {
                        message: text("commit_message"),
                        parents: vec![at, head.clone()],
                    });
                    repository.order.push(id.clone());
                    repository.branches.insert(base.clone(), id.clone());
                    repository.written.push(format!("merge {head} into {base}"));
                    (StatusCode::CREATED, Json(json!({ "sha": id }))).into_response()
                }
                "/pulls" => {
                    let (base, head) = (text("base"), text("head"));
                    let number = 100 + repository.proposed.len() as u64;
                    let commit = repository.branches[&head].clone();
                    repository
                        .written
                        .push(format!("pull request #{number} from {head} into {base}"));
                    let url = format!("https://github.com/acme/app/pull/{number}");
                    repository.proposed.insert(
                        number,
                        json!({
                            "number": number,
                            "html_url": url,
                            "node_id": format!("PR_{number}"),
                            "title": text("title"),
                            "body": text("body"),
                            "state": "open",
                            "merged_at": null,
                            "merge_commit_sha": null,
                            "head": { "sha": commit, "ref": head },
                            "base": { "ref": base },
                        }),
                    );
                    (
                        StatusCode::CREATED,
                        Json(json!({ "number": number, "html_url": url, "node_id": format!("PR_{number}") })),
                    )
                        .into_response()
                }
                "/git/refs" => {
                    let commit = repository.objects[&text("sha")].clone();
                    let tag = text("ref").replace("refs/tags/", "");
                    repository.written.push(format!("tag {tag} at {commit}"));
                    repository.tags.push((tag, commit));
                    (StatusCode::CREATED, Json(json!({}))).into_response()
                }
                "/releases" => {
                    let tag = text("tag_name");
                    repository.written.push(format!("release {tag}"));
                    let mut release = body.clone();
                    release["id"] = json!(repository.releases.len());
                    release["html_url"] =
                        json!(format!("https://github.com/acme/app/releases/tag/{tag}"));
                    release["published_at"] = json!("2026-12-20T10:00:00Z");
                    repository.releases.push(release);
                    (StatusCode::CREATED, Json(json!({}))).into_response()
                }
                _ => panic!("the fake GitHub does not know {method} {path}"),
            }
        })
    }

    pub(super) fn answer(&self, path: &str, query: &str) -> Response {
        self.with(|repository| {
            let Some(path) = path.strip_prefix("/repos/acme/app") else {
                return StatusCode::NOT_FOUND.into_response();
            };
            repository.requests.push(path.to_string());
            if repository
                .refused
                .iter()
                .any(|refused| path.ends_with(refused))
            {
                return StatusCode::FORBIDDEN.into_response();
            }
            repository.answer(path, query)
        })
    }
}

impl FakeRepository {
    pub(super) fn answer(&self, path: &str, query: &str) -> Response {
        let param = |name: &str| {
            query
                .split('&')
                .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
        };
        let page = |items: Vec<Value>| {
            let number: usize = param("page").map_or(1, |page| page.parse().unwrap());
            let size: usize = param("per_page").map_or(30, |size| size.parse().unwrap());
            items
                .into_iter()
                .skip((number - 1) * size)
                .take(size)
                .collect::<Vec<_>>()
        };
        if path == "/tags" {
            let tags = self
                .tags
                .iter()
                .map(|(name, commit)| json!({ "name": name, "commit": { "sha": commit } }))
                .collect();
            return Json(page(tags)).into_response();
        }
        if let (true, Some(head)) = (path == "/pulls", param("head")) {
            let head = head.replace("%3A", ":").replace("%2F", "/");
            let head = head.strip_prefix("acme:").unwrap_or(&head);
            let found = self
                .proposed
                .values()
                .filter(|pull| pull["state"] == "open" && pull["head"]["ref"] == head)
                .cloned()
                .collect();
            return Json(page(found)).into_response();
        }
        if path == "/pulls" {
            let open = self.open.iter().map(|number| json!({ "number": number }));
            return Json(page(open.collect())).into_response();
        }
        if let Some(number) = path.strip_prefix("/pulls/") {
            return Json(self.proposed[&number.parse().unwrap()].clone()).into_response();
        }
        if let Some(id) = path.strip_prefix("/git/commits/") {
            let Some(commit) = self.commits.get(id) else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let parents = commit.parents.iter().map(|sha| json!({ "sha": sha }));
            return Json(json!({
                "message": commit.message,
                "parents": parents.collect::<Vec<_>>(),
                "tree": { "sha": self.trees.get(id).map_or(id, String::as_str) },
            }))
            .into_response();
        }
        if let Some(branch) = path.strip_prefix("/git/ref/heads/") {
            return match self.branches.get(branch) {
                Some(head) => {
                    Json(json!({ "object": { "type": "commit", "sha": head } })).into_response()
                }
                None => StatusCode::NOT_FOUND.into_response(),
            };
        }
        if let Some(tag) = path.strip_prefix("/git/ref/tags/") {
            return match self.tags.iter().find(|(name, _)| name == tag) {
                Some((_, commit)) => {
                    Json(json!({ "object": { "type": "commit", "sha": commit } })).into_response()
                }
                None => StatusCode::NOT_FOUND.into_response(),
            };
        }
        if let Some(tag) = path.strip_prefix("/releases/tags/") {
            return match self
                .releases
                .iter()
                .find(|release| release["tag_name"] == tag)
            {
                Some(release) => Json(release.clone()).into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            };
        }
        if path == "/releases" {
            return Json(page(self.releases.clone())).into_response();
        }
        if let Some(branch) = path.strip_prefix("/branches/") {
            return match self.branches.get(branch) {
                Some(head) => Json(json!({ "commit": { "sha": head } })).into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            };
        }
        if let Some((base, head)) = path
            .strip_prefix("/compare/")
            .and_then(|range| range.split_once("..."))
        {
            let known = self.reachable(base);
            let commits = self
                .listed(head)
                .into_iter()
                .filter(|(id, _)| !known.contains(id))
                .map(|(_, commit)| commit)
                .collect::<Vec<_>>();
            let status = if base == head {
                "identical"
            } else if self.reachable(head).iter().any(|id| id == base) {
                "ahead"
            } else if self.reachable(base).iter().any(|id| id == head) {
                "behind"
            } else {
                "diverged"
            };
            let behind_by = self
                .reachable(base)
                .iter()
                .filter(|id| !self.reachable(head).contains(id))
                .count();
            let ahead_by = commits.len();
            return Json(json!({
                "status": status, "total_commits": ahead_by, "commits": page(commits),
                "ahead_by": ahead_by, "behind_by": behind_by,
            }))
            .into_response();
        }
        if path == "/commits" {
            let mut commits = self
                .listed(param("sha").unwrap())
                .into_iter()
                .map(|(_, commit)| commit)
                .collect::<Vec<_>>();
            commits.reverse();
            return Json(page(commits)).into_response();
        }
        if let Some(commit) = path
            .strip_prefix("/commits/")
            .and_then(|rest| rest.strip_suffix("/pulls"))
        {
            return Json(self.pulls.get(commit).cloned().unwrap_or_else(|| json!([])))
                .into_response();
        }
        StatusCode::NOT_FOUND.into_response()
    }

    pub(super) fn reachable(&self, from: &str) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        let mut next = vec![from.to_string()];
        while let Some(id) = next.pop() {
            if let Some(commit) = self.commits.get(&id) {
                if !found.contains(&id) {
                    next.extend(commit.parents.clone());
                    found.push(id);
                }
            }
        }
        found
    }

    /// The commits reachable from `head`, oldest first, as GitHub lists them.
    pub(super) fn listed(&self, head: &str) -> Vec<(String, Value)> {
        let reachable = self.reachable(head);
        self.order
            .iter()
            .filter(|id| reachable.contains(id))
            .map(|id| {
                let commit = &self.commits[id];
                let parents = commit
                    .parents
                    .iter()
                    .map(|sha| json!({ "sha": sha }))
                    .collect::<Vec<_>>();
                let value = json!({
                    "sha": id,
                    "commit": {
                        "message": commit.message,
                        "author": { "name": "Ada", "date": "2026-12-20T10:00:00Z" },
                        "committer": { "name": "GitHub", "date": "2026-12-20T10:00:00Z" },
                    },
                    "author": { "login": "ada" },
                    "parents": parents,
                });
                (id.clone(), value)
            })
            .collect()
    }
}

// -- The server under test --------------------------------------------------

pub(super) struct Fixture {
    pub(super) app:          axum::Router,
    pub(super) state:        Arc<AppState>,
    pub(super) github:       FakeGitHub,
    pub(super) materializer: TestAutomationRunMaterializer,
    configured:              bool,
    github_url:              String,
    upstream:                std::path::PathBuf,
    dir:                     Arc<tempfile::TempDir>,
}

pub(super) const FILES: &[(&str, &str)] = &[
    (".fabro/workflows/release/workflow.toml", RELEASE_TOML),
    (".fabro/workflows/release/workflow.fabro", RELEASE_GRAPH),
    (".fabro/workflows/rollback/workflow.toml", ROLLBACK_TOML),
    (".fabro/workflows/rollback/workflow.fabro", ROLLBACK_GRAPH),
    (".fabro/workflows/implement/workflow.toml", IMPLEMENT_TOML),
    (".fabro/workflows/implement/workflow.fabro", IMPLEMENT_GRAPH),
];

pub(super) async fn fixture() -> Fixture {
    fixture_with(FILES, true).await
}

pub(super) async fn fixture_with(files: &[(&str, &str)], configured: bool) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let upstream = empty_upstream(dir.path());
    push_commit(&upstream, files, &[]);
    let materializer = TestAutomationRunMaterializer::succeed(GitRunTarget {
        repo:   "acme/app".to_string(),
        branch: "main".to_string(),
        tag:    None,
        sha:    Some(sha(1)),
    });
    let github = FakeGitHub::default();
    let github_url = github.serve().await;
    let fixture = Fixture::start(
        Arc::new(dir),
        upstream,
        github,
        github_url,
        materializer,
        configured,
    );
    fixture
        .send(
            "POST",
            "/projects",
            Some(json!({
                "repository": "acme/app", "default_branch": "main", "environment_id": "default"
            })),
            None,
            StatusCode::CREATED,
        )
        .await;
    fixture
}

impl Fixture {
    fn start(
        dir: Arc<tempfile::TempDir>,
        upstream: std::path::PathBuf,
        github: FakeGitHub,
        github_url: String,
        materializer: TestAutomationRunMaterializer,
        configured: bool,
    ) -> Self {
        let mut settings = crate::test_support::default_test_server_settings();
        settings.server.integrations.github.strategy =
            fabro_types::settings::server::GithubIntegrationStrategy::Token;
        let mut entries = vec![
            (EnvVars::OPENAI_API_KEY, "test-openai-api-key"),
            (WEBHOOK_SECRET_ENV, WEBHOOK_SECRET),
        ];
        if configured {
            entries.push((EnvVars::GITHUB_TOKEN, "ghu_test"));
        }
        let state = TestAppStateBuilder::new()
            .runtime_settings(settings, fabro_config::RunLayer::default())
            .active_config_path(dir.path().join("settings.toml"))
            .vault_path(dir.path().join("secrets.json"))
            .vault_entries(entries)
            .github_api_base_url(github_url.clone())
            .automation_materializer(materializer.clone())
            .build();
        state
            .project_setup
            .set_host_override(Arc::new(FakeRepoHost::new(upstream.clone())));
        Self {
            app: build_test_router(Arc::clone(&state)),
            state,
            github,
            materializer,
            configured,
            github_url,
            upstream,
            dir,
        }
    }

    /// Another server on the same database, as after a restart.
    pub(super) fn restarted(&self) -> Self {
        Self::start(
            Arc::clone(&self.dir),
            self.upstream.clone(),
            self.github.clone(),
            self.github_url.clone(),
            self.materializer.clone(),
            self.configured,
        )
    }

    /// Deliver a signed webhook, as GitHub does.
    pub(super) async fn webhook(&self, event: &str, payload: Value) {
        let body = payload.to_string();
        let signature = compute_signature(WEBHOOK_SECRET.as_bytes(), body.as_bytes());
        let request = Request::post("/api/v1/webhooks/github")
            .header("x-hub-signature-256", signature)
            .header("x-github-event", event)
            .header("x-github-delivery", "delivery-1")
            .body(Body::from(body))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    pub(super) async fn respond(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        if_match: Option<&str>,
    ) -> Response {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"));
        if let Some(revision) = if_match {
            request = request.header(header::IF_MATCH, format!("\"{revision}\""));
        }
        let body = match body {
            Some(body) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        self.app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap()
    }

    pub(super) async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        if_match: Option<&str>,
        expected: StatusCode,
    ) -> Value {
        let response = self.respond(method, path, body, if_match).await;
        if expected == StatusCode::NO_CONTENT {
            assert_eq!(response.status(), expected, "{method} {path}");
            return Value::Null;
        }
        fabro_test::expect_axum_json(response, expected, format!("{method} {path}")).await
    }

    pub(super) async fn get(&self, path: &str) -> Value {
        self.send(
            "GET",
            &format!("/projects/app{path}"),
            None,
            None,
            StatusCode::OK,
        )
        .await
    }

    pub(super) async fn plan(&self, body: Value) -> Value {
        self.send(
            "POST",
            "/projects/app/releases",
            Some(body),
            None,
            StatusCode::CREATED,
        )
        .await
    }

    /// What a push to `main` has the server do: ask GitHub again.
    pub(super) async fn pushed(&self) {
        crate::server::github_triggers::handle_push(&self.state, "acme/app", "main").await;
    }

    pub(super) async fn cut(&self, release: &str, expected: StatusCode) -> Value {
        self.send(
            "POST",
            &format!("/projects/app/releases/{release}/cut"),
            None,
            None,
            expected,
        )
        .await
    }

    /// The error code of a refused cut.
    pub(super) async fn cut_refused(&self, release: &str, expected: StatusCode) -> String {
        code(&self.cut(release, expected).await)
    }

    /// End a run as its worker would.
    pub(super) async fn end(&self, run_id: &str, succeeded: bool) {
        let run_id: RunId = run_id.parse().unwrap();
        if !succeeded {
            let record = run_records::failed(FailureReason::WorkflowError, "2 tests failed");
            run_records::lifecycle(&self.state, run_id, record)
                .await
                .unwrap();
            return;
        }
        self.succeed(run_id, None).await;
    }

    /// Have a run wait for a person.
    pub(super) async fn ask(&self, run_id: &str) {
        let run_id = run_id.parse().unwrap();
        let loaded = self.state.load_run_projection(&run_id).await.unwrap();
        let mut projection = loaded.as_ref().clone();
        projection.status = RunStatus::Blocked {
            blocked_reason: BlockedReason::HumanInputRequired,
        };
        let question = InterviewQuestionRecord {
            id: "q-gate".to_string(),
            text: "Go on?".to_string(),
            ..InterviewQuestionRecord::default()
        };
        projection
            .pending_interviews
            .insert(question.id.clone(), PendingInterviewRecord {
                question,
                started_at: Utc::now(),
            });
        self.store_run(&projection).await;
    }

    /// End a run whose last command stage printed `output`.
    pub(super) async fn end_with(&self, run_id: &str, output: &str) {
        self.succeed(run_id.parse().unwrap(), Some(output.to_string()))
            .await;
    }

    /// End a run whose workflow opened pull request `number` with the release
    /// commit `commit`.
    pub(super) async fn end_proposing(&self, run_id: &str, number: u64, commit: &str) {
        self.github.propose(number, commit);
        let url = format!("https://github.com/acme/app/pull/{number}");
        let updates = json!({ "context_updates": {
            "release_approval": "waiting",
            "release_pull_request": { "number": number, "url": url, "commit": commit },
        }});
        let output = format!("Merge {url} to publish it\n{updates}\n");
        self.succeed(run_id.parse().unwrap(), Some(output)).await;
    }

    /// Only the engine records a success, and no engine runs here.
    async fn succeed(&self, run_id: RunId, proposed: Option<String>) {
        let mut projection = self
            .state
            .load_run_projection(&run_id)
            .await
            .unwrap()
            .as_ref()
            .clone();
        projection.status = RunStatus::Succeeded {
            reason: SuccessReason::Completed,
        };
        projection.conclusion = Some(Conclusion::outcome_only(
            Utc::now(),
            StageOutcome::Succeeded,
            None,
        ));
        if let Some(output) = proposed {
            let stage = projection.stage_entry("propose", 1, NonZeroU32::MIN);
            stage.handler = Some(StageHandler::Command);
            stage.output = Some(output);
        }
        self.store_run(&projection).await;
    }

    /// Write a run's row and projection as its projector does.
    pub(super) async fn store_run(&self, projection: &RunProjection) {
        let pool = self.state.stores.run_summaries.pool();
        let mut transaction = pool.begin().await.unwrap();
        RunSummaryStore::write_petri_run_row_on_connection(
            &mut transaction,
            &projection.spec.run_id,
            projection,
        )
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO petri_projection (run_id, projection_json, fold_json, positions_json, \
             stream_seq, updated_at_ms) VALUES (?, ?, '{}', '{}', 0, 0) \
             ON CONFLICT(run_id) DO UPDATE SET projection_json = excluded.projection_json",
        )
        .bind(projection.spec.run_id.to_string())
        .bind(serde_json::to_string(projection).unwrap())
        .execute(&mut *transaction)
        .await
        .unwrap();
        transaction.commit().await.unwrap();
    }
}

pub(super) fn code(body: &Value) -> String {
    body["errors"][0]["code"].as_str().unwrap().to_string()
}

pub(super) fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

pub(super) fn projection(title: &str) -> RunProjection {
    let mut spec = types_test_support::test_run_spec();
    spec.run_id = RunId::new();
    spec.workflow_slug = Some("implement".to_string());
    spec.git = Some(GitContext {
        origin_url: "https://github.com/acme/app".to_string(),
        branch:     "main".to_string(),
        sha:        None,
        dirty:      DirtyStatus::Clean,
    });
    RunProjection::new(title.to_string(), spec, Utc::now())
}

pub(super) fn list_of<'a>(releases: &'a Value, field: &str) -> Vec<&'a str> {
    releases["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|release| release[field].as_str().unwrap())
        .collect()
}
