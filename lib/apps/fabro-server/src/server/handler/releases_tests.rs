use std::collections::BTreeMap;
use std::sync::Mutex;

use axum::body::Body;
use axum::extract::RawQuery;
use axum::http::{Request, header};
use fabro_static::EnvVars;
use fabro_store::{RunProjection, RunSummaryStore};
use fabro_types::{
    BlockedReason, Conclusion, FailureReason, GitRunTarget, InterviewQuestionRecord,
    PendingInterviewRecord, PullRequestLink, RunId, RunStatus, StageOutcome, StageState,
    SuccessReason, first_event_seq, test_support as types_test_support,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tower::ServiceExt;

use super::super::super::run_records;
use super::*;
use crate::project_setup::test_support::{FakeRepoHost, empty_upstream, push_commit};
use crate::test_support::{TestAppStateBuilder, TestAutomationRunMaterializer, build_test_router};

const RELEASE_TOML: &str = r#"_version = 1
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
const RELEASE_GRAPH: &str = r#"digraph Release {
    start [shape=Mdiamond]
    work [prompt="Release {{ inputs.version }}"]
    exit [shape=Msquare]
    start -> work -> exit
}"#;

// -- A GitHub for one repository, acme/app ----------------------------------

#[derive(Clone)]
struct FakeCommit {
    message: String,
    parents: Vec<String>,
}

#[derive(Default)]
struct FakeRepository {
    commits:  BTreeMap<String, FakeCommit>,
    /// In the order they were made, which is oldest first.
    order:    Vec<String>,
    tags:     Vec<(String, String)>,
    releases: Vec<Value>,
    branches: BTreeMap<String, String>,
    pulls:    BTreeMap<String, Value>,
    /// Paths that answer 403.
    refused:  Vec<&'static str>,
    requests: Vec<String>,
}

#[derive(Clone, Default)]
struct FakeGitHub(Arc<Mutex<FakeRepository>>);

fn sha(index: usize) -> String {
    format!("{index:040x}")
}

impl FakeGitHub {
    fn with<T>(&self, act: impl FnOnce(&mut FakeRepository) -> T) -> T {
        act(&mut self.0.lock().unwrap())
    }

    /// Commit on `main` and return the commit's id.
    fn commit(&self, message: &str) -> String {
        self.commit_with(message, &[])
    }

    /// Commit on `main`, merging `merged` into it.
    fn commit_with(&self, message: &str, merged: &[&str]) -> String {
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
    fn side_commit(&self, message: &str, parent: &str) -> String {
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

    fn tag(&self, name: &str, commit: &str) {
        self.with(|repository| {
            repository.tags.push((name.to_string(), commit.to_string()));
        });
    }

    fn release(&self, tag: &str) {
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
    fn take_requests(&self) -> Vec<String> {
        self.with(|repository| std::mem::take(&mut repository.requests))
    }

    async fn serve(&self) -> String {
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

    fn answer(&self, path: &str, query: &str) -> Response {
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
    fn answer(&self, path: &str, query: &str) -> Response {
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

    fn reachable(&self, from: &str) -> Vec<String> {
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
    fn listed(&self, head: &str) -> Vec<(String, Value)> {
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

struct Fixture {
    app:          axum::Router,
    state:        Arc<AppState>,
    github:       FakeGitHub,
    materializer: TestAutomationRunMaterializer,
    _dir:         tempfile::TempDir,
}

const FILES: &[(&str, &str)] = &[
    (".fabro/workflows/release/workflow.toml", RELEASE_TOML),
    (".fabro/workflows/release/workflow.fabro", RELEASE_GRAPH),
];

async fn fixture() -> Fixture {
    fixture_with(FILES, true).await
}

async fn fixture_with(files: &[(&str, &str)], configured: bool) -> Fixture {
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
    async fn respond(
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

    async fn send(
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

    async fn get(&self, path: &str) -> Value {
        self.send(
            "GET",
            &format!("/projects/app{path}"),
            None,
            None,
            StatusCode::OK,
        )
        .await
    }

    async fn plan(&self, body: Value) -> Value {
        self.send(
            "POST",
            "/projects/app/releases",
            Some(body),
            None,
            StatusCode::CREATED,
        )
        .await
    }

    async fn cut(&self, release: &str, expected: StatusCode) -> Value {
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
    async fn cut_refused(&self, release: &str, expected: StatusCode) -> String {
        code(&self.cut(release, expected).await)
    }

    /// End a run as its worker would.
    async fn end(&self, run_id: &str, succeeded: bool) {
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
    async fn store_run(&self, projection: &RunProjection) {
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

fn code(body: &Value) -> String {
    body["errors"][0]["code"].as_str().unwrap().to_string()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn projection(title: &str) -> RunProjection {
    let mut spec = types_test_support::test_run_spec();
    spec.run_id = RunId::new();
    spec.workflow_slug = Some("implement".to_string());
    RunProjection::new(title.to_string(), spec, Utc::now())
}

fn list_of<'a>(releases: &'a Value, field: &str) -> Vec<&'a str> {
    releases["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|release| release[field].as_str().unwrap())
        .collect()
}

// -- Tracks -----------------------------------------------------------------

#[tokio::test]
async fn a_project_has_one_track_that_can_be_changed_by_revision() {
    let fixture = fixture().await;
    let tracks = fixture.get("/release-tracks").await;
    assert_eq!(tracks["data"].as_array().unwrap().len(), 1);
    let track = &tracks["data"][0];
    assert_eq!(track["id"], "production");
    assert_eq!(track["is_default"], true);
    assert_eq!(track["suffix"], Value::Null);
    assert_eq!(fixture.get("/release-tracks/production").await, *track);

    let path = "/projects/app/release-tracks/production";
    let revision = text(&track["revision"]);
    let body = json!({
        "name": "Stable", "tag_prefix": "app-v", "version_scheme": "semver",
        // The default branch by name is the default branch.
        "branch": "main", "workflow": "release",
    });
    fixture
        .send(
            "PUT",
            path,
            Some(body.clone()),
            None,
            StatusCode::PRECONDITION_REQUIRED,
        )
        .await;
    let response = fixture
        .respond("PUT", path, Some(body.clone()), Some(revision))
        .await;
    let etag = response.headers()[header::ETAG].clone();
    let changed = fabro_test::expect_axum_json(response, StatusCode::OK, "PUT track").await;
    assert_eq!(changed["name"], "Stable");
    assert_eq!(changed["branch"], Value::Null);
    assert_eq!(etag, format!("\"{}\"", text(&changed["revision"])));
    fixture
        .send(
            "PUT",
            path,
            Some(body.clone()),
            Some(revision),
            StatusCode::CONFLICT,
        )
        .await;

    let mut other_branch = body;
    other_branch["branch"] = json!("integration");
    let refused = fixture
        .send(
            "PUT",
            path,
            Some(other_branch),
            Some(text(&changed["revision"])),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    assert_eq!(code(&refused), "integration_branch_unavailable");

    let missing = fixture
        .send(
            "GET",
            "/projects/app/release-tracks/beta",
            None,
            None,
            StatusCode::NOT_FOUND,
        )
        .await;
    assert_eq!(code(&missing), "release_track_not_found");
}

// -- What a release contains ------------------------------------------------

#[tokio::test]
async fn unreleased_changes_name_their_pull_requests_and_runs() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let first = github.commit("First");
    github.tag("v1.3.0", &first);
    let merged = github.side_commit("Work on it", &first);
    let merge = github.commit_with(
        "Merge pull request #142 from acme/sso\n\nAdd single sign-on",
        &[&merged],
    );
    let squash = github.commit("Speed up search (#143)");
    let rebased = github.commit("Rebased by hand");
    let direct = github.commit("Fix typo");
    github.with(|repository| {
        repository.pulls.insert(
            rebased.clone(),
            json!([
                { "number": 150, "merged_at": null },
                { "number": 144, "merged_at": "2026-12-20T10:00:00Z" },
            ]),
        );
    });
    let mut run = projection("Add SSO");
    run.pull_request = Some(PullRequestLink {
        owner:  "Acme".to_string(),
        repo:   "App".to_string(),
        number: 142,
    });
    fixture.store_run(&run).await;

    let unreleased = fixture.get("/unreleased").await;

    assert_eq!(unreleased["track"]["id"], "production");
    assert_eq!(unreleased["branch"], "main");
    assert_eq!(unreleased["base_tag"], "v1.3.0");
    assert_eq!(unreleased["base_commit"], first.as_str());
    assert_eq!(unreleased["head_commit"], direct.as_str());
    assert_eq!(unreleased["suggested_version"], "1.4.0");
    assert_eq!(unreleased["changes"]["truncated"], false);
    let changes = unreleased["changes"]["data"].as_array().unwrap();
    let summary = changes
        .iter()
        .map(|change| {
            (
                text(&change["commit"]),
                text(&change["title"]),
                change["pull_request"]["number"].as_u64(),
                change["run"]["title"].as_str(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(summary, [
        (direct.as_str(), "Fix typo", None, None),
        (rebased.as_str(), "Rebased by hand", Some(144), None),
        (squash.as_str(), "Speed up search (#143)", Some(143), None),
        (
            merge.as_str(),
            "Add single sign-on",
            Some(142),
            Some("Add SSO")
        ),
    ]);
    assert_eq!(
        changes[3]["pull_request"]["url"],
        "https://github.com/acme/app/pull/142"
    );
    assert_eq!(changes[3]["run"]["id"], run.spec.run_id.to_string());
    assert_eq!(changes[3]["run"]["workflow"], "implement");
    assert_eq!(changes[3]["author"], json!({"name": "Ada", "login": "ada"}));
    // Only the commits whose message names no pull request were asked about.
    let asked = github
        .take_requests()
        .into_iter()
        .filter(|path| path.ends_with("/pulls"))
        .count();
    assert_eq!(asked, 2);
}

#[tokio::test]
async fn unreleased_changes_are_read_once_until_a_push() {
    let fixture = fixture().await;
    let github = &fixture.github;
    github.commit("First (#1)");
    let before = fixture.get("/unreleased").await;
    assert_eq!(before["base_tag"], Value::Null);
    assert_eq!(before["suggested_version"], "0.1.0");
    assert_eq!(before["changes"]["data"].as_array().unwrap().len(), 1);
    assert!(!github.take_requests().is_empty());

    let second = github.commit("Second (#2)");
    assert_eq!(fixture.get("/unreleased").await, before);
    assert!(
        github.take_requests().is_empty(),
        "the answer was in the cache"
    );

    crate::server::github_triggers::handle_push(&fixture.state, "Acme/App", "main").await;
    let after = fixture.get("/unreleased").await;
    assert_eq!(after["head_commit"], second.as_str());
    assert_eq!(after["changes"]["data"].as_array().unwrap().len(), 2);

    let third = github.commit("Third (#3)");
    let refreshed = fixture.get("/unreleased?refresh=true").await;
    assert_eq!(refreshed["head_commit"], third.as_str());
}

#[tokio::test]
async fn an_empty_repository_and_an_up_to_date_one_have_nothing_unreleased() {
    let fixture = fixture().await;
    let empty = fixture.get("/unreleased").await;
    assert_eq!(empty["head_commit"], Value::Null);
    assert_eq!(empty["changes"]["data"], json!([]));

    let first = fixture.github.commit("First (#1)");
    fixture.github.tag("v1.0.0", &first);
    let released = fixture.get("/unreleased?refresh=true").await;
    assert_eq!(released["head_commit"], first.as_str());
    assert_eq!(released["changes"]["data"], json!([]));
}

#[tokio::test]
async fn changes_without_pull_request_access_are_still_listed() {
    let fixture = fixture().await;
    fixture.github.commit("First");
    fixture
        .github
        .with(|repository| repository.refused.push("/pulls"));
    let unreleased = fixture.get("/unreleased").await;
    let changes = unreleased["changes"]["data"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["pull_request"], Value::Null);
}

#[tokio::test]
async fn a_github_that_cannot_be_read_is_said_so() {
    let fixture = fixture().await;
    fixture
        .github
        .with(|repository| repository.refused.push("/tags"));
    let refused = fixture
        .send(
            "GET",
            "/projects/app/releases",
            None,
            None,
            StatusCode::BAD_GATEWAY,
        )
        .await;
    assert_eq!(code(&refused), "github_error");

    let unconfigured = fixture_with(FILES, false).await;
    let refused = unconfigured
        .send(
            "GET",
            "/projects/app/unreleased",
            None,
            None,
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await;
    assert_eq!(code(&refused), "host_not_configured");
}

#[tokio::test]
async fn releases_made_outside_fabro_are_listed_with_their_changes_worked_out_once() {
    let fixture = fixture().await;
    let github = &fixture.github;
    // More than a page of tags, the newest version not on the first page.
    let first = github.commit("First (#1)");
    for patch in 0..120 {
        github.tag(&format!("v1.2.{patch}"), &first);
    }
    let second = github.commit("Second (#2)");
    github.tag("v1.10.0", &second);
    github.release("v1.10.0");
    github.tag("v1.9.0", &first);
    github.tag("v2.0.0-nightly.3", &second);
    github.tag("release-41", &first);

    let releases = fixture.get("/releases?page[limit]=3").await;
    assert_eq!(list_of(&releases, "tag"), ["v1.10.0", "v1.9.0", "v1.2.119"]);
    assert_eq!(releases["meta"], json!({"has_more": true, "total": 122}));
    assert_eq!(
        releases["untracked_tags"],
        json!({
            "data": [
                {"name": "v2.0.0-nightly.3", "commit": second},
                {"name": "release-41", "commit": first},
            ],
            "total": 2,
        })
    );
    let newest = &releases["data"][0];
    assert_eq!(newest["recorded"], false);
    assert_eq!(newest["id"], "v1.10.0");
    assert_eq!(newest["status"], "published");
    assert_eq!(newest["base_tag"], "v1.9.0");
    assert_eq!(newest["publication"]["commit"], second.as_str());
    assert_eq!(
        newest["publication"]["url"],
        "https://github.com/acme/app/releases/tag/v1.10.0"
    );
    assert_eq!(newest["publication"]["notes"], Value::Null);
    assert_eq!(newest["change_count"], Value::Null);
    assert_eq!(releases["data"][1]["publication"]["url"], Value::Null);

    github.take_requests();
    let detail = fixture.get("/releases/v1.10.0").await;
    assert_eq!(detail["publication"]["notes"], "Notes of v1.10.0");
    assert_eq!(detail["changes"]["data"].as_array().unwrap().len(), 1);
    assert_eq!(detail["changes"]["data"][0]["title"], "Second (#2)");
    assert_eq!(detail["change_count"], 1);
    assert_eq!(github.take_requests().len(), 1);
    // From the database, and not from the memory of this server.
    let project = fixture_project(&fixture).await;
    let stored = fixture
        .state
        .release_store()
        .changes(&project, "v1.10.0")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.head_sha, second);
    assert_eq!(stored.base_sha.as_deref(), Some(first.as_str()));
    let listed = fixture.get("/releases?page[limit]=1").await;
    assert_eq!(listed["data"][0]["change_count"], 1);
    assert_eq!(listed["data"][0]["changes"], Value::Null);

    // It has no record, so there is nothing to change or cut.
    assert_eq!(
        fixture.cut_refused("v1.10.0", StatusCode::NOT_FOUND).await,
        "release_not_found"
    );
    let missing = fixture
        .send(
            "GET",
            "/projects/app/releases/release-41",
            None,
            None,
            StatusCode::NOT_FOUND,
        )
        .await;
    assert_eq!(code(&missing), "release_not_found");
}

async fn fixture_project(fixture: &Fixture) -> fabro_project::ProjectId {
    fixture
        .state
        .project_store()
        .get_by_repository("acme/app")
        .await
        .unwrap()
        .unwrap()
        .id
}

// -- Planning ---------------------------------------------------------------

#[tokio::test]
async fn a_release_is_planned_edited_cancelled_and_deleted() {
    let fixture = fixture().await;
    let first = fixture.github.commit("First (#1)");
    fixture.github.tag("v1.4.0", &first);

    let planned = fixture
        .plan(json!({"name": "Faster checkout", "target_date": "2027-01-15"}))
        .await;
    assert_eq!(planned["version"], "1.5.0", "the next one is suggested");
    assert_eq!(planned["tag"], "v1.5.0");
    assert_eq!(planned["status"], "planned");
    assert_eq!(planned["recorded"], true);
    assert_eq!(planned["run"], Value::Null);
    assert_eq!(planned["changes"], Value::Null);
    assert_eq!(planned["created_by"]["kind"], "user");
    // A planned version is taken, so the next suggestion follows it.
    assert_eq!(
        fixture.get("/unreleased").await["suggested_version"],
        "1.6.0"
    );
    let undated = fixture.plan(json!({"version": "1.4.1"})).await;

    for (body, status, expected) in [
        (
            json!({"version": "1.5.0"}),
            StatusCode::CONFLICT,
            "release_exists",
        ),
        (
            json!({"version": "1.4.0"}),
            StatusCode::CONFLICT,
            "tag_exists",
        ),
        (
            json!({"version": "1.5.0-beta.1"}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_version",
        ),
        (
            json!({"track": "beta"}),
            StatusCode::NOT_FOUND,
            "release_track_not_found",
        ),
    ] {
        let refused = fixture
            .send(
                "POST",
                "/projects/app/releases",
                Some(body.clone()),
                None,
                status,
            )
            .await;
        assert_eq!(code(&refused), expected, "{body}");
    }

    let releases = fixture.get("/releases?track=production").await;
    assert_eq!(list_of(&releases, "version"), ["1.5.0", "1.4.1", "1.4.0"]);

    let path = format!("/projects/app/releases/{}", text(&planned["id"]));
    let body = json!({"version": "1.6.0", "name": null, "target_date": null, "cancelled": true});
    let revision = text(&planned["revision"]);
    let cancelled = fixture
        .send(
            "PUT",
            &path,
            Some(body.clone()),
            Some(revision),
            StatusCode::OK,
        )
        .await;
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["tag"], "v1.6.0");
    fixture
        .send(
            "PUT",
            &path,
            Some(body),
            Some(revision),
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(
        fixture
            .cut_refused(text(&planned["id"]), StatusCode::CONFLICT)
            .await,
        "release_cancelled"
    );
    let releases = fixture.get("/releases").await;
    assert_eq!(list_of(&releases, "version"), ["1.4.1", "1.6.0", "1.4.0"]);

    // By its tag, too.
    fixture
        .send(
            "DELETE",
            "/projects/app/releases/v1.4.1",
            None,
            Some(text(&undated["revision"])),
            StatusCode::NO_CONTENT,
        )
        .await;
    assert_eq!(list_of(&fixture.get("/releases").await, "version"), [
        "1.6.0", "1.4.0"
    ]);
}

// -- Cutting ----------------------------------------------------------------

#[tokio::test]
async fn a_cut_pins_the_head_and_starts_the_release_workflow() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let first = github.commit("First (#1)");
    github.tag("v1.3.0", &first);
    github.tag("v1.2.9", &first);
    let head = github.commit("Second (#2)");
    let planned = fixture.plan(json!({})).await;
    let id = text(&planned["id"]);
    // The head moved after the cache was filled; the cut reads it again.
    let moved = github.commit("Third (#3)");
    assert_ne!(head, moved);

    let response = fixture
        .respond(
            "POST",
            &format!("/projects/app/releases/{id}/cut"),
            Some(json!({"trigger": "web"})),
            None,
        )
        .await;
    let etag = response.headers().get(header::ETAG).cloned();
    let release = fabro_test::expect_axum_json(response, StatusCode::CREATED, "cut").await;

    assert_eq!(etag.unwrap(), format!("\"{}\"", text(&release["revision"])));
    assert_eq!(release["status"], "in_progress");
    assert_eq!(release["head_sha"], moved.as_str());
    assert_eq!(release["base_tag"], "v1.3.0");
    assert_eq!(release["run"]["title"], "Release v1.4.0");
    assert_eq!(release["changes"]["data"].as_array().unwrap().len(), 2);
    let run_id = text(&release["run"]["id"]);
    let captured = fixture.materializer.captured_inputs();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].workflow, "release");
    assert_eq!(captured[0].target.branch, "main");
    assert_eq!(captured[0].target.sha.as_deref(), Some(moved.as_str()));
    let settings = fixture
        .send(
            "GET",
            &format!("/runs/{run_id}/settings"),
            None,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        settings["run"]["inputs"],
        json!({
            "version": "1.4.0",
            "tag": "v1.4.0",
            "base_tag": "v1.3.0",
            "head_sha": moved,
            "track": "production",
            "prerelease": "false",
            "planned_items": "",
        })
    );
    let run = fixture
        .send(
            "GET",
            &format!("/runs/{run_id}"),
            None,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(run["labels"]["fabro.trigger"], "web");
    assert_eq!(run["labels"]["fabro.project"], "app");

    // While its run is active it cannot be cut, changed or deleted.
    assert_eq!(
        fixture.cut_refused(id, StatusCode::CONFLICT).await,
        "release_run_active"
    );
    let path = format!("/projects/app/releases/{id}");
    let revision = text(&release["revision"]);
    for body in [
        json!({"version": "1.4.1", "cancelled": false}),
        json!({"version": "1.4.0", "cancelled": true}),
    ] {
        let refused = fixture
            .send(
                "PUT",
                &path,
                Some(body),
                Some(revision),
                StatusCode::CONFLICT,
            )
            .await;
        assert_eq!(code(&refused), "release_run_active");
    }
    let refused = fixture
        .send("DELETE", &path, None, Some(revision), StatusCode::CONFLICT)
        .await;
    assert_eq!(code(&refused), "release_run_active");
    // Its name can.
    let renamed = fixture
        .send(
            "PUT",
            &path,
            Some(json!({"version": "1.4.0", "name": "Renamed", "cancelled": false})),
            Some(revision),
            StatusCode::OK,
        )
        .await;
    assert_eq!(renamed["name"], "Renamed");
    assert_eq!(renamed["run"]["id"], run_id);
}

#[tokio::test]
async fn a_failed_release_is_cut_again_at_the_new_head_and_then_published() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let first = github.commit("First (#1)");
    let planned = fixture.plan(json!({})).await;
    let id = text(&planned["id"]);
    let cut = fixture.cut(id, StatusCode::CREATED).await;
    assert_eq!(cut["base_tag"], Value::Null, "the first release");
    let first_run = text(&cut["run"]["id"]).to_string();
    fixture.end(&first_run, false).await;

    let failed = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["run"]["id"], first_run.as_str());
    assert_eq!(failed["run"]["failure"], "2 tests failed");
    assert_eq!(failed["head_sha"], first.as_str());

    let second = github.commit("Second (#2)");
    let again = fixture.cut(id, StatusCode::CREATED).await;
    assert_eq!(again["status"], "in_progress");
    assert_eq!(again["head_sha"], second.as_str());
    let second_run = text(&again["run"]["id"]).to_string();
    assert_ne!(second_run, first_run);

    // The run makes the tag and ends. The tags read a moment ago do not have
    // it; that the run ended since is what makes them be read again.
    github.tag("v0.1.0", &second);
    github.release("v0.1.0");
    fixture.end(&second_run, true).await;
    let published = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(published["status"], "published");
    assert_eq!(published["publication"]["commit"], second.as_str());
    assert_eq!(
        published["publication"]["published_at"],
        "2026-12-20T10:00:00Z"
    );
    assert_eq!(published["changes"]["data"].as_array().unwrap().len(), 2);
    assert_eq!(
        fixture.cut_refused(id, StatusCode::CONFLICT).await,
        "tag_exists"
    );
    let refused = fixture
        .send(
            "PUT",
            &format!("/projects/app/releases/{id}"),
            Some(json!({"version": "0.1.0", "cancelled": true})),
            Some(text(&published["revision"])),
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(code(&refused), "release_published");

    // Deleting the record leaves the release in the history.
    fixture
        .send(
            "DELETE",
            &format!("/projects/app/releases/{id}"),
            None,
            Some(text(&published["revision"])),
            StatusCode::NO_CONTENT,
        )
        .await;
    let outside = fixture.get("/releases/v0.1.0").await;
    assert_eq!(outside["recorded"], false);
    assert_eq!(outside["status"], "published");
}

#[tokio::test]
async fn a_run_that_ends_well_without_a_tag_did_not_publish() {
    let fixture = fixture().await;
    fixture.github.commit("First (#1)");
    let planned = fixture.plan(json!({})).await;
    let id = text(&planned["id"]);
    let cut = fixture.cut(id, StatusCode::CREATED).await;
    fixture.end(text(&cut["run"]["id"]), true).await;
    let release = fixture.get(&format!("/releases/{id}")).await;
    assert_eq!(release["status"], "failed");
    assert_eq!(
        release["run"]["failure"],
        "the run ended and tag v0.1.0 does not exist"
    );
}

#[tokio::test]
async fn a_release_follows_its_run_to_the_question_and_to_a_retry() {
    let fixture = fixture().await;
    let first = fixture.github.commit("First (#1)");
    let planned = fixture.plan(json!({})).await;
    let id = text(&planned["id"]);
    let project = fixture_project(&fixture).await;

    let mut retry = projection("Release v0.1.0");
    retry.status = RunStatus::Blocked {
        blocked_reason: BlockedReason::HumanInputRequired,
    };
    retry
        .pending_interviews
        .insert("q-1".to_string(), PendingInterviewRecord {
            question:   InterviewQuestionRecord {
                id: "q-1".to_string(),
                text: "Publish this release?".to_string(),
                ..InterviewQuestionRecord::default()
            },
            started_at: Utc::now(),
        });
    retry.stage_entry("verify", 1, first_event_seq(1)).state = StageState::Succeeded;
    retry.stage_entry("gate", 1, first_event_seq(2)).state = StageState::AwaitingInput;
    let mut run = projection("Release v0.1.0");
    run.status = RunStatus::Failed {
        reason: FailureReason::WorkflowError,
    };
    run.superseded_by = Some(retry.spec.run_id);
    fixture.store_run(&run).await;
    fixture.store_run(&retry).await;
    fixture
        .state
        .release_store()
        .record_cut(
            &project,
            &id.parse().unwrap(),
            &text(&planned["revision"]).parse().unwrap(),
            fabro_release::ReleaseCut {
                run_id:   run.spec.run_id,
                tag_name: "v0.1.0".to_string(),
                base_tag: None,
                head_sha: first,
            },
            Utc::now(),
        )
        .await
        .unwrap();

    let releases = fixture.get("/releases").await;
    let release = &releases["data"][0];
    assert_eq!(release["status"], "waiting_for_approval");
    assert_eq!(release["run"]["id"], retry.spec.run_id.to_string());
    assert_eq!(release["run"]["question"]["id"], "q-1");
    assert_eq!(
        release["run"]["stage"],
        json!({"id": "gate@1", "label": "gate"})
    );
    assert_eq!(
        fixture.cut_refused(id, StatusCode::CONFLICT).await,
        "release_run_active"
    );
}

#[tokio::test]
async fn two_cuts_at_once_start_one_run() {
    let fixture = fixture().await;
    fixture.github.commit("First (#1)");
    let planned = fixture.plan(json!({})).await;
    let path = format!("/projects/app/releases/{}/cut", text(&planned["id"]));
    let (a, b) = tokio::join!(
        fixture.respond("POST", &path, None, None),
        fixture.respond("POST", &path, None, None),
    );
    let mut statuses = [a.status(), b.status()];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::CREATED, StatusCode::CONFLICT]);
    assert_eq!(fixture.materializer.captured_inputs().len(), 1);
}

#[tokio::test]
async fn a_cut_is_refused_with_what_is_wrong() {
    let fixture = fixture().await;
    let github = &fixture.github;
    let planned = fixture.plan(json!({})).await;
    let id = text(&planned["id"]);

    // Nothing to release.
    assert_eq!(
        fixture
            .cut_refused(id, StatusCode::UNPROCESSABLE_ENTITY)
            .await,
        "branch_not_found"
    );
    let first = github.commit("First (#1)");
    let refused = fixture
        .send(
            "POST",
            &format!("/projects/app/releases/{id}/cut"),
            Some(json!({"base_tag": "release-41"})),
            None,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    assert_eq!(code(&refused), "base_tag_not_found");

    // The track changed under the planned release.
    let track = fixture.get("/release-tracks/production").await;
    let mut body = json!({
        "name": "Production", "tag_prefix": "v", "version_scheme": "semver", "workflow": "ship",
    });
    let track = fixture
        .send(
            "PUT",
            "/projects/app/release-tracks/production",
            Some(body.clone()),
            Some(text(&track["revision"])),
            StatusCode::OK,
        )
        .await;
    let refused = fixture.cut(id, StatusCode::NOT_FOUND).await;
    assert_eq!(code(&refused), "workflow_not_found");
    assert!(
        text(&refused["errors"][0]["detail"]).contains("fabro repo init --pack sdlc"),
        "{refused}"
    );
    // A calendar version can have a leading zero, and a semantic one cannot.
    fixture.plan(json!({"version": "3.0.0"})).await;
    let mut revision = text(&track["revision"]).to_string();
    let mut calendar = None;
    for scheme in ["calver", "semver"] {
        body["workflow"] = json!("release");
        body["version_scheme"] = json!(scheme);
        let track = fixture
            .send(
                "PUT",
                "/projects/app/release-tracks/production",
                Some(body.clone()),
                Some(&revision),
                StatusCode::OK,
            )
            .await;
        revision = text(&track["revision"]).to_string();
        if scheme == "calver" {
            calendar = Some(fixture.plan(json!({"version": "2026.04.1"})).await);
        }
    }
    assert_eq!(
        fixture
            .cut_refused(
                text(&calendar.unwrap()["id"]),
                StatusCode::UNPROCESSABLE_ENTITY
            )
            .await,
        "invalid_version"
    );

    // Someone made the tag after the release was planned.
    github.tag("v3.0.0", &first);
    assert_eq!(
        fixture.cut_refused("v3.0.0", StatusCode::CONFLICT).await,
        "tag_exists"
    );
    assert!(fixture.materializer.captured_inputs().is_empty());
}

#[tokio::test]
async fn a_repository_without_the_workflow_says_how_to_add_it() {
    let fixture = fixture_with(&[("README.md", "hello\n")], true).await;
    fixture.github.commit("First (#1)");
    let planned = fixture.plan(json!({})).await;
    let refused = fixture
        .cut(text(&planned["id"]), StatusCode::NOT_FOUND)
        .await;
    assert_eq!(code(&refused), "workflow_not_found");
    assert!(
        text(&refused["errors"][0]["detail"]).contains("fabro repo init --pack sdlc"),
        "{refused}"
    );
}

// -- Demo -------------------------------------------------------------------

#[tokio::test]
async fn the_demo_has_a_release_in_every_status() {
    let app = build_test_router(crate::test_support::test_app_state());
    let get = async |path: &str| {
        let request = Request::get(format!("/api/v1{path}"))
            .header("X-Fabro-Demo", "1")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        fabro_test::expect_axum_json(response, StatusCode::OK, path).await
    };
    let releases = get("/projects/api-server/releases").await;
    let _: PaginatedReleaseList = serde_json::from_value(releases.clone()).unwrap();
    assert_eq!(list_of(&releases, "status"), [
        "waiting_for_approval",
        "in_progress",
        "planned",
        "failed",
        "published",
        "cancelled",
        "published",
    ]);
    for release in releases["data"].as_array().unwrap() {
        let detail = get(&format!(
            "/projects/api-server/releases/{}",
            text(&release["id"])
        ))
        .await;
        let run = detail["run"].clone();
        let _: Release = serde_json::from_value(detail).unwrap();
        if run.is_object() {
            // The release page links to its run.
            let run_page = get(&format!("/runs/{}", text(&run["id"]))).await;
            assert_eq!(run_page["title"], run["title"]);
        }
    }

    // The gate shown on the release page is the run's own question, with the
    // draft that the workflow shows, and the run is on the attention list.
    let waiting = &releases["data"][0]["run"];
    let questions = get(&format!("/runs/{}/questions", text(&waiting["id"]))).await;
    assert_eq!(list_of(&questions, "id"), [text(
        &waiting["question"]["id"]
    )]);
    let shown = text(&questions["data"][0]["context_display"]);
    assert!(shown.contains("<!-- changelog:start -->"), "{shown}");
    let attention = get("/projects/api-server/attention").await;
    assert!(list_of(&attention, "run_id").contains(&text(&waiting["id"])));

    // Nothing is stored, but cutting a new release leads to a page that
    // follows its run.
    let cut = get("/projects/api-server/releases/01kjzv00000000000000000170").await;
    assert_eq!(cut["status"], "in_progress");
    get(&format!("/runs/{}", text(&cut["run"]["id"]))).await;
    for project in ["api-server", "web-dashboard"] {
        let unreleased = get(&format!("/projects/{project}/unreleased")).await;
        assert!(
            !unreleased["changes"]["data"].as_array().unwrap().is_empty(),
            "{project}"
        );
        get(&format!("/projects/{project}/release-tracks/production")).await;
    }
    assert_eq!(
        get("/projects/web-dashboard/releases").await["data"],
        json!([])
    );
}
