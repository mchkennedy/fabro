//! Runs the command stages of the rollback workflow `repo init --pack sdlc`
//! generates, one by one, against a throwaway repository and a fake GitHub.
//! `scenario::release` runs the whole workflow in the engine.

use serde_json::{Value, json};

use crate::support::{FakeGitHub, PackProject, Ran};

const BRANCH: &str = "fabro/rollback/v1.1.0-to-v1.0.0";

/// Two releases and a change after them, checked out as a run has it.
fn released() -> PackProject {
    let project = PackProject::new("rollback");
    project.commit("upstream", "One", &["a.txt", "CHANGELOG.md"]);
    project.git("upstream", &["tag", "v1.0.0"]);
    project.commit("upstream", "Add lamps (#7)", &[
        "lamps.txt",
        "CHANGELOG.md",
        "db/migrations/7.sql",
    ]);
    project.commit("upstream", "Brighter lamps (#8)", &["lamps.txt"]);
    project.git("upstream", &["tag", "-a", "-m", "1.1.0", "v1.1.0"]);
    project.commit("upstream", "Later (#9)", &["later.txt"]);
    project
}

const TAGS: [(&str, &str); 2] = [("from_tag", "v1.1.0"), ("to_tag", "v1.0.0")];

fn summary(project: &PackProject, more: &[(&str, &str)]) -> Ran {
    project.run("summary", &[&TAGS, more].concat(), "", None)
}

fn plan(project: &PackProject) -> String {
    summary(project, &[]).updates()["rollback_plan"].to_string()
}

#[test]
fn the_summary_says_what_is_undone_and_warns_about_migrations() {
    let project = released();
    project.check_out(1);
    let ran = summary(&project, &[("deploy_target", "production")]);
    let updates = ran.updates();
    assert_eq!(updates["rollback_by"], "pull_request");
    let plan = &updates["rollback_plan"];
    assert_eq!(plan["branch"], "main");
    assert_eq!(plan["repository"], "acme/app");
    assert_eq!(plan["migrations"], json!(["db/migrations/7.sql"]));
    assert_eq!(
        plan["old_commit"],
        project.git("upstream", &["rev-parse", "v1.1.0^{commit}"])
    );
    // It is what the gate shows.
    assert_eq!(updates["last_stage"], "summary");
    let shown = updates["response.summary"].as_str().expect("a report");
    for text in [
        "Roll back v1.1.0 to v1.0.0 on production",
        "opens a pull request",
        "Migrations: going back does not undo them",
        "- db/migrations/7.sql",
        "2 changes in 3 files",
        "Add lamps (#7)",
        "Brighter lamps (#8)",
    ] {
        assert!(shown.contains(text), "{text}: {shown}");
    }
    assert!(!shown.contains("Later"), "{shown}");

    let ran = summary(&project, &[("rollback_command", "./deploy.sh \"$TAG\"")]);
    let updates = ran.updates();
    assert_eq!(updates["rollback_by"], "command");
    let shown = updates["response.summary"].as_str().expect("a report");
    assert!(shown.contains("    ./deploy.sh \"$TAG\""), "{shown}");
    assert!(!shown.contains("pull request"), "{shown}");
}

#[test]
fn a_rollback_that_cannot_be_is_refused() {
    let project = released();
    project.git("upstream", &["tag", "v1.0.1", "v1.0.0"]);
    project.check_out(1);
    let zeros = "0".repeat(40);
    for (inputs, reason) in [
        (vec![("from_tag", ""), ("to_tag", "v1.0.0")], "must be tags"),
        (
            vec![("from_tag", "--all"), ("to_tag", "v1.0.0")],
            "must be tags",
        ),
        (
            vec![("from_tag", "v2.0.0"), ("to_tag", "v1.0.0")],
            "does not exist",
        ),
        (
            vec![("from_tag", "v1.0.1"), ("to_tag", "v1.0.0")],
            "the same commit",
        ),
        (
            vec![("from_tag", "v1.0.0"), ("to_tag", "v1.1.0")],
            "not an earlier release",
        ),
        (
            vec![
                ("from_tag", "v1.1.0"),
                ("to_tag", "v1.0.0"),
                ("to_sha", &zeros),
            ],
            "no longer at",
        ),
        (
            vec![
                ("from_tag", "v1.1.0"),
                ("to_tag", "v1.0.0"),
                ("branch", "a b"),
            ],
            "not a valid branch name",
        ),
    ] {
        project
            .run("summary", &inputs, "", None)
            .assert_refused(reason);
    }
    project.git("work", &["remote", "set-url", "origin", "/somewhere/else"]);
    summary(&project, &[]).assert_refused("no github.com origin");
}

#[test]
fn the_command_gets_the_release_to_go_back_to_and_no_token() {
    let project = released();
    project.check_out(1);
    let github = FakeGitHub::start();
    let plan = plan(&project);
    let run = |command: &str| {
        let inputs = [
            ("rollback_command", command),
            ("track", "production"),
            ("deploy_target", "live"),
        ];
        project.run("command", &inputs, &plan, Some(&github))
    };
    let ran = run(
        "echo \"$TAG $VERSION $COMMIT from $FROM_TAG on $TRACK $DEPLOY_TARGET [$GITHUB_TOKEN]\"",
    );
    assert_eq!(ran.updates(), json!({"rollback": {"by": "command"}}));
    let commit = project.git("upstream", &["rev-parse", "v1.0.0"]);
    ran.assert_ok(&format!(
        "v1.0.0 1.0.0 {commit} from v1.1.0 on production live []"
    ));

    run("echo half done; exit 3").assert_refused("exit code 3");
    assert!(github.state().requests.is_empty());
}

#[test]
fn the_revert_keeps_what_came_later_and_is_proposed_once() {
    let project = released();
    project.check_out(1);
    let head = project.git("upstream", &["rev-parse", "main"]);
    let plan = plan(&project);
    project
        .run("prepare", &[], &plan, None)
        .assert_ok("The revert applies to main");
    // Nothing leaves the workspace before the approval.
    assert_eq!(
        project.git("upstream", &["branch", "--list", "fabro/*"]),
        ""
    );

    let github = FakeGitHub::start();
    github.state().upstream = project.dir("upstream");
    // GitHub is slow to answer once.
    github.state().failures = 1;
    let url = "https://github.com/acme/app/pull/1";
    let expected = json!({"rollback": {"by": "pull_request", "number": 1, "url": url}});
    for _ in 0..2 {
        let ran = project.run("propose", &[], &plan, Some(&github));
        assert_eq!(ran.updates(), expected);
    }
    {
        let state = github.state();
        assert_eq!(state.pulls.len(), 1);
        assert_eq!(state.pulls[0]["base"]["ref"], "main");
        let body = state.pulls[0]["body"].as_str().expect("a body");
        assert!(body.contains("Merging it deploys nothing"), "{body}");
        assert!(body.contains("db/migrations/7.sql"), "{body}");
    }
    assert_eq!(
        project.git("upstream", &["rev-parse", &format!("{BRANCH}^")]),
        head
    );
    assert_eq!(
        project.git("upstream", &["ls-tree", "-r", "--name-only", BRANCH]),
        "CHANGELOG.md\na.txt\nlater.txt"
    );
    assert_eq!(
        project.git("upstream", &["show", &format!("{BRANCH}:CHANGELOG.md")]),
        "One"
    );
    assert_eq!(project.git("upstream", &["rev-parse", "main"]), head);
}

#[test]
fn a_revert_that_does_not_apply_is_refused_before_anyone_is_asked() {
    // A later change of the same lines.
    let project = released();
    project.commit("upstream", "Lamps again", &["lamps.txt"]);
    project.check_out(1);
    let ran = project.run("prepare", &[], &plan(&project), None);
    ran.assert_refused("cannot be reverted by itself");
    ran.assert_refused("lamps.txt");

    // One that was reverted before.
    let project = released();
    project.git("upstream", &["rm", "-r", "--quiet", "lamps.txt", "db"]);
    project.commit("upstream", "One", &["CHANGELOG.md"]);
    project.check_out(1);
    project
        .run("prepare", &[], &plan(&project), None)
        .assert_refused("nothing to revert");

    // A workflow of GitHub Actions, which Fabro may not write.
    let project = PackProject::new("rollback");
    project.commit("upstream", "One", &["a.txt"]);
    project.git("upstream", &["tag", "v1.0.0"]);
    project.commit("upstream", "Two", &[".github/workflows/ci.yml"]);
    project.git("upstream", &["tag", "v1.1.0"]);
    project.check_out(1);
    project
        .run("prepare", &[], &plan(&project), None)
        .assert_refused("may not write");
}

#[test]
fn a_rollback_without_github_access_says_what_is_missing() {
    let project = released();
    project.check_out(1);
    let plan = plan(&project);
    let _: Value = serde_json::from_str(&plan).expect("the plan is JSON");
    project
        .run("prepare", &[], &plan, None)
        .assert_ok("applies");
    project
        .run("propose", &[], &plan, None)
        .assert_refused("GITHUB_TOKEN is not set");
}
