//! `fabro exec` on the ACP backend, against the scripted ACP agent.
#![expect(
    clippy::disallowed_methods,
    reason = "Integration tests drive the CLI process and read its output synchronously."
)]

use std::process::{Output, Stdio};
use std::time::{Duration, Instant};

use fabro_acp::test_support::{ScriptedAcpAgent, Step};
use fabro_test::{fabro_snapshot, test_context};
use serde_json::Value;

fn agent_line(agent: &ScriptedAcpAgent) -> String {
    let command = agent.command();
    std::iter::once(command.program.as_str())
        .chain(command.args.iter().map(String::as_str))
        .map(|word| {
            shlex::try_quote(word)
                .expect("the word quotes")
                .into_owned()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr is UTF-8")
}

#[test]
fn text_mode_prints_progress_on_stderr_and_the_answer_on_stdout() {
    let context = test_context!();
    let agent = ScriptedAcpAgent::new().turn(vec![
        Step::chunk("Let me look."),
        Step::tool("read-1", "read", "fn main() {}"),
        Step::chunk("The answer"),
        Step::chunk(" is 42."),
        Step::Usage(serde_json::json!({ "inputTokens": 7, "outputTokens": 3 })),
    ]);
    let output = context
        .exec_cmd()
        .args(["--acp-command", &agent_line(&agent), "What is it?"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "The answer is 42.\n");
    let progress = stderr(&output);
    assert!(progress.contains("Using ACP agent: python3"), "{progress}");
    assert!(
        progress.contains(
            "Fabro answers only the permission requests it makes (permissions: read-write)"
        ),
        "{progress}"
    );
    assert!(progress.contains("● read tool (read)"), "{progress}");
    assert!(progress.contains("Tokens: 7 in, 3 out"), "{progress}");
    assert!(
        !progress.contains("fn main"),
        "output only under --verbose: {progress}"
    );
    assert_eq!(agent.prompts(), ["What is it?"]);
    let cwd = std::fs::canonicalize(agent.cwd().expect("cwd")).unwrap();
    assert_eq!(cwd, std::fs::canonicalize(&context.temp_dir).unwrap());

    let verbose = context
        .exec_cmd()
        .args(["--verbose", "--acp-command", &agent_line(&agent), "Again"])
        .output()
        .unwrap();
    assert!(verbose.status.success(), "{}", stderr(&verbose));
    assert!(
        stderr(&verbose).contains("fn main() {}"),
        "{}",
        stderr(&verbose)
    );
}

#[test]
fn json_mode_writes_a_session_line_then_one_line_per_event() {
    let context = test_context!();
    let agent = ScriptedAcpAgent::new().turn(vec![
        Step::tool("read-1", "read", "contents"),
        Step::chunk("done"),
    ]);
    let output = context
        .exec_cmd()
        .args([
            "--output-format",
            "json",
            "--acp-command",
            &agent_line(&agent),
            "Go",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    let lines: Vec<Value> = stdout(&output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines[0]["backend"], "acp");
    assert!(lines[0]["session_id"].is_string(), "{}", lines[0]);
    let types: Vec<&str> = lines[1..]
        .iter()
        .map(|line| line["type"].as_str().unwrap())
        .collect();
    assert_eq!(types, [
        "tool_call_started",
        "tool_call_finished",
        "text_delta",
        "assistant_message",
        "turn_ended",
    ]);
    assert_eq!(lines.last().unwrap()["stop_reason"], "end_turn");
}

#[test]
fn permissions_answer_by_tool_kind() {
    let context = test_context!();
    let turn = vec![
        Step::ask("c-read", "read"),
        Step::ask("c-edit", "edit"),
        Step::ask("c-exec", "execute"),
        Step::chunk("ok"),
    ];
    let answers = |level: &str| {
        let agent = ScriptedAcpAgent::new().turn(turn.clone());
        let output = context
            .exec_cmd()
            .args([
                "--permissions",
                level,
                "--auto-approve",
                "--acp-command",
                &agent_line(&agent),
                "Go",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", stderr(&output));
        let answers: Vec<String> = agent
            .permission_answers()
            .iter()
            .map(|answer| answer["outcome"]["optionId"].as_str().unwrap().to_string())
            .collect();
        (answers, stderr(&output))
    };
    let (read_only, progress) = answers("read-only");
    assert_eq!(read_only, ["once", "reject", "reject"]);
    assert!(
        progress.contains("denied: edit something (edit)"),
        "{progress}"
    );
    assert_eq!(answers("read-write").0, ["once", "once", "reject"]);
    assert_eq!(answers("full").0, ["once", "once", "once"]);
}

#[test]
fn an_acp_agent_refuses_the_api_only_flags() {
    let context = test_context!();
    let mut cmd = context.exec_cmd();
    cmd.args(["--acp-command", "agent --acp", "--model", "gpt-5.4", "Go"]);
    fabro_snapshot!(context.filters(), cmd, @"
    success: false
    exit_code: 1
    ----- stdout -----
    ----- stderr -----
      × --model cannot be used on the ACP backend: the ACP agent owns its model
    ");

    let mut cmd = context.exec_cmd();
    cmd.args([
        "--backend",
        "acp",
        "--skills-dir",
        "skills",
        "--acp-command",
        "agent",
        "Go",
    ]);
    fabro_snapshot!(context.filters(), cmd, @"
    success: false
    exit_code: 1
    ----- stdout -----
    ----- stderr -----
      × --skills-dir cannot be used on the ACP backend: the ACP agent owns its skills
    ");

    let mut cmd = context.exec_cmd();
    cmd.args(["--backend", "acp", "Go"]);
    fabro_snapshot!(context.filters(), cmd, @"
    success: false
    exit_code: 1
    ----- stdout -----
    ----- stderr -----
      × fabro exec on the ACP backend needs an agent: pass --acp-command \"<command>\" or set [cli.exec.agent.acp] command
    ");

    let mut cmd = context.exec_cmd();
    cmd.args(["--backend", "api", "--acp-command", "agent", "Go"]);
    fabro_snapshot!(context.filters(), cmd, @"
    success: false
    exit_code: 1
    ----- stdout -----
    ----- stderr -----
      × --acp-command starts an ACP agent; it cannot be used with --backend api
    ");
}

#[test]
fn settings_choose_the_agent_and_a_model_default_is_ignored_with_a_notice() {
    let context = test_context!();
    let agent = ScriptedAcpAgent::new().reply("from settings");
    let line = toml::Value::String(agent_line(&agent)).to_string();
    context.write_home(
        ".fabro/settings.toml",
        format!(
            "_version = 1\n\n[cli.exec.model]\nprovider = \"openai\"\nname = \"gpt-4.1-mini\"\n\n[cli.exec.agent]\nbackend = \"acp\"\n\n[cli.exec.agent.acp]\ncommand = {line}\n"
        ),
    );
    let output = context.exec_cmd().arg("Hi").output().unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "from settings\n");
    assert!(
        stderr(&output).contains("Ignoring [cli.exec.model]: the ACP agent picks its own model."),
        "{}",
        stderr(&output)
    );

    // --backend api keeps the session on the API, past the settings.
    let output = context
        .exec_cmd()
        .args(["--backend", "api", "Hi"])
        .output()
        .unwrap();
    assert!(
        !stderr(&output).contains("Using ACP agent"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_missing_agent_fails_naming_it() {
    let context = test_context!();
    let output = context
        .exec_cmd()
        .args(["--acp-command", "fabro-test-no-such-acp-agent", "Hi"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("failed to start the ACP agent `fabro-test-no-such-acp-agent`"),
        "{}",
        stderr(&output)
    );
}

#[cfg(unix)]
#[test]
fn ctrl_c_cancels_the_turn_and_exits_as_the_api_backend_does() {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    let context = test_context!();
    let agent = ScriptedAcpAgent::new().turn(vec![Step::chunk("working"), Step::WaitCancel]);
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_fabro"));
    fabro_test::apply_test_isolation(&mut cmd, &context.home_dir);
    cmd.current_dir(&context.temp_dir)
        .args([
            "exec",
            "--acp-command",
            &agent_line(&agent),
            "Take your time",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = cmd.spawn().unwrap();
    let started = Instant::now();
    while agent.prompts().is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the agent got no prompt"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    kill(
        Pid::from_raw(i32::try_from(child.id()).unwrap()),
        Signal::SIGINT,
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("interrupted: cancelled"),
        "{}",
        stderr(&output)
    );
    assert_eq!(agent.requests("session/cancel").len(), 1);
    assert_eq!(stdout(&output), "");
}
