#![expect(
    clippy::disallowed_methods,
    reason = "integration tests stage fixtures with sync std::fs; test infrastructure, not Tokio-hot path"
)]

//! Runs the command nodes `repo init --pack sdlc` generates, for real, to
//! prove what a dry run cannot: that an optional gate follows its input and
//! that an input stays data when it reaches a shell.

use std::path::PathBuf;

use fabro_test::{TestContext, test_context};

use super::{completed_nodes, find_run_dir, read_conclusion, timeout_for};

/// One node statement, by id, out of a generated graph.
fn node(graph: &str, id: &str) -> String {
    let start = graph
        .find(&format!("\n    {id} ["))
        .unwrap_or_else(|| panic!("generated graph has no `{id}` node"));
    let rest = &graph[start..];
    let end = rest.find("\"]\n").expect("node statement should end") + 2;
    rest[..end].to_string()
}

/// A graph of the generated spec workflow's input check and gate switch,
/// with a command standing in for the human gate.
fn harness(context: &TestContext) -> PathBuf {
    // The project goes in a subdirectory, so the run below starts from a
    // plain folder as the other fixture runs do.
    context
        .command()
        .args(["init", "project", "--pack", "sdlc", "--stack", "generic"])
        .args(["--gates", "spec=optional"])
        .assert()
        .success();
    let spec = std::fs::read_to_string(
        context
            .temp_dir
            .join("project/.fabro/workflows/spec/workflow.fabro"),
    )
    .expect("the generated spec workflow should exist");
    let graph = format!(
        r#"digraph GateSwitch {{
    start [shape=Mdiamond]
    exit  [shape=Msquare]
{inputs_ok}
{gate_policy}
    asked   [shape=parallelogram, script="echo asked"]
    skipped [shape=parallelogram, script="echo skipped"]

    start -> inputs_ok -> gate_policy
    gate_policy -> asked [condition="context.gate_spec=on"]
    gate_policy -> skipped
    asked -> exit
    skipped -> exit
}}
"#,
        inputs_ok = node(&spec, "inputs_ok"),
        gate_policy = node(&spec, "gate_policy"),
    );
    let path = context.temp_dir.join("gate_switch.fabro");
    std::fs::write(&path, graph).expect("the harness graph should be written");
    path
}

fn run(slug: &str, gate: &str) -> (TestContext, bool, Vec<String>) {
    let context = test_context!();
    let workflow = harness(&context);
    let output = context
        .run_cmd()
        .args(["--auto-approve", "--environment", "local"])
        .args([
            "-I",
            &format!("slug={slug}"),
            "-I",
            &format!("gate_spec={gate}"),
        ])
        .arg(workflow)
        .timeout(timeout_for("local"))
        .output()
        .expect("fabro run should start");
    let run_dir = find_run_dir(&context);
    let succeeded = read_conclusion(&run_dir)["status"].as_str() == Some("succeeded");
    assert_eq!(output.status.success(), succeeded);
    let nodes = completed_nodes(&run_dir);
    (context, succeeded, nodes)
}

#[fabro_macros::e2e_test()]
fn an_optional_gate_is_reached_when_its_input_is_on() {
    let (_context, succeeded, nodes) = run("demo", "on");
    assert!(succeeded);
    assert!(nodes.contains(&"asked".to_string()), "{nodes:?}");
    assert!(!nodes.contains(&"skipped".to_string()), "{nodes:?}");
}

#[fabro_macros::e2e_test()]
fn an_optional_gate_is_skipped_when_its_input_is_off() {
    let (_context, succeeded, nodes) = run("demo", "off");
    assert!(succeeded);
    assert!(nodes.contains(&"skipped".to_string()), "{nodes:?}");
    assert!(!nodes.contains(&"asked".to_string()), "{nodes:?}");
}

#[fabro_macros::e2e_test()]
fn a_gate_input_stays_data_in_the_shell() {
    let (context, succeeded, nodes) = run("demo", "on; touch PWNED; echo");
    assert!(succeeded);
    // Anything but exactly `on` leaves the gate off.
    assert!(nodes.contains(&"skipped".to_string()), "{nodes:?}");
    let planted = walk(&context.temp_dir)
        .chain(walk(&context.home_dir))
        .any(|path| path.file_name().is_some_and(|name| name == "PWNED"));
    assert!(!planted, "the input ran as shell");
}

#[fabro_macros::e2e_test()]
fn a_slug_that_is_not_a_plain_name_stops_the_run() {
    for slug in ["../etc", "a b", "x;touch PWNED", "UPPER"] {
        let (context, succeeded, nodes) = run(slug, "on");
        assert!(!succeeded, "slug `{slug}` was accepted");
        // The run got as far as the check, and no further.
        assert_eq!(nodes, vec!["start".to_string()], "slug `{slug}`");
        let planted = walk(&context.temp_dir)
            .any(|path| path.file_name().is_some_and(|name| name == "PWNED"));
        assert!(!planted, "slug `{slug}` ran as shell");
    }
}

fn walk(root: &std::path::Path) -> impl Iterator<Item = PathBuf> {
    let mut pending = vec![root.to_path_buf()];
    std::iter::from_fn(move || {
        let path = pending.pop()?;
        if path.is_dir() && !path.is_symlink() {
            if let Ok(entries) = std::fs::read_dir(&path) {
                pending.extend(entries.filter_map(Result::ok).map(|entry| entry.path()));
            }
        }
        Some(path)
    })
}
