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
        ] {
            let value = inputs
                .iter()
                .find(|(input, _)| *input == name)
                .map_or("", |(_, value)| *value);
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

    let ran = project.candidate(&[("version", "1.10.0")]);
    assert_eq!(
        ran.updates()["release"],
        json!({
            "version": "1.10.0",
            "tag": "v1.10.0",
            "base": "v1.9.0",
            "head": head,
            "track": "production",
            "prerelease": false,
            "repository": "acme/app",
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
