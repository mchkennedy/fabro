#![expect(
    clippy::disallowed_methods,
    reason = "integration tests stage fixtures with sync std::fs and git; test infrastructure, not Tokio-hot path"
)]

//! The release and the rollback workflow `repo init --pack sdlc` generates, run
//! whole by the server: a local repository stands in for the one on GitHub, a
//! fake for GitHub's API, and the twin for the model. `workflow::release_pack`
//! and `workflow::rollback_pack` cover each command stage on its own.

use std::fmt::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use fabro_test::{EnvVars, TestContext, TwinScenario, TwinScenarios, test_context, twin_openai};

use super::petri::{
    RunningServer, answer, crash, questions, run_detached_in, wait_for_questions, wait_for_status,
    wait_for_success, wait_for_worker,
};
use crate::support::FakeGitHub;

const MODEL: &str = "gpt-5.4-mini";
const FEEDBACK: &str = "Name the lighthouse feature.";

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Ada")
        .env("GIT_AUTHOR_EMAIL", "ada@example.com")
        .env("GIT_COMMITTER_NAME", "Ada")
        .env("GIT_COMMITTER_EMAIL", "ada@example.com")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn reply(entry: &str) -> String {
    format!(
        "<!-- changelog:start -->\n{entry}\n<!-- changelog:end -->\n\n## Risk brief\n\nNothing \
         risky.\n"
    )
}

/// A repository with the generated `workflow`, initialized with `args`, whose
/// sandbox reaches the fake GitHub.
fn generated_project(
    context: &TestContext,
    github: &FakeGitHub,
    workflow: &str,
    args: &[&str],
) -> PathBuf {
    context
        .command()
        .args(["init", "project", "--pack", "sdlc", "--stack", "generic"])
        .args(args)
        .assert()
        .success();
    let project = context.temp_dir.join("project");
    let release = project.join(".fabro/workflows").join(workflow);
    let checks = project.join(".fabro/checks.sh");
    std::fs::write(&checks, "#!/bin/sh\necho checked\n").expect("checks write");
    std::fs::set_permissions(&checks, std::fs::Permissions::from_mode(0o755))
        .expect("checks are executable");
    // The sandbox reaches the fake GitHub, and Git finds the project itself
    // where the origin says github.com.
    let mut config = std::fs::read_to_string(release.join("workflow.toml")).expect("a config");
    let redirect = format!("url.file://{}.insteadOf", project.display());
    let [api, token] = github.env();
    config.push_str("\n[run.environment.env]\n");
    for (name, value) in [
        ("no_proxy", "*"),
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", redirect.as_str()),
        ("GIT_CONFIG_VALUE_0", "https://github.com/acme/app"),
        (api.0, api.1.as_str()),
        (token.0, token.1.as_str()),
    ] {
        writeln!(config, "{name} = \"{value}\"").expect("a String takes text");
    }
    std::fs::write(release.join("workflow.toml"), config).expect("the config writes");
    git(&project, &["add", "--all"]);
    git(&project, &["commit", "--quiet", "-m", "Start"]);
    git(&project, &[
        "remote",
        "add",
        "origin",
        "https://github.com/acme/app",
    ]);
    project
}

/// The reviewer sends the entry back once, then the server and its worker die
/// while the gate waits. The restarted server asks again, and the approval
/// publishes the second entry at the commit the run started from.
#[tokio::test(flavor = "multi_thread")]
async fn a_release_survives_a_crash_at_its_gate_and_publishes_the_revised_entry() {
    let context = test_context!();
    let github = FakeGitHub::start();
    let twin = twin_openai().await;
    let namespace = format!("{}::{}", module_path!(), line!());
    TwinScenarios::new(namespace.clone())
        .scenario(
            TwinScenario::responses(MODEL)
                .input_contains("Write the changelog entry and the risk brief for release 1.0.0")
                .text(reply("The first draft.")),
        )
        .scenario(
            TwinScenario::responses(MODEL)
                .input_contains(FEEDBACK)
                .text(reply("The lighthouse release.")),
        )
        .load(twin)
        .await;
    let mut server = RunningServer::start_with(
        &format!(
            "\n[llm.providers.openai]\nbase_url = \"{}\"\n",
            twin.base_url
        ),
        &[(EnvVars::OPENAI_API_KEY, &namespace)],
    )
    .await;

    let project = generated_project(&context, &github, "release", &[]);
    let release = project.join(".fabro/workflows/release");
    let head = git(&project, &["rev-parse", "HEAD"]);
    let refs = git(&project, &["for-each-ref"]);

    let run_id = run_detached_in(&context, &server, &release, "local", &[
        "-I",
        "version=1.0.0",
        "--provider",
        "openai",
        "--model",
        MODEL,
    ]);
    // A run that fails would never ask, so look at its status as well.
    let status = wait_for_status(&server, &run_id, &["blocked", "failed"]).await;
    assert_eq!(status, "blocked", "{}", server.stderr_text());
    let first = wait_for_questions(&server, &run_id, 1).await;
    let shown = first[0].to_string();
    assert!(shown.contains("The first draft."), "{shown}");
    assert!(shown.contains("Risk brief"), "{shown}");
    let first_id = first[0]["id"].as_str().expect("an id").to_string();
    answer(
        &server,
        &run_id,
        &first_id,
        serde_json::json!({ "kind": "text", "text": FEEDBACK }),
    )
    .await;
    let revised = loop {
        let pending = wait_for_questions(&server, &run_id, 1).await;
        if pending[0]["id"] != first_id.as_str() {
            break pending[0].clone();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        revised.to_string().contains("The lighthouse release."),
        "{revised}"
    );
    assert!(
        github.state().requests.is_empty(),
        "nothing happens on GitHub before the approval"
    );

    let worker = wait_for_worker(&run_id);
    crash(&mut server, worker, None);
    server.launch().await;
    // The question outlives the crash; an answer needs the new worker to ask it.
    while server
        .stderr_text()
        .matches("interaction wait started")
        .count()
        < 3
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let asked_again = wait_for_questions(&server, &run_id, 1).await;
    assert!(
        asked_again[0]
            .to_string()
            .contains("The lighthouse release."),
        "{asked_again:?}"
    );
    answer(
        &server,
        &run_id,
        asked_again[0]["id"].as_str().expect("an id"),
        serde_json::json!({ "kind": "selected", "option_key": "A" }),
    )
    .await;
    wait_for_success(&server, &run_id).await;

    assert_eq!(github.tagged("v1.0.0").as_deref(), Some(head.as_str()));
    let releases = github.state().releases.clone();
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0]["body"], "The lighthouse release.");
    assert_eq!(
        git(&project, &["for-each-ref"]),
        refs,
        "the release changed the repository's branches or tags"
    );
    assert!(questions(&server, &run_id).await.is_empty());
    server.shutdown();
}

/// With the changelog kept in the repository, the approval opens a pull
/// request and ends the run. Running the workflow again after the merge
/// publishes what was approved, and asks nobody.
#[tokio::test(flavor = "multi_thread")]
async fn a_release_with_a_changelog_is_published_after_its_pull_request_merges() {
    let context = test_context!();
    let github = FakeGitHub::start();
    let twin = twin_openai().await;
    let namespace = format!("{}::{}", module_path!(), line!());
    TwinScenarios::new(namespace.clone())
        .scenario(
            TwinScenario::responses(MODEL)
                .input_contains("Write the changelog entry and the risk brief for release 1.0.0")
                .text(reply("## 1.0.0\n\nThe lighthouse release.")),
        )
        .load(twin)
        .await;
    let server = RunningServer::start_with(
        &format!(
            "\n[llm.providers.openai]\nbase_url = \"{}\"\n",
            twin.base_url
        ),
        &[(EnvVars::OPENAI_API_KEY, &namespace)],
    )
    .await;
    let project = generated_project(&context, &github, "release", &[
        "--changelog",
        "CHANGELOG.md",
    ]);
    github.state().upstream.clone_from(&project);
    let release = project.join(".fabro/workflows/release");
    let head = git(&project, &["rev-parse", "HEAD"]);
    let run = || {
        run_detached_in(&context, &server, &release, "local", &[
            "-I",
            "version=1.0.0",
            "-I",
            "bump_command=echo $VERSION > VERSION",
            "--provider",
            "openai",
            "--model",
            MODEL,
        ])
    };

    let run_id = run();
    let status = wait_for_status(&server, &run_id, &["blocked", "failed"]).await;
    assert_eq!(status, "blocked", "{}", server.stderr_text());
    let pending = wait_for_questions(&server, &run_id, 1).await;
    answer(
        &server,
        &run_id,
        pending[0]["id"].as_str().expect("an id"),
        serde_json::json!({ "kind": "selected", "option_key": "A" }),
    )
    .await;
    wait_for_success(&server, &run_id).await;

    let approved = git(&project, &["rev-parse", "fabro/release/v1.0.0"]);
    assert_eq!(git(&project, &["rev-parse", &format!("{approved}^")]), head);
    assert_eq!(
        git(&project, &["diff", "--name-only", &head, &approved]),
        "CHANGELOG.md\nVERSION"
    );
    assert_eq!(git(&project, &["rev-parse", "main"]), head);
    {
        let state = github.state();
        assert_eq!(state.pulls.len(), 1);
        assert!(state.refs.is_empty() && state.releases.is_empty());
    }

    git(&project, &["merge", "--no-ff", "-m", "Merge", &approved]);
    {
        let mut state = github.state();
        state.pulls[0]["state"] = "closed".into();
        state.pulls[0]["merged_at"] = "2026-08-01T00:00:00Z".into();
        state.pulls[0]["head"]["sha"] = approved.clone().into();
        state.pulls[0]["merge_commit_sha"] = git(&project, &["rev-parse", "main"]).into();
    }
    let again = run();
    // It would be blocked if it asked.
    let status = wait_for_status(&server, &again, &["blocked", "failed", "succeeded"]).await;
    assert_eq!(status, "succeeded", "{}", server.stderr_text());
    assert_eq!(github.tagged("v1.0.0").as_deref(), Some(approved.as_str()));
    let releases = github.state().releases.clone();
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0]["body"], "## 1.0.0\n\nThe lighthouse release.");
    server.shutdown();
}

/// Without a rollback command, the approval opens a pull request with the
/// revert. The gate shows what it undoes, and no model is asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_rollback_asks_and_opens_a_pull_request_with_the_revert() {
    let context = test_context!();
    let github = FakeGitHub::start();
    let server = RunningServer::start_with("", &[]).await;
    let project = generated_project(&context, &github, "rollback", &[]);
    github.state().upstream.clone_from(&project);
    git(&project, &["tag", "v1.0.0"]);
    std::fs::create_dir(project.join("migrations")).expect("the folder creates");
    std::fs::write(project.join("migrations/1.sql"), "create table lamps;").expect("writes");
    git(&project, &["add", "--all"]);
    git(&project, &["commit", "--quiet", "-m", "Add lamps (#7)"]);
    git(&project, &["tag", "v1.1.0"]);
    let head = git(&project, &["rev-parse", "HEAD"]);
    let rollback = project.join(".fabro/workflows/rollback");
    let run_id = run_detached_in(&context, &server, &rollback, "local", &[
        "-I",
        "from_tag=v1.1.0",
        "-I",
        "to_tag=v1.0.0",
    ]);
    let status = wait_for_status(&server, &run_id, &["blocked", "failed"]).await;
    assert_eq!(status, "blocked", "{}", server.stderr_text());
    let pending = wait_for_questions(&server, &run_id, 1).await;
    let shown = pending[0].to_string();
    assert!(shown.contains("Add lamps (#7)"), "{shown}");
    assert!(shown.contains("migrations/1.sql"), "{shown}");
    assert!(github.state().requests.is_empty(), "it asks first");

    answer(
        &server,
        &run_id,
        pending[0]["id"].as_str().expect("an id"),
        serde_json::json!({ "kind": "selected", "option_key": "R" }),
    )
    .await;
    wait_for_success(&server, &run_id).await;
    let pulls = github.state().pulls.clone();
    assert_eq!(pulls.len(), 1);
    assert_eq!(pulls[0]["title"], "Revert v1.1.0 to v1.0.0");
    let branch = "fabro/rollback/v1.1.0-to-v1.0.0";
    assert_eq!(
        git(&project, &["diff", "--name-status", "main", branch]),
        "D\tmigrations/1.sql"
    );
    assert_eq!(git(&project, &["rev-parse", "main"]), head);
    server.shutdown();
}
