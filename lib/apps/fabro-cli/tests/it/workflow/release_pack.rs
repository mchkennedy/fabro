#![expect(
    clippy::disallowed_methods,
    reason = "integration tests run git and python3 with sync std::process; test infrastructure, not Tokio-hot path"
)]

//! Runs the command stages of the release workflow `repo init --pack sdlc`
//! generates, one by one, against a throwaway repository and a fake GitHub.
//! `scenario::release` runs the whole workflow in the engine.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use fabro_test::{TestContext, test_context};
use serde_json::{Value, json};

use crate::support::FakeGitHub;

const ORIGIN: &str = "https://github.com/acme/app";

struct Project {
    context: TestContext,
    graph:   String,
}

struct Ran {
    ok:     bool,
    output: String,
}

impl Ran {
    /// The context updates a routing stage prints as its last line.
    fn updates(&self) -> Value {
        assert!(self.ok, "{}", self.output);
        let last = self.output.lines().last().expect("some output");
        serde_json::from_str::<Value>(last).expect("the last line is JSON")["context_updates"]
            .clone()
    }

    #[track_caller]
    fn assert_refused(&self, reason: &str) {
        assert!(!self.ok, "the stage passed: {}", self.output);
        assert!(self.output.contains(reason), "{}", self.output);
        assert!(!self.output.contains("Traceback"), "{}", self.output);
    }

    #[track_caller]
    fn assert_ok(&self, says: &str) {
        assert!(self.ok, "{}", self.output);
        assert!(self.output.contains(says), "{}", self.output);
    }
}

impl Project {
    /// The generated workflow, and a repository `upstream` that stands in for
    /// the one on GitHub.
    fn new() -> Self {
        let context = test_context!();
        context
            .command()
            .args(["init", "project", "--pack", "sdlc", "--stack", "generic"])
            .assert()
            .success();
        let graph = std::fs::read_to_string(
            context
                .temp_dir
                .join("project/.fabro/workflows/release/workflow.fabro"),
        )
        .expect("the generated release workflow should exist");
        std::fs::create_dir(context.temp_dir.join("upstream")).expect("upstream creates");
        let project = Self { context, graph };
        project.git("upstream", &["init", "--quiet", "--initial-branch=main"]);
        project
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.context.temp_dir.join(name)
    }

    fn git(&self, dir: &str, args: &[&str]) -> String {
        let output = isolated(Command::new("git").args(args), &self.dir(dir))
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// Commit `files` with `message` in `dir`, and return the commit.
    fn commit(&self, dir: &str, message: &str, files: &[&str]) -> String {
        for file in files {
            let path = self.dir(dir).join(file);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("folders create");
            std::fs::write(&path, format!("{message}\n")).expect("the file writes");
        }
        self.git(dir, &["add", "--all"]);
        self.git(dir, &["commit", "--quiet", "--allow-empty", "-m", message]);
        self.git(dir, &["rev-parse", "HEAD"])
    }

    /// Clone upstream as a run's sandbox has it: no tags, `depth` commits, and
    /// a github.com origin that Git redirects to the local repository.
    fn check_out(&self, depth: usize) {
        let upstream = format!("file://{}", self.dir("upstream").display());
        let depth = format!("--depth={depth}");
        self.git(".", &[
            "clone",
            "--quiet",
            "--no-tags",
            &depth,
            &upstream,
            "work",
        ]);
        self.git("work", &["remote", "set-url", "origin", ORIGIN]);
        self.git("work", &[
            "config",
            &format!("url.{upstream}.insteadOf"),
            ORIGIN,
        ]);
    }

    /// Run the script of command stage `id` in the checkout, as the engine
    /// would: every input reference is a Python string literal.
    fn run(
        &self,
        id: &str,
        inputs: &[(&str, &str)],
        stdin: &str,
        github: Option<&FakeGitHub>,
    ) -> Ran {
        let statement = &self.graph[self
            .graph
            .find(&format!("\n    {id} ["))
            .unwrap_or_else(|| panic!("the release workflow has no `{id}`"))..];
        let script = statement
            .split_once("script=\"\n")
            .and_then(|(_, rest)| rest.split_once("\n\"]"))
            .unwrap_or_else(|| panic!("`{id}` has no script"))
            .0;
        assert!(
            !script.contains(['"', '\\']),
            "`{id}` needs unescaping to be read as DOT reads it"
        );
        let mut script = script.to_string();
        for name in [
            "version",
            "tag",
            "base_tag",
            "head_sha",
            "track",
            "prerelease",
            "planned_items",
            "branch",
            "changelog_path",
            "changelog_mode",
            "bump_command",
        ] {
            let value = inputs.iter().find(|(input, _)| *input == name).map_or(
                if name == "changelog_mode" {
                    "prepend"
                } else {
                    ""
                },
                |(_, value)| *value,
            );
            script = script.replace(
                &format!("{{{{ inputs.{name} }}}}"),
                &Value::from(value).to_string(),
            );
        }
        assert!(!script.contains("{{"), "`{id}` has an unknown template");
        let input = self.dir("stdin");
        std::fs::write(&input, stdin).expect("stdin writes");
        let mut command = Command::new("python3");
        isolated(command.args(["-c", &script]), &self.dir("work"))
            .env_remove("GITHUB_TOKEN")
            .stdin(Stdio::from(
                std::fs::File::open(&input).expect("stdin opens"),
            ));
        if let Some(github) = github {
            command.envs(github.env());
        }
        let output = command.output().expect("python3 runs");
        Ran {
            ok:     output.status.success(),
            output: format!(
                "{}{}",
                String::from_utf8_lossy(&output.stderr),
                String::from_utf8_lossy(&output.stdout)
            ),
        }
    }

    fn candidate(&self, inputs: &[(&str, &str)]) -> Ran {
        self.run("candidate", inputs, "", None)
    }
}

fn isolated<'a>(command: &'a mut Command, dir: &Path) -> &'a mut Command {
    command
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Ada")
        .env("GIT_AUTHOR_EMAIL", "ada@example.com")
        .env("GIT_COMMITTER_NAME", "Ada")
        .env("GIT_COMMITTER_EMAIL", "ada@example.com")
        .env("no_proxy", "*")
}

#[test]
fn the_candidate_is_the_commit_the_run_started_from() {
    let project = Project::new();
    project.commit("upstream", "One", &["a.txt"]);
    project.git("upstream", &["tag", "v1.9.0"]);
    let head = project.commit("upstream", "Two", &["b.txt"]);
    project.check_out(1);
    // Fabro's own checkpoints sit on top of it, on the run's branch.
    project.git("work", &["switch", "--quiet", "-c", "fabro/run/RUN1"]);
    let checkpoint = project.commit("work", "fabro(RUN1): start\n\nFabro-Run: RUN1", &[]);

    let updates = project.candidate(&[("version", "1.10.0")]).updates();
    assert_eq!(updates["release_commits"], "false");
    let mut release = updates["release"].clone();
    let date = release["date"].take();
    assert!(
        date.as_str()
            .is_some_and(|date| date.parse::<chrono::NaiveDate>().is_ok()),
        "{date}"
    );
    assert_eq!(
        release,
        json!({
            "version": "1.10.0",
            "tag": "v1.10.0",
            "base": "v1.9.0",
            "head": head,
            "track": "production",
            "prerelease": false,
            "repository": "acme/app",
            "date": null,
        })
    );
    assert_eq!(
        project.git("work", &["rev-parse", "fabro/run/RUN1"]),
        checkpoint,
        "the stage moved the branch"
    );
}

#[test]
fn an_older_commit_can_be_released() {
    let project = Project::new();
    let wanted = project.commit("upstream", "One", &["a.txt"]);
    project.commit("upstream", "Two", &["b.txt"]);
    project.check_out(1);
    let branch = project.git("work", &["rev-parse", "main"]);

    let ran = project.candidate(&[("version", "1.0.0"), ("head_sha", &wanted)]);
    let release = &ran.updates()["release"];
    assert_eq!(release["head"], *wanted);
    assert_eq!(release["base"], "");
    // The workspace holds the candidate, and no branch moved.
    assert!(!project.dir("work").join("b.txt").exists());
    assert_eq!(project.git("work", &["rev-parse", "main"]), branch);

    project
        .candidate(&[("version", "1.0.0"), ("head_sha", &"0".repeat(40))])
        .assert_refused("failed");
}

#[test]
fn the_base_is_the_last_release_of_the_same_kind() {
    let project = Project::new();
    for tag in [
        "v1.2.0",
        "v1.3.0-beta.2",
        "v1.3.0-beta.10",
        "v1.3.0",
        "nightly",
        "other-1.3.5",
    ] {
        project.commit("upstream", tag, &["a.txt"]);
        project.git("upstream", &["tag", "-a", "-m", tag, tag]);
    }
    project.commit("upstream", "Next", &["a.txt"]);
    // A tag that is not part of the candidate's history.
    project.git("upstream", &["switch", "--quiet", "--orphan", "elsewhere"]);
    project.commit("upstream", "Elsewhere", &["z.txt"]);
    project.git("upstream", &["tag", "v1.3.9"]);
    project.git("upstream", &["switch", "--quiet", "main"]);
    project.check_out(100);

    for (version, tag, base, track) in [
        ("1.4.0", "", "v1.3.0", "production"),
        ("1.3.0-beta.11", "", "v1.3.0-beta.10", "beta"),
        ("1.4.0-rc.1", "", "v1.3.0", "rc"),
        ("1.2.1", "", "v1.2.0", "production"),
        ("1.4.0", "other-1.4.0", "other-1.3.5", "production"),
    ] {
        let ran = project.candidate(&[("version", version), ("tag", tag)]);
        let release = &ran.updates()["release"];
        assert_eq!(release["base"], base, "{version}");
        assert_eq!(release["track"], track, "{version}");
        assert_eq!(release["prerelease"], version.contains('-'), "{version}");
    }

    let ran = project.candidate(&[
        ("version", "1.4.0"),
        ("base_tag", "v1.2.0"),
        ("track", "stable"),
        ("prerelease", "true"),
    ]);
    let release = &ran.updates()["release"];
    assert_eq!(release["base"], "v1.2.0");
    assert_eq!(release["track"], "stable");
    assert_eq!(release["prerelease"], true);
}

#[test]
fn a_bad_candidate_is_refused() {
    let project = Project::new();
    project.commit("upstream", "One", &["a.txt"]);
    project.git("upstream", &["tag", "v1.0.0"]);
    project.commit("upstream", "Two", &["a.txt"]);
    project.check_out(1);

    for (inputs, reason) in [
        (vec![("version", "")], "three numbers"),
        (vec![("version", "v1.0.0")], "three numbers"),
        (vec![("version", "1.1")], "three numbers"),
        (vec![("version", "1.1.0; touch PWNED")], "three numbers"),
        (vec![("version", "1.0.0")], "already exists at"),
        (
            vec![("version", "1.1.0"), ("tag", "v2.0.0")],
            "must end with the version",
        ),
        (
            vec![("version", "1.1.0"), ("tag", "a b 1.1.0")],
            "not a valid tag name",
        ),
        (
            vec![("version", "1.1.0"), ("tag", "--force1.1.0")],
            "not a valid tag name",
        ),
        (
            vec![("version", "1.1.0"), ("base_tag", "v0.9.0")],
            "does not exist",
        ),
        (
            vec![("version", "1.1.0"), ("head_sha", "main")],
            "must be a commit SHA",
        ),
        (
            vec![("version", "1.1.0"), ("head_sha", "abcdef1")],
            "full 40-character SHA",
        ),
        (
            vec![("version", "1.1.0"), ("prerelease", "yes")],
            "must be true, false or empty",
        ),
        (
            vec![("version", "1.1.0"), ("changelog_path", "../notes.md")],
            "must be the path of a file in the repository",
        ),
        (
            vec![("version", "1.1.0"), ("changelog_path", "docs/{name}.md")],
            "no other placeholder",
        ),
        (
            vec![("version", "1.1.0"), ("changelog_mode", "append")],
            "must be prepend or file_per_release",
        ),
        (
            vec![
                ("version", "1.1.0"),
                ("changelog_path", "CHANGELOG.md"),
                ("changelog_mode", "file_per_release"),
            ],
            "needs {date} or {version}",
        ),
    ] {
        project.candidate(&inputs).assert_refused(reason);
    }

    project.git("work", &["remote", "set-url", "origin", "/somewhere/else"]);
    project
        .candidate(&[("version", "1.1.0")])
        .assert_refused("no github.com origin");
}

#[test]
fn the_inventory_sorts_the_changes() {
    let project = Project::new();
    project.commit("upstream", "One", &["a.txt", "docs/specs/old.md"]);
    project.git("upstream", &["tag", "v1.0.0"]);
    // A pull request merged with a merge commit; its own commits are not listed.
    project.git("upstream", &["switch", "--quiet", "-c", "feature"]);
    project.commit("upstream", "wip", &[
        "docs/specs/dark-mode.md",
        "docs/specs/dark-mode.gaps.md",
        "web/theme.css",
    ]);
    project.git("upstream", &["switch", "--quiet", "main"]);
    project.git("upstream", &[
        "merge",
        "--quiet",
        "--no-ff",
        "-m",
        "Merge pull request #7 from acme/feature\n\nAdd a dark mode",
        "feature",
    ]);
    let squashed = project.commit("upstream", "Sign in with a passkey (#8)", &[
        "src/userAuth.ts",
        "db/migrations/001.sql",
    ]);
    let fixed = project.commit("upstream", "Round totals down (#9)", &["src/totals.ts"]);
    let direct = project.commit("upstream", "Bump a library\n\nFixes ENG-12", &[
        "package.json",
        "authors.txt",
    ]);
    project.check_out(1);
    let version = ("version", "1.1.0");
    let planned = r#"[
        {"title": "Dark theme", "slug": "dark-mode"},
        {"title": "Library", "key": "ENG-12"},
        {"title": "Checkout", "key": "01kd0xw7v4q3z8m2n5p6r7s8t9", "pull_requests": [9]},
        {"title": "Search", "slug": "search", "url": "https://github.com/acme/app/issues/80",
         "pull_requests": [80]}
    ]"#;

    let release = project.candidate(&[version]).updates()["release"].to_string();
    let ran = project.run(
        "inventory",
        &[version, ("planned_items", planned)],
        &release,
        None,
    );
    ran.assert_ok("4 changes");
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(project.dir("work/.git/fabro-release/manifest.json"))
            .expect("the manifest writes"),
    )
    .expect("the manifest is JSON");
    let titles = |key: &str| {
        manifest[key]
            .as_array()
            .expect("a list")
            .iter()
            .map(|item| item["title"].as_str().expect("a title"))
            .collect::<Vec<_>>()
    };
    assert_eq!(titles("planned_and_included"), [
        "Dark theme",
        "Library",
        "Checkout"
    ]);
    assert_eq!(titles("planned_and_missing"), ["Search"]);
    assert_eq!(manifest["included_and_unplanned"], json!([squashed]));
    assert_eq!(manifest["risky"], json!([direct, squashed]));
    let changes = &manifest["changes"];
    assert_eq!(
        changes[0]["risks"],
        json!({"dependencies": ["package.json"]})
    );
    assert_eq!(changes[0]["pull_request"], Value::Null);
    assert_eq!(changes[1]["commit"], json!(fixed));
    assert_eq!(changes[1]["planned"], json!(["Checkout"]));
    assert_eq!(
        changes[2]["risks"],
        json!({"migrations": ["db/migrations/001.sql"], "auth": ["src/userAuth.ts"]})
    );
    assert_eq!(changes[2]["pull_request"], 8);
    assert_eq!(changes[3]["title"], "Add a dark mode");
    assert_eq!(changes[3]["pull_request"], 7);
    assert_eq!(changes[3]["specs"], json!(["docs/specs/dark-mode.md"]));
    assert_eq!(
        project.git("work", &["status", "--porcelain"]),
        "",
        "the inventory left something to commit"
    );

    for (planned, reason) in [
        ("nope", "not JSON"),
        ("{}", "JSON array of objects"),
        (r#"[{"url": "x"}]"#, "JSON array of objects"),
        (r#"[{"title": "x", "pull_requests": 9}]"#, "list of numbers"),
    ] {
        project
            .run(
                "inventory",
                &[version, ("planned_items", planned)],
                &release,
                None,
            )
            .assert_refused(reason);
    }
}

#[test]
fn a_repair_made_by_the_checks_stops_the_release() {
    let project = Project::new();
    project.commit("upstream", "One", &["a.txt"]);
    project.check_out(1);
    let release = project.candidate(&[("version", "1.0.0")]).updates()["release"].to_string();
    // A build output nobody tracks is no change to the candidate.
    std::fs::write(project.dir("work/build.log"), "built").expect("the log writes");
    project
        .run("unchanged", &[], &release, None)
        .assert_ok("The checks passed on");

    // A repair counts whether or not a checkpoint already committed it.
    project.commit("work", "fabro(RUN1): fixup", &["a.txt"]);
    let ran = project.run("unchanged", &[], &release, None);
    ran.assert_refused("Nothing was published");
    assert!(ran.output.contains("a.txt"), "{}", ran.output);
}

#[test]
fn the_entry_is_what_the_last_markers_hold() {
    let project = Project::new();
    project.commit("upstream", "One", &["a.txt"]);
    project.check_out(1);
    let reply = "Here:\n<!-- changelog:start -->\nold\n<!-- changelog:end -->\nNo, this:\n\
                 <!-- changelog:start -->\n\nÜber \"new\" $(x)\n\n<!-- changelog:end -->\n\n\
                 ## Risk brief\nnone\n";
    assert_eq!(
        project.run("entry_ok", &[], reply, None).updates(),
        json!({"changelog_entry": "Über \"new\" $(x)"})
    );
    for reply in [
        "",
        "## New\n",
        "<!-- changelog:start -->\n## New\n",
        "<!-- changelog:start -->\n \n<!-- changelog:end -->",
    ] {
        project
            .run("entry_ok", &[], reply, None)
            .assert_refused("no changelog entry");
    }
}

/// A candidate `1.0.0`, its context, and a fake GitHub without its tag.
fn ready() -> (Project, FakeGitHub, String, String) {
    let project = Project::new();
    let head = project.commit("upstream", "One", &["a.txt"]);
    project.check_out(1);
    let release = project.candidate(&[VERSION]).updates()["release"].to_string();
    (project, FakeGitHub::start(), head, release)
}

const VERSION: (&str, &str) = ("version", "1.0.0");
const ENTRY: &str = "The first release.\n\n## New\n\n- \"Everything\" & more";

#[test]
fn publishing_twice_changes_nothing() {
    let (project, github, head, release) = ready();
    project
        .run("tag", &[VERSION], &release, Some(&github))
        .assert_ok("Tag v1.0.0 is at");
    assert_eq!(github.tagged("v1.0.0").as_deref(), Some(head.as_str()));
    assert_eq!(
        github.state().objects.values().next().expect("one")["message"],
        "Release 1.0.0 (production)"
    );
    project
        .run("publish", &[VERSION], ENTRY, Some(&github))
        .assert_ok("Published https://github.com/acme/app/releases/tag/v1.0.0");
    let published = github.state().releases.clone();
    assert_eq!(published.len(), 1);
    assert_eq!(published[0]["body"], ENTRY);
    assert_eq!(published[0]["prerelease"], false);
    assert_eq!(published[0]["draft"], false);

    github.state().requests.clear();
    project
        .run("tag", &[VERSION], &release, Some(&github))
        .assert_ok("Tag v1.0.0 is at");
    project
        .run("publish", &[VERSION], ENTRY, Some(&github))
        .assert_ok("Already published");
    assert_eq!(github.state().releases, published);
    assert!(
        github
            .state()
            .requests
            .iter()
            .all(|request| request.starts_with("GET ")),
        "{:?}",
        github.state().requests
    );
    assert_eq!(
        project.git("upstream", &["tag"]),
        "",
        "nothing was pushed over Git"
    );
}

#[test]
fn a_half_published_release_is_finished_by_running_again() {
    let (project, github, head, release) = ready();
    // Without the tag there is no release: GitHub would tag the default branch.
    project
        .run("publish", &[VERSION], ENTRY, Some(&github))
        .assert_refused("did not find tag v1.0.0");
    // GitHub answers with errors for a moment.
    github.state().failures = 2;
    project
        .run("tag", &[VERSION], &release, Some(&github))
        .assert_ok("Tag v1.0.0 is at");
    github.state().refuse_releases = true;
    project
        .run("publish", &[VERSION], ENTRY, Some(&github))
        .assert_refused("Resource not accessible by integration");
    github.state().refuse_releases = false;

    // Only the release is missing now.
    project
        .run("tag", &[VERSION], &release, Some(&github))
        .assert_ok("Tag v1.0.0 is at");
    project
        .run("publish", &[VERSION], ENTRY, Some(&github))
        .assert_ok("Published");
    assert_eq!(github.tagged("v1.0.0").as_deref(), Some(head.as_str()));
    assert_eq!(github.state().objects.len(), 1);
}

#[test]
fn a_release_with_another_text_gets_the_approved_one() {
    let (project, github, _, release) = ready();
    project
        .run("tag", &[VERSION], &release, Some(&github))
        .assert_ok("Tag v1.0.0 is at");
    // Such as the one a build started by the tag creates.
    github.state().releases.push(json!({
        "id": 41, "tag_name": "v1.0.0", "name": "v1.0.0", "body": "Generated notes",
        "draft": false, "prerelease": false, "html_url": "https://github.com/x",
    }));
    project
        .run("publish", &[VERSION], ENTRY, Some(&github))
        .assert_ok("Generated notes");
    assert_eq!(github.state().releases.len(), 1);
    assert_eq!(github.state().releases[0]["body"], ENTRY);
}

#[test]
fn a_tag_at_another_commit_is_never_moved() {
    let (project, github, head, release) = ready();
    let other = "1".repeat(40);
    // One lightweight tag, one annotated.
    for object in [
        json!({"type": "commit", "sha": other}),
        json!({"type": "tag", "sha": "a1"}),
    ] {
        {
            let mut state = github.state();
            state.refs.insert("v1.0.0".to_string(), object);
            state.objects.insert(
                "a1".to_string(),
                json!({"object": {"type": "commit", "sha": other}}),
            );
            state.requests.clear();
        }
        let ran = project.run("tag", &[VERSION], &release, Some(&github));
        ran.assert_refused("A published tag is never moved, so nothing was published");
        assert!(ran.output.contains(&other) && ran.output.contains(&head));
        assert!(
            github
                .state()
                .requests
                .iter()
                .all(|request| request.starts_with("GET "))
        );
    }
}

#[test]
fn a_prerelease_is_marked_and_is_not_the_latest() {
    let project = Project::new();
    project.commit("upstream", "One", &["a.txt"]);
    project.check_out(1);
    let github = FakeGitHub::start();
    for (version, flag, prerelease, latest) in [
        ("1.0.0-beta.1", "", true, "false"),
        ("1.0.0-beta.2", "false", false, "legacy"),
        ("1.0.0", "true", true, "false"),
    ] {
        let inputs = [("version", version), ("prerelease", flag)];
        let release = project.candidate(&inputs).updates()["release"].to_string();
        project
            .run("tag", &inputs, &release, Some(&github))
            .assert_ok("is at");
        project
            .run("publish", &inputs, ENTRY, Some(&github))
            .assert_ok("Published");
        let state = github.state();
        let made = state.releases.last().expect("a release");
        assert_eq!(made["prerelease"], prerelease, "{version}");
        assert_eq!(made["make_latest"], latest, "{version}");
    }
}

#[test]
fn publishing_without_a_token_says_what_to_do() {
    let (project, _, _, release) = ready();
    for (stage, stdin) in [("tag", release.as_str()), ("publish", ENTRY)] {
        project
            .run(stage, &[VERSION], stdin, None)
            .assert_refused("Connect GitHub to the Fabro server");
    }
}

/// A release through its pull request: the inputs of the project, and what the
/// stages leave to the next ones.
struct Proposing<'a> {
    project: &'a Project,
    github:  &'a FakeGitHub,
    inputs:  Vec<(&'a str, &'a str)>,
}

impl<'a> Proposing<'a> {
    fn new(project: &'a Project, github: &'a FakeGitHub, inputs: &[(&'a str, &'a str)]) -> Self {
        github.state().upstream = project.dir("upstream");
        Self {
            project,
            github,
            inputs: inputs.to_vec(),
        }
    }

    fn stage(&self, id: &str, stdin: &str) -> Ran {
        self.project.run(id, &self.inputs, stdin, Some(self.github))
    }

    /// The candidate, and what an earlier run left of its approval.
    fn cut(&self) -> (Value, Value) {
        let updates = self.project.candidate(&self.inputs).updates();
        assert_eq!(updates["release_commits"], "true");
        let earlier = self.stage("earlier", &updates["release"].to_string());
        (updates["release"].clone(), earlier.updates())
    }

    /// Everything up to the open pull request, and its commit.
    fn propose(&self, entry: &str) -> String {
        let (release, earlier) = self.cut();
        assert_eq!(earlier["release_approval"], "none");
        self.stage("prepare", &release.to_string()).assert_ok("");
        let updates = self.stage("propose", entry).updates();
        assert_eq!(updates["release_approval"], "waiting");
        let commit = updates["release_pull_request"]["commit"]
            .as_str()
            .expect("a commit")
            .to_string();
        assert_eq!(self.project.git("upstream", &["rev-parse", BRANCH]), commit);
        assert_eq!(
            self.project
                .git("upstream", &["rev-parse", &format!("{commit}^@")]),
            release["head"].as_str().expect("a head"),
            "the release commit is one commit on the candidate"
        );
        assert!(self.github.state().refs.is_empty(), "no tag before a merge");
        commit
    }

    /// Record the newest pull request as merged at what `main` is at.
    fn merged(&self) -> String {
        let landed = self.project.git("upstream", &["rev-parse", "main"]);
        let mut state = self.github.state();
        let approved = self.project.git("upstream", &["rev-parse", BRANCH]);
        let pull = state.pulls.last_mut().expect("a pull request");
        pull["head"]["sha"] = json!(approved);
        pull["state"] = json!("closed");
        pull["merged_at"] = json!("2026-08-01T00:00:00Z");
        pull["merge_commit_sha"] = json!(landed);
        landed
    }

    /// Run again after a merge, and return what became the tag.
    fn publish_again(&self) -> String {
        let (_, earlier) = self.cut();
        assert_eq!(earlier["release_approval"], "merged");
        self.stage("tag", &earlier["release"].to_string())
            .assert_ok("is at");
        self.stage(
            "publish",
            earlier["changelog_entry"].as_str().expect("an entry"),
        )
        .assert_ok("ublished");
        self.github.tagged("v1.0.0").expect("a tag")
    }

    fn show(&self, commit: &str, path: &str) -> String {
        self.project
            .git("upstream", &["show", &format!("{commit}:{path}")])
    }
}

const BRANCH: &str = "fabro/release/v1.0.0";
const KEPT: [(&str, &str); 2] = [VERSION, ("changelog_path", "CHANGELOG.md")];

fn today(release: &Value) -> &str {
    release["date"].as_str().expect("a date")
}

#[test]
fn the_release_commit_has_the_changelog_and_the_bump_and_nothing_else() {
    let project = Project::new();
    project.commit("upstream", "One", &["a.txt"]);
    let old = "# Changelog\n\nAll the news.\n\n## 0.9.0 - 2026-01-01\n\nOld.\n";
    std::fs::write(project.dir("upstream/CHANGELOG.md"), old).expect("the changelog writes");
    std::fs::write(project.dir("upstream/VERSION"), "0.9.0\n").expect("the version writes");
    let head = project.commit("upstream", "Two", &[]);
    project.check_out(1);
    let github = FakeGitHub::start();
    let release = Proposing::new(&project, &github, &[
        VERSION,
        ("changelog_path", "CHANGELOG.md"),
        (
            "bump_command",
            "test -z \"$GITHUB_TOKEN\" && printf '%s\\n' \"$VERSION\" > VERSION && echo \"bumped $TAG\"",
        ),
    ]);
    // What the checks left behind is not part of the release.
    std::fs::write(project.dir("work/build.log"), "built").expect("the log writes");

    let commit = release.propose(ENTRY);
    assert_eq!(
        project.git("upstream", &["diff", "--name-only", &head, &commit]),
        "CHANGELOG.md\nVERSION"
    );
    assert_eq!(release.show(&commit, "VERSION"), "1.0.0");
    let cut = project.candidate(&release.inputs).updates()["release"].clone();
    let expected = format!(
        "# Changelog\n\nAll the news.\n\n## 1.0.0 - {}\n\n{ENTRY}\n\n## 0.9.0 - 2026-01-01\n\nOld.",
        today(&cut)
    );
    assert_eq!(release.show(&commit, "CHANGELOG.md"), expected);
    assert_eq!(
        project.git("upstream", &["show", "-s", "--format=%B", &commit]),
        format!("Release 1.0.0\n\n{ENTRY}\n\nFabro-Release: v1.0.0")
    );
    assert_eq!(project.git("upstream", &["rev-parse", "main"]), head);
    assert_eq!(
        project.git("work", &["worktree", "list"]).lines().count(),
        1
    );
    {
        let state = github.state();
        assert_eq!(state.pulls.len(), 1);
        assert_eq!(state.pulls[0]["title"], "Release v1.0.0");
        assert_eq!(state.pulls[0]["base"]["ref"], "main");
        let body = state.pulls[0]["body"].as_str().expect("a body");
        assert!(body.starts_with(ENTRY) && body.contains(&commit), "{body}");
        assert!(state.releases.is_empty());
    }

    // The same entry again finds everything in place.
    github.state().requests.clear();
    let again = release.stage("propose", ENTRY).updates();
    assert_eq!(again["release_pull_request"]["commit"], *commit);
    assert!(
        github
            .state()
            .requests
            .iter()
            .all(|request| request.starts_with("GET ")),
        "{:?}",
        github.state().requests
    );
    // Another one replaces the commit, in the same pull request.
    let other = release.stage("propose", "Another text.").updates();
    assert_ne!(other["release_pull_request"]["commit"], *commit);
    assert_eq!(other["release_pull_request"]["number"], 1);
    assert!(
        github.state().pulls[0]["body"]
            .as_str()
            .is_some_and(|body| body.starts_with("Another text."))
    );
    // Running the whole workflow again asks nobody.
    let (_, earlier) = release.cut();
    assert_eq!(earlier["release_approval"], "waiting");
    assert_eq!(
        earlier["release_pull_request"],
        other["release_pull_request"]
    );
}

#[test]
fn an_entry_goes_on_top_of_the_changelog_or_replaces_its_own() {
    let notes = "## 1.0.0 (Lighthouse)\n\nNew lights.";
    for (old, entry, expected) in [
        (
            None,
            notes,
            "# Changelog\n\n## 1.0.0 (Lighthouse)\n\nNew lights.",
        ),
        (
            Some("## [0.9.0]\n\nOld.\n"),
            notes,
            "## 1.0.0 (Lighthouse)\n\nNew lights.\n\n## [0.9.0]\n\nOld.",
        ),
        // `1.0.0-beta.1` and `11.0.0` are other versions.
        (
            Some("# News\n\n## 1.0.0\n\nDraft.\n\n### 1.0 things\n\n## 1.0.0-beta.1\n\nBeta.\n"),
            notes,
            "# News\n\n## 1.0.0 (Lighthouse)\n\nNew lights.\n\n## 1.0.0-beta.1\n\nBeta.",
        ),
        (
            Some("# News\n\n## 11.0.0\n\nOld.\n"),
            "---\ntitle: x\n---\n\n## 1.0.0 (Lighthouse)\n\nNew lights.",
            "# News\n\n## 1.0.0 (Lighthouse)\n\nNew lights.\n\n## 11.0.0\n\nOld.",
        ),
        (
            Some("# News\r\n\r\n## 0.9.0\r\n\r\nOld.\r\n"),
            notes,
            "# News\r\n\r\n## 1.0.0 (Lighthouse)\r\n\r\nNew lights.\r\n\r\n## 0.9.0\r\n\r\nOld.",
        ),
    ] {
        let project = Project::new();
        project.commit("upstream", "One", &["a.txt"]);
        if let Some(old) = old {
            std::fs::write(project.dir("upstream/CHANGELOG.md"), old)
                .expect("the changelog writes");
            project.commit("upstream", "Two", &[]);
        }
        project.check_out(1);
        let github = FakeGitHub::start();
        let release = Proposing::new(&project, &github, &KEPT);
        let commit = release.propose(entry);
        assert_eq!(release.show(&commit, "CHANGELOG.md"), expected);
    }
}

#[test]
fn every_release_can_have_its_own_file() {
    let project = Project::new();
    project.commit("upstream", "One", &["docs/2020-01-01.md"]);
    project.check_out(1);
    let github = FakeGitHub::start();
    let release = Proposing::new(&project, &github, &[
        VERSION,
        ("changelog_path", "docs/{date} é/{version}.mdx"),
        ("changelog_mode", "file_per_release"),
        ("branch", "stable"),
    ]);
    let entry = format!("---\ntitle: \"Lighthouse\"\n---\n\n{ENTRY}");
    let commit = release.propose(&entry);
    let cut = project.candidate(&release.inputs).updates()["release"].clone();
    let path = format!("docs/{} é/1.0.0.mdx", today(&cut));
    assert_eq!(release.show(&commit, &path), entry);
    assert_eq!(github.state().pulls[0]["base"]["ref"], "stable");
    // The front matter is for the file alone.
    let message = project.git("upstream", &["show", "-s", "--format=%B", &commit]);
    assert!(!message.contains("title:"), "{message}");

    // A file that another release wrote is not replaced.
    project.commit("upstream", "0.9.0", &["notes/taken.md"]);
    let clash = Proposing::new(&project, &github, &[
        ("version", "2.0.0"),
        ("changelog_path", "notes/taken.md"),
        ("changelog_mode", "file_per_release"),
    ]);
    let head = project.git("upstream", &["rev-parse", "main"]);
    project.git("work", &["fetch", "--quiet", "origin", &head]);
    let mut cut = cut;
    cut["version"] = json!("2.0.0");
    cut["head"] = json!(head);
    clash
        .stage("prepare", &cut.to_string())
        .assert_refused("is not about 2.0.0");
}

#[test]
fn a_bump_that_goes_wrong_stops_the_release_before_anyone_is_asked() {
    let project = Project::new();
    project.commit("upstream", "One", &["a.txt"]);
    project.check_out(1);
    let github = FakeGitHub::start();
    for (bump, reason) in [
        ("echo no such tool; exit 3", "failed with exit code 3"),
        (
            "git commit --quiet --allow-empty -m bump",
            "must only change files",
        ),
    ] {
        let release = Proposing::new(&project, &github, &[VERSION, ("bump_command", bump)]);
        let (cut, _) = release.cut();
        release
            .stage("prepare", &cut.to_string())
            .assert_refused(reason);
        assert_eq!(
            project.git("work", &["worktree", "list"]).lines().count(),
            1
        );
    }
    assert_eq!(project.git("upstream", &["branch"]), "* main");
}

#[test]
fn a_bump_that_changes_nothing_needs_no_pull_request() {
    let project = Project::new();
    project.commit("upstream", "One", &["a.txt"]);
    project.check_out(1);
    let github = FakeGitHub::start();
    let release = Proposing::new(&project, &github, &[VERSION, ("bump_command", "true")]);
    let (cut, _) = release.cut();
    release
        .stage("prepare", &cut.to_string())
        .assert_ok("nothing");
    assert_eq!(
        release.stage("propose", ENTRY).updates(),
        json!({"release_approval": "none"})
    );
    assert_eq!(project.git("upstream", &["branch"]), "* main");
}

/// A proposed release `1.0.0` that `land` merges, and what running the
/// workflow again tags.
fn landed(move_first: bool, land: impl Fn(&Project), check: impl Fn(&Proposing<'_>, &str, &str)) {
    let project = Project::new();
    project.commit("upstream", "One", &["a.txt"]);
    project.check_out(1);
    let github = FakeGitHub::start();
    let release = Proposing::new(&project, &github, &KEPT);
    let approved = release.propose(ENTRY);
    if move_first {
        project.commit("upstream", "Meanwhile", &["b.txt"]);
    }
    land(&project);
    let merged = release.merged();
    check(&release, &approved, &merged);
}

fn merge_commit(project: &Project) {
    project.git("upstream", &[
        "merge",
        "--quiet",
        "--no-ff",
        "-m",
        "Merge pull request #1 from acme/fabro/release/v1.0.0\n\nRelease v1.0.0",
        BRANCH,
    ]);
}

fn squash(project: &Project) {
    project.git("upstream", &["merge", "--quiet", "--squash", BRANCH]);
    project.commit("upstream", "Release v1.0.0 (#1)", &[]);
}

#[test]
fn the_tag_goes_on_the_approved_commit_after_a_merge() {
    for move_first in [false, true] {
        landed(move_first, merge_commit, |release, approved, merged| {
            assert_ne!(approved, merged);
            assert_eq!(release.publish_again(), approved);
            let published = release.github.state().releases.clone();
            assert_eq!(published.len(), 1);
            assert_eq!(published[0]["body"], ENTRY);
            // As often as you like, from wherever the branch is.
            release.project.commit("upstream", "Next", &["c.txt"]);
            release
                .project
                .git("work", &["fetch", "--quiet", "origin", "main"]);
            release
                .project
                .git("work", &["checkout", "--quiet", "FETCH_HEAD"]);
            release
                .project
                .git("upstream", &["tag", "v1.0.0", approved]);
            release.github.state().requests.clear();
            assert_eq!(release.publish_again(), approved);
            assert_eq!(release.github.state().releases, published);
            assert!(
                release
                    .github
                    .state()
                    .requests
                    .iter()
                    .all(|request| request.starts_with("GET "))
            );
            // Tagged elsewhere by hand, the tag stays where it is.
            release
                .project
                .git("upstream", &["tag", "--force", "v1.0.0", "main"]);
            release.project.git("upstream", &["branch", "x", "main~1"]);
            let earlier = release.project.git("upstream", &["rev-parse", "main~1"]);
            let mut inputs = release.inputs.clone();
            inputs.push(("head_sha", &earlier));
            let cut = release.project.candidate(&inputs).updates();
            release
                .stage("earlier", &cut["release"].to_string())
                .assert_refused("is not the commit of this release");
        });
    }
}

#[test]
fn the_tag_goes_on_the_approved_commit_after_a_fast_forward() {
    landed(
        false,
        |project| {
            project.git("upstream", &["merge", "--quiet", "--ff-only", BRANCH]);
        },
        |release, approved, merged| {
            assert_eq!(approved, merged);
            assert_eq!(release.publish_again(), approved);
        },
    );
}

#[test]
fn a_rewritten_commit_is_tagged_only_with_the_approved_files() {
    let rebase = |project: &Project| {
        project.git("upstream", &["cherry-pick", BRANCH]);
        // GitHub always writes the commit anew.
        project.git("upstream", &[
            "commit",
            "--quiet",
            "--amend",
            "--date=2020-01-01T00:00:00Z",
            "--no-edit",
        ]);
    };
    for land in [&squash as &dyn Fn(&Project), &rebase] {
        landed(false, land, |release, approved, merged| {
            assert_ne!(approved, merged);
            assert_eq!(release.publish_again(), merged);
        });
        landed(true, land, |release, _, merged| {
            let cut = release.project.candidate(&release.inputs).updates();
            let ran = release.stage("earlier", &cut["release"].to_string());
            ran.assert_refused("Run the release again from the head of the branch");
            assert!(ran.output.contains(merged));
            assert!(release.github.state().refs.is_empty());
            // From there it is a new release, and asked about again.
            let mut inputs = release.inputs.clone();
            inputs.push(("head_sha", merged));
            let again = Proposing::new(release.project, release.github, &inputs);
            assert_eq!(again.cut().1["release_approval"], "none");
        });
    }
}

#[test]
fn a_release_whose_pull_request_was_closed_starts_over() {
    let project = Project::new();
    project.commit("upstream", "One", &["a.txt"]);
    project.check_out(1);
    let github = FakeGitHub::start();
    let release = Proposing::new(&project, &github, &KEPT);
    release.propose(ENTRY);
    github.state().pulls[0]["state"] = json!("closed");
    let commit = release.propose("Better words.");
    let state = github.state();
    assert_eq!(state.pulls.len(), 2);
    assert_eq!(state.pulls[1]["head"]["sha"], *commit);
}

#[test]
fn the_merge_of_the_last_release_is_not_a_change() {
    landed(false, merge_commit, |release, approved, _| {
        let project = release.project;
        project.git("upstream", &["tag", "v1.0.0", approved]);
        project.commit("upstream", "Add search (#2)", &["search.txt"]);
        project.git("work", &["fetch", "--quiet", "origin", "main"]);
        project.git("work", &["checkout", "--quiet", "FETCH_HEAD"]);
        let version = ("version", "1.1.0");
        let cut = project.candidate(&[version]).updates()["release"].clone();
        assert_eq!(cut["base"], "v1.0.0");
        project
            .run("inventory", &[version], &cut.to_string(), None)
            .assert_ok(": 1 changes");
    });
}
