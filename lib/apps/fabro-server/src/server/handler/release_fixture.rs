//! A server with one project, `acme/app`, and a GitHub in this process that
//! has its commits, tags, releases and pull requests.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::RawQuery;
use axum::http::{Request, header};
use chrono::Utc;
use fabro_static::EnvVars;
use fabro_store::{RunProjection, RunSummaryStore};
use fabro_types::{
    Conclusion, DirtyStatus, FailureReason, GitContext, GitRunTarget, RunId, RunStatus,
    StageOutcome, SuccessReason, test_support as types_test_support,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tower::ServiceExt;

use super::super::{AppState, IntoResponse, Json, Response, Router, StatusCode, run_records};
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
    pub(super) commits:  BTreeMap<String, FakeCommit>,
    /// In the order they were made, which is oldest first.
    pub(super) order:    Vec<String>,
    pub(super) tags:     Vec<(String, String)>,
    pub(super) releases: Vec<Value>,
    pub(super) branches: BTreeMap<String, String>,
    pub(super) pulls:    BTreeMap<String, Value>,
    pub(super) open:     Vec<u64>,
    /// Paths that answer 403.
    pub(super) refused:  Vec<&'static str>,
    pub(super) requests: Vec<String>,
}

#[derive(Clone, Default)]
pub(super) struct FakeGitHub(Arc<Mutex<FakeRepository>>);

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

    /// The requests made since the last call, without their query.
    pub(super) fn take_requests(&self) -> Vec<String> {
        self.with(|repository| std::mem::take(&mut repository.requests))
    }

    pub(super) async fn serve(&self) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let github = self.clone();
        let app = Router::new().fallback(move |uri: axum::http::Uri, RawQuery(query): RawQuery| {
            let github = github.clone();
            async move { github.answer(uri.path(), query.as_deref().unwrap_or_default()) }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{address}")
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
        if path == "/pulls" {
            let open = self.open.iter().map(|number| json!({ "number": number }));
            return Json(page(open.collect())).into_response();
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
            return Json(json!({ "total_commits": commits.len(), "commits": page(commits) }))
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
    pub(super) _dir:         tempfile::TempDir,
}

pub(super) const FILES: &[(&str, &str)] = &[
    (".fabro/workflows/release/workflow.toml", RELEASE_TOML),
    (".fabro/workflows/release/workflow.fabro", RELEASE_GRAPH),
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
    let mut settings = crate::test_support::default_test_server_settings();
    settings.server.integrations.github.strategy =
        fabro_types::settings::server::GithubIntegrationStrategy::Token;
    let mut entries = vec![(EnvVars::OPENAI_API_KEY, "test-openai-api-key")];
    if configured {
        entries.push((EnvVars::GITHUB_TOKEN, "ghu_test"));
    }
    let state = TestAppStateBuilder::new()
        .runtime_settings(settings, fabro_config::RunLayer::default())
        .active_config_path(dir.path().join("settings.toml"))
        .vault_path(dir.path().join("secrets.json"))
        .vault_entries(entries)
        .github_api_base_url(github.serve().await)
        .automation_materializer(materializer.clone())
        .build();
    state
        .project_setup
        .set_host_override(Arc::new(FakeRepoHost::new(upstream)));
    let fixture = Fixture {
        app: build_test_router(Arc::clone(&state)),
        state,
        github,
        materializer,
        _dir: dir,
    };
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
        // Only the engine records a success, and no engine runs here.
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
