#![expect(
    clippy::disallowed_methods,
    reason = "the fake reads branches with sync std::process git; test infrastructure, not Tokio-hot path"
)]

//! An in-memory stand-in for the part of the GitHub API the release
//! workflow's publishing stages call: tags, tag objects, releases and pull
//! requests of `acme/app`. It keeps state between requests, so a second run
//! meets what the first one left.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};

use httpmock::{HttpMockRequest, HttpMockResponse, MockServer};
use serde_json::{Value, json};

const TOKEN: &str = "token-for-the-fake-github";
const REPO: &str = "/repos/acme/app";

#[derive(Default)]
pub(crate) struct State {
    /// Tag name to the object its ref names.
    pub(crate) refs:            BTreeMap<String, Value>,
    /// Annotated tag objects by SHA, as they were posted.
    pub(crate) objects:         BTreeMap<String, Value>,
    pub(crate) releases:        Vec<Value>,
    /// Pull requests by position: the first is number 1.
    pub(crate) pulls:           Vec<Value>,
    /// The repository the pull requests' branches are in.
    pub(crate) upstream:        PathBuf,
    /// `METHOD /path` of every request, in order, below the repository.
    pub(crate) requests:        Vec<String>,
    /// How many of the next requests answer 502.
    pub(crate) failures:        usize,
    /// Refuse to create releases, as GitHub does for a token without access.
    pub(crate) refuse_releases: bool,
}

impl State {
    /// The commit a branch of the repository is at.
    fn branch(&self, name: &str) -> String {
        let output = Command::new("git")
            .args(["rev-parse", "--verify", &format!("refs/heads/{name}")])
            .current_dir(&self.upstream)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "{name} was not pushed");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn answer(&mut self, method: &str, path: &str, query: &str, body: &Value) -> (u16, Value) {
        self.requests.push(format!("{method} {path}"));
        if self.failures > 0 {
            self.failures -= 1;
            return (502, json!({ "message": "Bad gateway" }));
        }
        let missing = (404, json!({ "message": "Not Found" }));
        if let ("GET", Some(tag)) = (method, path.strip_prefix("/git/ref/tags/")) {
            return self.refs.get(tag).map_or(missing, |object| {
                (
                    200,
                    json!({ "ref": format!("refs/tags/{tag}"), "object": object }),
                )
            });
        }
        if let ("GET", Some(sha)) = (method, path.strip_prefix("/git/tags/")) {
            return self
                .objects
                .get(sha)
                .map_or(missing, |object| (200, object.clone()));
        }
        if let ("GET", Some(tag)) = (method, path.strip_prefix("/releases/tags/")) {
            return self
                .releases
                .iter()
                .find(|release| release["tag_name"] == tag)
                .map_or(missing, |release| (200, release.clone()));
        }
        if let ("PATCH", Some(id)) = (method, path.strip_prefix("/releases/")) {
            let release = self
                .releases
                .iter_mut()
                .find(|release| release["id"].as_u64() == id.parse().ok())
                .expect("the release exists");
            merge(release, body);
            return (200, release.clone());
        }
        if let ("PATCH", Some(number)) = (method, path.strip_prefix("/pulls/")) {
            let number: usize = number.parse().expect("a number");
            let pull = &mut self.pulls[number - 1];
            for (name, value) in body.as_object().expect("an object body") {
                if name == "base" {
                    pull["base"]["ref"] = value.clone();
                } else {
                    pull[name] = value.clone();
                }
            }
            return (200, pull.clone());
        }
        match (method, path) {
            ("GET", "") => (200, json!({ "default_branch": "main" })),
            ("GET", "/pulls") => {
                let query = query.replace("%3A", ":").replace("%2F", "/");
                let value = |name: &str| {
                    query
                        .split('&')
                        .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
                        .expect("the query names it")
                };
                let head = value("head")
                    .strip_prefix("acme:")
                    .expect("the owner is named");
                let mut found = Vec::new();
                for pull in self.pulls.iter().rev() {
                    if pull["head"]["ref"] == head
                        && (value("state") == "all" || pull["state"] == value("state"))
                    {
                        let mut pull = pull.clone();
                        if pull["state"] == "open" {
                            pull["head"]["sha"] = json!(self.branch(head));
                        }
                        found.push(pull);
                    }
                }
                (200, Value::Array(found))
            }
            ("POST", "/pulls") => {
                let number = self.pulls.len() + 1;
                let head = body["head"].as_str().expect("a head");
                let pull = json!({
                    "number": number,
                    "html_url": format!("https://github.com/acme/app/pull/{number}"),
                    "state": "open",
                    "merged_at": null,
                    "merge_commit_sha": null,
                    "title": body["title"],
                    "body": body["body"],
                    "head": {
                        "ref": head,
                        "sha": self.branch(head),
                        "repo": { "full_name": "acme/app" },
                    },
                    "base": { "ref": body["base"] },
                });
                self.pulls.push(pull.clone());
                (201, pull)
            }
            ("POST", "/git/tags") => {
                let sha = format!("{:040x}", self.objects.len() + 0xabc);
                let object = json!({
                    "sha": sha,
                    "tag": body["tag"],
                    "message": body["message"],
                    "object": { "type": body["type"], "sha": body["object"] },
                });
                self.objects.insert(sha, object.clone());
                (201, object)
            }
            ("POST", "/git/refs") => {
                let tag = body["ref"]
                    .as_str()
                    .and_then(|name| name.strip_prefix("refs/tags/"))
                    .expect("a tag ref")
                    .to_string();
                if self.refs.contains_key(&tag) {
                    return (422, json!({ "message": "Reference already exists" }));
                }
                let object = json!({ "type": "tag", "sha": body["sha"] });
                self.refs.insert(tag, object.clone());
                (201, json!({ "ref": body["ref"], "object": object }))
            }
            ("POST", "/releases") if self.refuse_releases => (
                403,
                json!({ "message": "Resource not accessible by integration" }),
            ),
            ("POST", "/releases") => {
                let tag = body["tag_name"].as_str().expect("a tag name");
                let mut release = json!({
                    "id": self.releases.len() + 1,
                    "html_url": format!("https://github.com/acme/app/releases/tag/{tag}"),
                });
                merge(&mut release, body);
                self.releases.push(release.clone());
                (201, release)
            }
            _ => panic!("the fake GitHub does not know {method} {path}"),
        }
    }
}

fn merge(into: &mut Value, from: &Value) {
    let from = from.as_object().expect("an object body").clone();
    into.as_object_mut().expect("an object").extend(from);
}

pub(crate) struct FakeGitHub {
    server: MockServer,
    state:  Arc<Mutex<State>>,
}

impl FakeGitHub {
    pub(crate) fn start() -> Self {
        let server = MockServer::start();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = Arc::clone(&state);
        server.mock(|when, then| {
            when.header("authorization", format!("Bearer {TOKEN}"));
            then.respond_with(move |request: &HttpMockRequest| {
                let uri = request.uri();
                let path = uri
                    .path()
                    .strip_prefix(REPO)
                    .expect("a request for acme/app");
                let body = serde_json::from_slice(request.body_ref()).unwrap_or(Value::Null);
                let (status, body) = shared
                    .lock()
                    .expect("the fake's state is not poisoned")
                    .answer(
                        request.method_str(),
                        path,
                        uri.query().unwrap_or_default(),
                        &body,
                    );
                HttpMockResponse::builder()
                    .status(status)
                    .body(body.to_string())
                    .build()
            });
        });
        Self { server, state }
    }

    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("the fake's state is not poisoned")
    }

    /// The commit a tag names, through its annotated tag object.
    pub(crate) fn tagged(&self, tag: &str) -> Option<String> {
        let state = self.state();
        let object = state.refs.get(tag)?;
        let sha = object["sha"].as_str()?;
        state.objects[sha]["object"]["sha"]
            .as_str()
            .map(str::to_string)
    }

    /// The environment that points the publishing stages here.
    pub(crate) fn env(&self) -> [(&'static str, String); 2] {
        [
            ("GITHUB_API_URL", self.server.base_url()),
            ("GITHUB_TOKEN", TOKEN.to_string()),
        ]
    }
}
