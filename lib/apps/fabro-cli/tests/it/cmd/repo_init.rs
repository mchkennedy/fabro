#![expect(
    clippy::disallowed_methods,
    reason = "integration tests stage fixtures with sync std::fs and run python3 with sync std::process; test infrastructure, not Tokio-hot path"
)]

use fabro_test::{fabro_snapshot, test_context};
use insta::assert_snapshot;

#[test]
fn help() {
    let context = test_context!();
    let mut cmd = context.command();
    cmd.args(["repo", "init", "--help"]);
    fabro_snapshot!(context.filters(), cmd, @"
    success: true
    exit_code: 0
    ----- stdout -----
    Initialize a new project

    Usage: fabro repo init [OPTIONS] [PATH]

    Arguments:
      [PATH]  Directory to initialize; created, with a git repository, when missing. Defaults to the current repository

    Options:
          --json                  Output as JSON [env: FABRO_JSON=]
          --pack <PACK>           Workflows to write: `minimal` is one hello workflow; `sdlc` is spec, architecture review, implementation, tests, review and release. Asked interactively when omitted in a terminal; otherwise `minimal`
          --debug                 Enable DEBUG-level logging (default is INFO) [env: FABRO_DEBUG=]
          --stack <STACK>         Use this stack's usual commands instead of detecting them: rust, node, python, go or generic
          --gates <GATES>         Human review gates for the sdlc pack, as `spec=required,architecture=optional,pre-pr=off`. Each gate is off, optional or required; `all` and `none` set every gate
          --no-upgrade-check      Disable automatic upgrade check [env: FABRO_NO_UPGRADE_CHECK=true]
          --pull-requests <MODE>  How each workflow leaves the pull request it opens: auto-merge (the default), ready or draft
          --quiet                 Suppress non-essential output [env: FABRO_QUIET=]
          --changelog <PATH>      Also keep the changelog in the repository: the file the sdlc pack's release workflow writes each entry to, such as `CHANGELOG.md`, or `docs/changelog/{date}.md` for a file per release. `{date}` and `{version}` are filled in. Asked interactively when omitted in a terminal; otherwise entries go to the GitHub Releases alone
          --verbose               Enable verbose output [env: FABRO_VERBOSE=]
      -y, --yes                   Accept detected settings without asking
          --dry-run               Show what would be written without writing it
          --force                 Overwrite files that already exist
          --server <SERVER>       Fabro server target: http(s) URL or absolute Unix socket path [env: FABRO_SERVER=]
      -h, --help                  Print help
    ----- stderr -----
    ");
}

#[test]
fn repo_init_creates_project_toml_and_hello_workflow() {
    let context = test_context!();
    context.git_init();

    let mut cmd = context.command();
    cmd.args(["repo", "init"]);

    fabro_snapshot!(context.filters(), cmd, @"
    success: true
    exit_code: 0
    ----- stdout -----
    ----- stderr -----
      ✔ .fabro/project.toml
      ✔ .fabro/sandbox/bootstrap.sh
      ✔ .fabro/workflows/hello/workflow.fabro
      ✔ .fabro/workflows/hello/workflow.toml

    Project initialized! Run a workflow with:

      fabro run hello

    To run on Boat, create a Boat environment in Settings → Environments and run with
      --environment <id>
    .fabro/sandbox/bootstrap.sh prepares each new Boat machine.

      ! No git remote found — skipping GitHub check
      Run `git remote add origin <url>`, then `gh auth login` or `fabro install` to configure GitHub access
    ");

    assert_snapshot!(
        std::fs::read_to_string(context.temp_dir.join(".fabro/project.toml")).unwrap(),
        @r###"
    # Fabro project configuration
    # https://docs.fabro.computer/getting-started/quick-start

    _version = 1
    "###
    );
    assert_snapshot!(
        std::fs::read_to_string(context.temp_dir.join(".fabro/workflows/hello/workflow.fabro"))
            .unwrap(),
        @r###"
    digraph Hello {
        graph [goal="Say hello and demonstrate a basic Fabro workflow"]
        rankdir=LR

        start [shape=Mdiamond, label="Start"]
        exit  [shape=Msquare, label="Exit"]

        greet [label="Greet", prompt="Say hello! Introduce yourself and explain that this is a test of the Fabro workflow engine."]

        start -> greet -> exit
    }
    "###
    );
    assert_snapshot!(
        std::fs::read_to_string(context.temp_dir.join(".fabro/workflows/hello/workflow.toml"))
            .unwrap(),
        @r###"
    _version = 1

    [workflow]
    graph = "workflow.fabro"

    # Auto-create pull requests on successful workflow runs.
    [run.pull_request]
    enabled = true
    draft = false
    auto_merge = true
    "###
    );
}

#[test]
fn repo_init_adds_the_missing_files_to_an_initialized_repo() {
    let context = test_context!();
    context.git_init();
    std::fs::create_dir_all(context.temp_dir.join(".fabro")).unwrap();
    std::fs::write(
        context.temp_dir.join(".fabro/project.toml"),
        "_version = 1\n",
    )
    .unwrap();

    let mut cmd = context.command();
    cmd.args(["repo", "init"]);

    fabro_snapshot!(context.filters(), cmd, @"
    success: true
    exit_code: 0
    ----- stdout -----
    ----- stderr -----
      ✔ .fabro/sandbox/bootstrap.sh
      ✔ .fabro/workflows/hello/workflow.fabro
      ✔ .fabro/workflows/hello/workflow.toml
      - .fabro/project.toml (exists, kept)

    Project initialized! Run a workflow with:

      fabro run hello

    To run on Boat, create a Boat environment in Settings → Environments and run with
      --environment <id>
    .fabro/sandbox/bootstrap.sh prepares each new Boat machine.

      ! No git remote found — skipping GitHub check
      Run `git remote add origin <url>`, then `gh auth login` or `fabro install` to configure GitHub access
    ");
}

#[test]
fn repo_init_rejects_a_repo_with_every_file() {
    let context = test_context!();
    context.git_init();
    let mut first = context.command();
    first.args(["repo", "init"]);
    first.assert().success();
    assert!(
        read(&context, ".fabro/sandbox/bootstrap.sh").contains("set -euo pipefail"),
        "the first init writes the bootstrap script"
    );

    let mut cmd = context.command();
    cmd.args(["repo", "init"]);

    fabro_snapshot!(context.filters(), cmd, @"
    success: false
    exit_code: 1
    ----- stdout -----
    ----- stderr -----
      × already initialized — .fabro/project.toml exists at [TEMP_DIR]/.fabro/project.toml
    ");
}

#[test]
fn repo_init_errors_outside_git_repo() {
    let context = test_context!();
    let mut cmd = context.command();
    cmd.args(["repo", "init"]);

    fabro_snapshot!(context.filters(), cmd, @"
    success: false
    exit_code: 1
    ----- stdout -----
    ----- stderr -----
      × not a git repository — run `git init` first
    ");
}

fn read(context: &fabro_test::TestContext, path: &str) -> String {
    std::fs::read_to_string(context.temp_dir.join(path))
        .unwrap_or_else(|error| panic!("{path} should exist: {error}"))
}

#[test]
fn init_creates_a_new_project_with_the_sdlc_workflows() {
    let context = test_context!();

    let mut cmd = context.command();
    cmd.args(["init", "demo", "--pack", "sdlc", "--stack", "rust"]);
    fabro_snapshot!(context.filters(), cmd, @r#"
    success: true
    exit_code: 0
    ----- stdout -----
    ----- stderr -----
    Project commands
      rust (cargo) in .
        toolchain    install if missing
        setup        if [ -f Cargo.toml ]; then cargo fetch; fi
        format check cargo fmt --all --check
        build        cargo check --workspace --all-targets
        lint         cargo clippy --workspace --all-targets -- -D warnings
        test         cargo test --workspace

      ✔ AGENTS.md
      ✔ docs/plans/TEMPLATE.md
      ✔ docs/specs/TEMPLATE.md
      ✔ .fabro/README.md
      ✔ .fabro/project.toml
      ✔ .fabro/sandbox/bootstrap.sh
      ✔ .fabro/workflows/_shared/checks.fabro
      ✔ .fabro/workflows/_shared/setup.fabro
      ✔ .fabro/workflows/architecture/workflow.fabro
      ✔ .fabro/workflows/architecture/workflow.toml
      ✔ .fabro/workflows/brief/workflow.fabro
      ✔ .fabro/workflows/brief/workflow.toml
      ✔ .fabro/workflows/deliver/workflow.fabro
      ✔ .fabro/workflows/deliver/workflow.toml
      ✔ .fabro/workflows/explore/workflow.fabro
      ✔ .fabro/workflows/explore/workflow.toml
      ✔ .fabro/workflows/implement/workflow.fabro
      ✔ .fabro/workflows/implement/workflow.toml
      ✔ .fabro/workflows/release/changelog-template.md
      ✔ .fabro/workflows/release/prompts/changelog.md
      ✔ .fabro/workflows/release/workflow.fabro
      ✔ .fabro/workflows/release/workflow.toml
      ✔ .fabro/workflows/review/workflow.fabro
      ✔ .fabro/workflows/review/workflow.toml
      ✔ .fabro/workflows/rollback/workflow.fabro
      ✔ .fabro/workflows/rollback/workflow.toml
      ✔ .fabro/workflows/spec/workflow.fabro
      ✔ .fabro/workflows/spec/workflow.toml
      ✔ .fabro/workflows/test/workflow.fabro
      ✔ .fabro/workflows/test/workflow.toml

      ! No GitHub remote, so pull requests are off in each workflow.toml.
        Runs in a Docker or Daytona environment clone from GitHub; add a remote and push,
        then set `enabled = true` under [run.pull_request].

    Project initialized! Commit the new files, then start a piece of work with:

      fabro run deliver -I slug=<name> -I request="<what you want>"

    See .fabro/README.md for each workflow and the review gates.

    To run on Boat, create a Boat environment in Settings → Environments and run with
      --environment <id>
    .fabro/sandbox/bootstrap.sh prepares each new Boat machine.
    "#);

    assert!(context.temp_dir.join("demo/.git").is_dir());
    let checks = read(&context, "demo/.fabro/workflows/_shared/checks.fabro");
    assert!(checks.contains("cargo test --workspace"));
    // Default gates: the spec gate always asks, the plan gate can be turned
    // off per run, and there is no gate before the pull request.
    let spec = read(&context, "demo/.fabro/workflows/spec/workflow.fabro");
    assert!(spec.contains("spec_exists -> gate\n"));
    let architecture = read(
        &context,
        "demo/.fabro/workflows/architecture/workflow.fabro",
    );
    assert!(
        architecture.contains("gate_policy -> gate [condition=\"context.gate_architecture=on\"]")
    );
    assert!(!read(&context, "demo/.fabro/workflows/review/workflow.fabro").contains("hexagon"));
    // No GitHub remote yet, so a run must not try to open a pull request.
    assert!(
        read(&context, "demo/.fabro/workflows/deliver/workflow.toml").contains("enabled = false")
    );

    // The composed workflow, the release and the rollback validate from the new
    // project.
    for workflow in ["deliver", "release", "rollback"] {
        let mut validate = context.command();
        validate.current_dir(context.temp_dir.join("demo"));
        validate.args(["validate", workflow, "--json"]);
        let output = validate.output().unwrap();
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["valid"], true, "{report:#}");
    }
}

#[test]
fn init_tailors_the_checks_to_an_existing_repository() {
    let context = test_context!();
    context.git_init();
    std::fs::write(context.temp_dir.join("Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::create_dir_all(context.temp_dir.join("web")).unwrap();
    std::fs::write(
        context.temp_dir.join("web/package.json"),
        r#"{"scripts": {"test": "vitest run", "lint": "eslint ."}}"#,
    )
    .unwrap();
    std::fs::write(context.temp_dir.join("web/pnpm-lock.yaml"), "").unwrap();
    std::fs::write(context.temp_dir.join("AGENTS.md"), "house rules\n").unwrap();

    let mut cmd = context.command();
    cmd.args([
        "repo", "init", "--pack", "sdlc", "--gates", "none", "--json",
    ]);
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["pack"], "sdlc");
    assert_eq!(report["skipped"], serde_json::json!(["AGENTS.md"]));

    let checks = read(&context, ".fabro/workflows/_shared/checks.fabro");
    assert!(
        checks.contains("cargo test --workspace && (cd web && pnpm run lint && pnpm run test)"),
        "{checks}"
    );
    let setup = read(&context, ".fabro/workflows/_shared/setup.fabro");
    assert!(setup.contains("cargo fetch"));
    assert!(setup.contains("(cd web && "));
    assert!(setup.contains("pnpm install --frozen-lockfile"));
    assert_eq!(read(&context, "AGENTS.md"), "house rules\n");
    for workflow in ["spec", "architecture", "review"] {
        let graph = read(
            &context,
            &format!(".fabro/workflows/{workflow}/workflow.fabro"),
        );
        assert!(!graph.contains("gate_policy"), "{workflow} keeps a gate");
    }
    // The requirements audit asks a human whatever the gate settings are.
    assert!(
        read(&context, ".fabro/workflows/architecture/workflow.fabro")
            .contains("gaps_review [shape=hexagon")
    );
    let config = read(&context, ".fabro/workflows/implement/workflow.toml");
    assert!(
        config.contains("\"**/target/**\", \"**/node_modules/**\""),
        "{config}"
    );
}

#[test]
fn init_adds_to_an_initialized_project_and_keeps_existing_files() {
    let context = test_context!();
    context.git_init();
    context.command().args(["repo", "init"]).assert().success();
    std::fs::create_dir_all(context.temp_dir.join(".fabro/workflows/spec")).unwrap();
    std::fs::write(
        context.temp_dir.join(".fabro/workflows/spec/workflow.toml"),
        "_version = 1\n# mine\n",
    )
    .unwrap();

    context
        .command()
        .args(["repo", "init", "--pack", "sdlc", "--stack", "generic"])
        .assert()
        .success();
    assert!(read(&context, ".fabro/workflows/spec/workflow.toml").contains("# mine"));
    assert!(
        context
            .temp_dir
            .join(".fabro/workflows/hello/workflow.fabro")
            .is_file()
    );
    assert!(
        context
            .temp_dir
            .join(".fabro/workflows/deliver/workflow.fabro")
            .is_file()
    );

    // A second run has nothing left to add.
    let mut again = context.command();
    again.args([
        "repo", "init", "--pack", "sdlc", "--stack", "generic", "--quiet",
    ]);
    let output = again.output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("pass --force to overwrite them"));

    context
        .command()
        .args([
            "repo", "init", "--pack", "sdlc", "--stack", "generic", "--force",
        ])
        .assert()
        .success();
    assert!(!read(&context, ".fabro/workflows/spec/workflow.toml").contains("# mine"));
}

#[test]
fn init_dry_run_writes_nothing() {
    let context = test_context!();

    let mut cmd = context.command();
    cmd.args([
        "init",
        "demo",
        "--pack",
        "sdlc",
        "--stack",
        "go",
        "--dry-run",
        "--json",
    ]);
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["dry_run"], true);
    assert!(
        report["created"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!(
                ".fabro/workflows/deliver/workflow.fabro"
            ))
    );
    assert!(!context.temp_dir.join("demo").exists());
}

#[test]
fn init_keeps_the_changelog_in_the_repository_when_asked() {
    for (args, expected) in [
        (
            &["--changelog", "docs/news/{version}.mdx"][..],
            r#"changelog_path = "docs/news/{version}.mdx""#,
        ),
        (&["--pack", "sdlc"][..], r#"changelog_path = """#),
    ] {
        let context = test_context!();
        context.git_init();
        context
            .command()
            .args(["repo", "init", "--stack", "rust"])
            .args(args)
            .assert()
            .success();
        let config = read(&context, ".fabro/workflows/release/workflow.toml");
        assert!(config.contains(expected), "{config}");
        context
            .command()
            .args(["validate", "release"])
            .assert()
            .success();
    }

    let context = test_context!();
    context.git_init();
    let mut cmd = context.command();
    cmd.args(["repo", "init", "--changelog", "../news.md"]);
    fabro_snapshot!(context.filters(), cmd, @"
    success: false
    exit_code: 2
    ----- stdout -----
    ----- stderr -----
    error: invalid value '../news.md' for '--changelog <PATH>': invalid changelog path `../news.md`: give the path of a file in the repository, such as CHANGELOG.md

    For more information, try '--help'.
    ");
}

/// Runs a command in a terminal and answers its prompts: `text=keys` pairs,
/// then `--` and the command. A prompt reads a key at a time, with the terminal
/// in raw mode only while it reads, and draws after each. A key sent at another
/// moment may be lost, so each waits for the drawing and for raw mode.
const ANSWER: &str = r"
import os, pty, re, select, sys, termios
split = sys.argv.index('--')
steps = [step.split('=', 1) for step in sys.argv[1:split]]
command = sys.argv[split + 1:]
child, terminal = pty.fork()
if child == 0:
    os.execv(command[0], command)
seen = ''
keys = []
drawn = False
while True:
    if select.select([terminal], [], [], 0.005)[0]:
        try:
            data = os.read(terminal, 4096)
        except OSError:
            break
        if not data:
            break
        drawn = True
        seen += data.decode('utf-8', 'replace')
        if not keys and steps and steps[0][0] in seen:
            seen = seen.split(steps[0][0], 1)[1]
            keys = re.findall('\x1b\\[.|.', steps.pop(0)[1])
    elif keys and drawn and not termios.tcgetattr(terminal)[3] & termios.ICANON:
        os.write(terminal, keys.pop(0).encode())
        drawn = False
print(seen)
sys.exit(os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]) or len(steps) + len(keys))
";

#[test]
fn init_asks_where_the_changelog_is_kept() {
    let down = "\u{1b}[B";
    for (keys, path, expected) in [
        ("\r".to_string(), None, ""),
        (
            format!("{down}\r"),
            Some("\u{7f}\u{7f}\u{7f}.txt\r"),
            "CHANGELOG.txt",
        ),
        (
            format!("{down}{down}\r"),
            Some("\r"),
            "docs/changelog/{version}.md",
        ),
    ] {
        let context = test_context!();
        context.git_init();
        let mut steps = vec![
            "Use these commands=\r".to_string(),
            format!("Keep the changelog in the repository={keys}"),
        ];
        steps.extend(path.map(|keys| format!("Path of the changelog={keys}")));
        let output = std::process::Command::new("python3")
            .args(["-c", ANSWER])
            .args(steps)
            .args(["--", env!("CARGO_BIN_EXE_fabro")])
            .args(["repo", "init", "--pack", "sdlc", "--stack", "rust"])
            .args(["--gates", "none", "--no-upgrade-check"])
            .current_dir(&context.temp_dir)
            .env("HOME", &context.home_dir)
            .env("TERM", "xterm")
            .output()
            .expect("python3 runs");
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let config = read(&context, ".fabro/workflows/release/workflow.toml");
        assert!(
            config.contains(&format!("changelog_path = \"{expected}\"\n")),
            "{config}"
        );
    }
}

#[test]
fn init_rejects_an_unknown_gate() {
    let context = test_context!();
    context.git_init();
    let mut cmd = context.command();
    cmd.args(["repo", "init", "--gates", "design=off"]);
    let output = cmd.output().unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("`design` is not a gate; use spec, architecture or pre-pr")
    );
    assert!(!context.temp_dir.join(".fabro").exists());
}

#[test]
fn analyze_reports_detected_commands_without_writing() {
    let context = test_context!();
    context.git_init();
    // The branch name `git init` picks depends on the machine's git config.
    std::process::Command::new("git")
        .args(["symbolic-ref", "HEAD", "refs/heads/main"])
        .current_dir(&context.temp_dir)
        .output()
        .expect("git symbolic-ref should succeed");
    std::fs::write(context.temp_dir.join("go.mod"), "module x\n\ngo 1.22\n").unwrap();

    let mut cmd = context.command();
    cmd.args(["repo", "analyze"]);
    fabro_snapshot!(context.filters(), cmd, @r#"
    success: true
    exit_code: 0
    ----- stdout -----
    ----- stderr -----
      go (go) in .
        toolchain    install if missing
        setup        go mod download
        format check test -z "$(gofmt -l .)"
        build        go build ./...
        lint         go vet ./...
        test         go test ./...

      GitHub remote: no   default branch: main
    "#);
    assert!(!context.temp_dir.join(".fabro").exists());
}
