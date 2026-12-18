//! `fabro exec` on an ACP agent (`--backend acp`, `--acp-command`, or
//! `[cli.exec.agent] backend = "acp"`).
//!
//! The agent is a child of this process, in the current directory, with
//! the user's environment: it owns its model, its login and its tools.
//! Fabro starts it, hands it the configured MCP servers, sends the prompt,
//! answers the permission requests it makes by `--permissions`, and prints
//! what the turn reports.
//!
//! Fabro does not run the agent's tools, so it cannot stop a tool the agent
//! runs without asking: the permission level holds only as far as the agent
//! asks. The session says so when it starts.

use std::io::{self, IsTerminal as _};
#[expect(
    clippy::disallowed_types,
    reason = "the approval prompt flushes stderr and reads one stdin line on a blocking task"
)]
use std::io::{BufRead as _, Write as _};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context as _, Result as AnyResult, bail};
use async_trait::async_trait;
use fabro_acp::{
    AcpCommand, AcpEvent, AcpSession, HostEnvironment, HostTransport, McpServer,
    PermissionDecision, PermissionPolicy, PermissionRequest, SessionConfig, StopReason,
    ToolCallStatus, ToolKind,
};
use fabro_types::settings::cli::CliExecAgentSettings;
use fabro_types::settings::run::{
    McpHttpProtocol, McpServerSettings, McpTransport, RunAgentSettings,
};
use fabro_types::{AgentBackend, PermissionLevel};
use fabro_util::terminal::Styles;
use pebble_coding_agent::{Error as AgentError, InterruptReason};
use serde_json::json;
use tokio::{signal, task, time};
use tokio_util::sync::CancellationToken;

use super::SessionError;
use crate::args::{AgentArgs, ExecOutputFormat};

/// How long an interrupted agent has to end its turn before it is stopped.
const CANCEL_GRACE: Duration = Duration::from_secs(5);

/// The flags that choose the backend and that only the API backend takes,
/// as the command line gave them (before settings defaults fill them in).
pub(super) struct ExplicitFlags {
    backend:     Option<AgentBackend>,
    acp_command: Option<String>,
    model:       bool,
    provider:    bool,
    skills_dir:  bool,
}

impl ExplicitFlags {
    pub(super) fn of(args: &AgentArgs) -> Self {
        Self {
            backend:     args.backend.map(AgentBackend::from),
            acp_command: args.acp_command.clone(),
            model:       args.model.is_some(),
            provider:    args.provider.is_some(),
            skills_dir:  args.skills_dir.is_some(),
        }
    }
}

/// The ACP agent `fabro exec` runs, or `None` for the API backend: the
/// flags first, then `[cli.exec.agent]`, then `[run.agent]`.
pub(super) fn select_agent(
    flags: &ExplicitFlags,
    cli: &CliExecAgentSettings,
    run: Option<&RunAgentSettings>,
) -> AnyResult<Option<AcpCommand>> {
    if flags.backend == Some(AgentBackend::Api) && flags.acp_command.is_some() {
        bail!("--acp-command starts an ACP agent; it cannot be used with --backend api");
    }
    let backend = flags
        .backend
        .or_else(|| flags.acp_command.as_ref().map(|_| AgentBackend::Acp))
        .or(cli.backend)
        .or_else(|| run.and_then(|run| run.backend))
        .unwrap_or_default();
    if backend != AgentBackend::Acp {
        return Ok(None);
    }
    let command = if let Some(line) = &flags.acp_command {
        AcpCommand::from_line(line).context("invalid --acp-command")?
    } else if let Some(acp) = &cli.acp {
        AcpCommand::from_settings(acp).context("invalid [cli.exec.agent.acp]")?
    } else if let Some(acp) = run.and_then(|run| run.acp.as_ref()) {
        AcpCommand::from_settings(acp).context("invalid [run.agent.acp]")?
    } else {
        bail!(
            "fabro exec on the ACP backend needs an agent: pass --acp-command \"<command>\" or set \
             [cli.exec.agent.acp] command"
        );
    };
    Ok(Some(command))
}

/// Refuse what only the API backend takes when the command line gave it.
pub(super) fn refuse_api_flags(flags: &ExplicitFlags, server_target: bool) -> AnyResult<()> {
    let refused = [
        (flags.model, "--model", "its model"),
        (flags.provider, "--provider", "its provider"),
        (flags.skills_dir, "--skills-dir", "its skills"),
        (server_target, "--server", "its model calls"),
    ];
    if let Some((_, flag, what)) = refused.iter().find(|(given, ..)| *given) {
        bail!("{flag} cannot be used on the ACP backend: the ACP agent owns {what}");
    }
    Ok(())
}

/// The kinds each permission level allows without asking.
fn allowed_at(level: PermissionLevel, kind: ToolKind) -> bool {
    let read = matches!(kind, ToolKind::Read | ToolKind::Search | ToolKind::Think);
    let write = matches!(kind, ToolKind::Edit | ToolKind::Delete | ToolKind::Move);
    match level {
        PermissionLevel::ReadOnly => read,
        PermissionLevel::ReadWrite => read || write,
        PermissionLevel::Full => true,
    }
}

/// The least permission level that allows `kind`.
fn required_level(kind: ToolKind) -> PermissionLevel {
    [PermissionLevel::ReadOnly, PermissionLevel::ReadWrite]
        .into_iter()
        .find(|level| allowed_at(*level, kind))
        .unwrap_or(PermissionLevel::Full)
}

/// `--permissions` as answers to the agent's permission requests: allowed
/// within the level; outside it, asked in the terminal when the session is
/// interactive and refused otherwise (as the API backend's approval does).
struct ExecPermissions {
    level:       Mutex<PermissionLevel>,
    interactive: bool,
}

impl ExecPermissions {
    fn level(&self) -> PermissionLevel {
        *self.level.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl PermissionPolicy for ExecPermissions {
    async fn decide(&self, request: &PermissionRequest) -> PermissionDecision {
        let current = self.level();
        if allowed_at(current, request.kind) {
            return PermissionDecision::AllowOnce;
        }
        if !self.interactive {
            return PermissionDecision::Reject;
        }
        let required = required_level(request.kind);
        let title = request
            .title
            .clone()
            .unwrap_or_else(|| request.kind.to_string());
        let kind = request.kind;
        let answer = task::spawn_blocking(move || ask(&title, kind, current, required))
            .await
            .unwrap_or(Answer::Deny);
        match answer {
            Answer::Allow => PermissionDecision::AllowOnce,
            Answer::AllowAlways => {
                let mut level = self.level.lock().unwrap_or_else(PoisonError::into_inner);
                *level = (*level).max(required);
                PermissionDecision::AllowOnce
            }
            Answer::Deny => PermissionDecision::Reject,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Allow,
    AllowAlways,
    Deny,
}

#[expect(
    clippy::print_stderr,
    clippy::disallowed_methods,
    reason = "the approval prompt asks on stderr and reads one line of stdin on a blocking task"
)]
fn ask(title: &str, kind: ToolKind, current: PermissionLevel, required: PermissionLevel) -> Answer {
    eprint!(
        "Allow the agent's {kind} tool \"{title}\"? Current permission: {current}.\n[y]es: this \
         call only / [n]o: deny this call\n[a]lways: {required} for the rest of this \
         session\nChoice: "
    );
    io::stderr().flush().ok();
    let mut input = String::new();
    if io::stdin().lock().read_line(&mut input).is_err() {
        return Answer::Deny;
    }
    parse_answer(&input)
}

fn parse_answer(input: &str) -> Answer {
    match input.trim().to_lowercase().as_str() {
        "y" | "yes" => Answer::Allow,
        "a" | "always" => Answer::AllowAlways,
        _ => Answer::Deny,
    }
}

/// The configured MCP servers in ACP's shape, and the names of those ACP
/// cannot carry (a server Fabro would start in a sandbox).
fn acp_mcp_servers(servers: &[McpServerSettings]) -> (Vec<McpServer>, Vec<String>) {
    let mut offered = Vec::new();
    let mut dropped = Vec::new();
    for server in servers {
        let pairs = |map: &std::collections::HashMap<String, String>| {
            let mut pairs: Vec<(String, String)> =
                map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            pairs.sort();
            pairs
        };
        match &server.transport {
            McpTransport::Stdio { command, env } => match command.split_first() {
                Some((program, args)) => offered.push(McpServer::Stdio {
                    name:    server.name.clone(),
                    command: program.clone(),
                    args:    args.to_vec(),
                    env:     pairs(env),
                }),
                None => dropped.push(server.name.clone()),
            },
            McpTransport::Http {
                protocol,
                url,
                headers,
            } => offered.push(match protocol {
                McpHttpProtocol::StreamableHttp => McpServer::Http {
                    name:    server.name.clone(),
                    url:     url.clone(),
                    headers: pairs(headers),
                },
                McpHttpProtocol::Sse => McpServer::Sse {
                    name:    server.name.clone(),
                    url:     url.clone(),
                    headers: pairs(headers),
                },
            }),
            McpTransport::Sandbox { .. } => dropped.push(server.name.clone()),
        }
    }
    (offered, dropped)
}

/// Run the prompt as one turn of a session with `command`.
#[expect(
    clippy::print_stderr,
    clippy::print_stdout,
    reason = "fabro exec reports progress on stderr and the answer or event stream on stdout"
)]
pub(super) async fn run(
    args: AgentArgs,
    command: AcpCommand,
    mcp_servers: &[McpServerSettings],
    styles: &'static Styles,
) -> AnyResult<()> {
    let json_output = args.output_format == Some(ExecOutputFormat::Json);
    let level = args.permission_level();
    #[expect(
        clippy::disallowed_methods,
        reason = "is_terminal() on stdin is a non-blocking fstat; no actual I/O performed"
    )]
    let interactive = io::stdin().is_terminal() && !args.auto_approve;
    let agent_name = command.display_name();
    eprintln!(
        "{}",
        styles
            .dim
            .apply_to(format!("Using ACP agent: {agent_name}"))
    );
    eprintln!(
        "{}",
        styles.dim.apply_to(format!(
            "The agent runs its own tools; Fabro answers only the permission requests it makes \
             (permissions: {level})."
        ))
    );

    let (servers, unsupported) = acp_mcp_servers(mcp_servers);
    for name in &unsupported {
        eprintln!(
            "{}",
            styles.dim.apply_to(format!(
                "[mcp] {name}: not offered to the ACP agent (it is started in a sandbox, which \
                 ACP cannot describe)"
            ))
        );
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let transport = HostTransport::new(cwd, HostEnvironment::Inherit);
    let mut config = SessionConfig::new(Arc::new(ExecPermissions {
        level: Mutex::new(level),
        interactive,
    }));
    config.mcp_servers = servers;
    let mut session = AcpSession::start(&transport, &command, config)
        .await
        .with_context(|| format!("failed to start the ACP agent `{agent_name}`"))?;
    for name in session.dropped_mcp_servers() {
        eprintln!(
            "{}",
            styles.dim.apply_to(format!(
                "[mcp] {name}: not offered; the agent does not take this transport"
            ))
        );
    }
    for (name, transport) in session.offered_mcp_servers() {
        eprintln!(
            "{}",
            styles.dim.apply_to(format!(
                "[mcp] {name}: offered to the agent over {transport}"
            ))
        );
    }
    // The model and reasoning effort the settings name for the agent. One
    // it does not offer does not stop the session: it runs on its own.
    for note in session
        .apply_defaults(
            command.model.as_deref(),
            command.reasoning_effort.as_deref(),
        )
        .await
    {
        eprintln!("{}", styles.dim.apply_to(format!("[agent] {note}")));
    }
    let model = session.info().current_model.clone();
    if let Some(model) = &model {
        let effort = session
            .info()
            .current_effort
            .as_ref()
            .map_or_else(String::new, |effort| {
                format!(" (reasoning effort: {effort})")
            });
        eprintln!(
            "{}",
            styles
                .dim
                .apply_to(format!("The agent runs on the model {model}{effort}"))
        );
    }
    if json_output {
        let mut started = json!({
            "backend": "acp",
            "agent": agent_name,
            "session_id": session.session_id(),
        });
        // The model the agent says its session is on, when it says.
        if let Some(model) = &model {
            started["model"] = json!(model);
        }
        println!("{started}");
    }

    let cancel = CancellationToken::new();
    let sigint = cancel.clone();
    tokio::spawn(async move {
        signal::ctrl_c().await.ok();
        sigint.cancel();
    });

    let outcome = drive(&mut session, &args, json_output, &cancel, styles).await;
    session.shutdown().await;
    let (stop_reason, answer) = outcome?;
    if stop_reason == StopReason::Cancelled {
        return Err(anyhow::Error::new(SessionError::Agent(
            AgentError::Interrupted(InterruptReason::Cancelled),
        )));
    }
    if stop_reason != StopReason::EndTurn {
        eprintln!(
            "{}",
            styles
                .dim
                .apply_to(format!("The agent ended its turn: {stop_reason}"))
        );
    }
    if !json_output {
        if let Some(answer) = answer.filter(|answer| !answer.is_empty()) {
            if answer.ends_with('\n') {
                print!("{answer}");
            } else {
                println!("{answer}");
            }
        }
    }
    Ok(())
}

/// Read the turn to its end; `Ok` with how it ended and the answer (the
/// agent's text after its last tool call).
#[expect(
    clippy::print_stderr,
    clippy::print_stdout,
    reason = "fabro exec reports progress on stderr and the event stream on stdout"
)]
async fn drive(
    session: &mut AcpSession,
    args: &AgentArgs,
    json_output: bool,
    cancel: &CancellationToken,
    styles: &'static Styles,
) -> AnyResult<(StopReason, Option<String>)> {
    let canceller = session.canceller();
    let mut turn = session
        .prompt(&args.prompt)
        .await
        .context("the ACP agent did not take the prompt")?;
    let mut answer = None;
    let mut cancel_sent = false;
    let grace = time::sleep(Duration::MAX);
    tokio::pin!(grace);
    loop {
        let next = tokio::select! {
            biased;
            () = cancel.cancelled(), if !cancel_sent => {
                cancel_sent = true;
                grace.as_mut().reset(time::Instant::now() + CANCEL_GRACE);
                let _ = canceller.cancel().await;
                continue;
            }
            () = &mut grace, if cancel_sent => return Ok((StopReason::Cancelled, answer)),
            next = turn.next() => next,
        };
        let Some(event) = next.context("the ACP agent's turn failed")? else {
            return Ok((StopReason::EndTurn, answer));
        };
        if json_output {
            println!("{}", serde_json::to_string(&event)?);
        }
        match event {
            AcpEvent::TurnEnded { stop_reason, usage } => {
                if !json_output {
                    if let Some(usage) = usage {
                        eprintln!(
                            "{}",
                            styles.dim.apply_to(format!(
                                "Tokens: {} in, {} out",
                                usage.input_tokens, usage.output_tokens
                            ))
                        );
                    }
                }
                return Ok((stop_reason, answer));
            }
            AcpEvent::AssistantMessage { text, .. } => answer = Some(text),
            AcpEvent::ToolCallStarted {
                title,
                kind,
                raw_input,
                ..
            } if !json_output => {
                // A tool call closes the text before it; the answer is what
                // comes after the last one.
                answer = None;
                eprintln!("{}", styles.dim.apply_to(format!("● {title} ({kind})")));
                if args.verbose {
                    if let Some(input) = raw_input {
                        eprintln!(
                            "{}",
                            serde_json::to_string_pretty(&input).unwrap_or_default()
                        );
                    }
                }
            }
            AcpEvent::ToolCallStarted { .. } => answer = None,
            AcpEvent::ToolCallFinished {
                title,
                status,
                output,
                ..
            } if !json_output => {
                if status == ToolCallStatus::Failed {
                    eprintln!("{}", styles.dim.apply_to(format!("  {title} failed")));
                }
                if args.verbose && !output.is_empty() {
                    eprintln!("{output}");
                }
            }
            AcpEvent::PermissionDecided {
                title,
                kind,
                decision: PermissionDecision::Reject,
                cancelled: false,
                ..
            } if !json_output => {
                eprintln!(
                    "{}",
                    styles.dim.apply_to(format!(
                        "  denied: {} ({kind})",
                        title.as_deref().unwrap_or("a tool")
                    ))
                );
            }
            AcpEvent::Plan { entries } if args.verbose && !json_output => {
                eprintln!(
                    "{}",
                    styles.dim.apply_to(format!(
                        "Plan: {}",
                        serde_json::to_string(&entries).unwrap_or_default()
                    ))
                );
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use fabro_types::settings::run::{AcpAgentSettings, AcpStdioConfig};

    use super::*;

    fn flags(backend: Option<AgentBackend>, acp_command: Option<&str>) -> ExplicitFlags {
        ExplicitFlags {
            backend,
            acp_command: acp_command.map(str::to_string),
            model: false,
            provider: false,
            skills_dir: false,
        }
    }

    fn acp(command: &str) -> AcpAgentSettings {
        AcpAgentSettings {
            command: Some(command.to_string()),
            ..AcpAgentSettings::default()
        }
    }

    #[test]
    fn the_flags_then_cli_exec_then_run_choose_the_agent() {
        let none = CliExecAgentSettings::default();
        assert!(
            select_agent(&flags(None, None), &none, None)
                .unwrap()
                .is_none()
        );

        // --acp-command alone implies the ACP backend.
        let command = select_agent(&flags(None, Some("agent --acp")), &none, None)
            .unwrap()
            .expect("an agent");
        assert_eq!(command.program, "agent");
        assert_eq!(command.args, ["--acp"]);

        let cli = CliExecAgentSettings {
            backend: Some(AgentBackend::Acp),
            acp: Some(acp("cli-agent")),
            ..CliExecAgentSettings::default()
        };
        let run = RunAgentSettings {
            backend: Some(AgentBackend::Acp),
            acp: Some(acp("run-agent")),
            ..RunAgentSettings::default()
        };
        let chosen = |flags: &ExplicitFlags, cli: &CliExecAgentSettings| {
            select_agent(flags, cli, Some(&run))
                .unwrap()
                .map(|command| command.program)
        };
        assert_eq!(
            chosen(&flags(None, None), &cli).as_deref(),
            Some("cli-agent")
        );
        assert_eq!(
            chosen(&flags(None, Some("flag-agent")), &cli).as_deref(),
            Some("flag-agent")
        );
        assert_eq!(
            chosen(&flags(None, None), &none).as_deref(),
            Some("run-agent")
        );
        // --backend api wins over every default.
        assert_eq!(chosen(&flags(Some(AgentBackend::Api), None), &cli), None);
        // A cli.exec backend of api wins over the run's acp.
        let cli_api = CliExecAgentSettings {
            backend: Some(AgentBackend::Api),
            ..CliExecAgentSettings::default()
        };
        assert_eq!(chosen(&flags(None, None), &cli_api), None);
        // cli.exec's agent with the run's backend.
        let cli_agent_only = CliExecAgentSettings {
            acp: Some(AcpAgentSettings {
                config: Some(Box::new(AcpStdioConfig {
                    command: "configured".into(),
                    args:    vec!["--acp".into()],
                    env:     std::collections::BTreeMap::new(),
                })),
                ..AcpAgentSettings::default()
            }),
            ..CliExecAgentSettings::default()
        };
        assert_eq!(
            chosen(&flags(None, None), &cli_agent_only).as_deref(),
            Some("configured")
        );
    }

    #[test]
    fn an_acp_backend_without_an_agent_or_with_a_contradiction_is_an_error() {
        let none = CliExecAgentSettings::default();
        let error =
            select_agent(&flags(Some(AgentBackend::Acp), None), &none, None).expect_err("no agent");
        assert!(error.to_string().contains("--acp-command"), "{error}");
        let error = select_agent(&flags(Some(AgentBackend::Api), Some("agent")), &none, None)
            .expect_err("contradiction");
        assert!(error.to_string().contains("--backend api"), "{error}");
        let error =
            select_agent(&flags(None, Some("'unbalanced")), &none, None).expect_err("bad line");
        assert!(format!("{error:#}").contains("--acp-command"), "{error:#}");
    }

    #[test]
    fn each_api_only_flag_is_refused_by_name() {
        let mut given = flags(Some(AgentBackend::Acp), None);
        assert!(refuse_api_flags(&given, false).is_ok());
        given.model = true;
        let error = refuse_api_flags(&given, false).unwrap_err().to_string();
        assert_eq!(
            error,
            "--model cannot be used on the ACP backend: the ACP agent owns its model"
        );
        given.model = false;
        given.provider = true;
        assert!(
            refuse_api_flags(&given, false)
                .unwrap_err()
                .to_string()
                .starts_with("--provider")
        );
        given.provider = false;
        given.skills_dir = true;
        assert!(
            refuse_api_flags(&given, false)
                .unwrap_err()
                .to_string()
                .starts_with("--skills-dir")
        );
        given.skills_dir = false;
        assert!(
            refuse_api_flags(&given, true)
                .unwrap_err()
                .to_string()
                .starts_with("--server")
        );
    }

    #[test]
    fn each_level_allows_its_kinds() {
        use ToolKind::{
            Delete, Edit, Execute, Fetch, Move, Other, Read, Search, SwitchMode, Think,
        };
        let all = [
            Read, Search, Think, Edit, Delete, Move, Execute, Fetch, SwitchMode, Other,
        ];
        let allowed = |level| {
            all.iter()
                .copied()
                .filter(|kind| allowed_at(level, *kind))
                .collect::<Vec<_>>()
        };
        assert_eq!(allowed(PermissionLevel::ReadOnly), [Read, Search, Think]);
        assert_eq!(allowed(PermissionLevel::ReadWrite), [
            Read, Search, Think, Edit, Delete, Move
        ]);
        assert_eq!(allowed(PermissionLevel::Full), all);
        assert_eq!(required_level(Edit), PermissionLevel::ReadWrite);
        assert_eq!(required_level(Execute), PermissionLevel::Full);
    }

    #[tokio::test]
    async fn outside_its_level_a_non_interactive_session_rejects() {
        let policy = ExecPermissions {
            level:       Mutex::new(PermissionLevel::ReadOnly),
            interactive: false,
        };
        let request = |kind| PermissionRequest {
            tool_call_id: Some("c".into()),
            title: Some("t".into()),
            kind,
            raw_input: None,
            options: Vec::new(),
            meta: None,
        };
        assert_eq!(
            policy.decide(&request(ToolKind::Read)).await,
            PermissionDecision::AllowOnce
        );
        assert_eq!(
            policy.decide(&request(ToolKind::Edit)).await,
            PermissionDecision::Reject
        );
        assert_eq!(parse_answer("A\n"), Answer::AllowAlways);
        assert_eq!(parse_answer("yes"), Answer::Allow);
        assert_eq!(parse_answer(""), Answer::Deny);
    }

    #[test]
    fn mcp_servers_map_to_acp_and_sandbox_servers_are_dropped() {
        let servers = vec![
            McpServerSettings {
                name: "local".into(),
                transport: McpTransport::Stdio {
                    command: vec!["mcp-local".into(), "--ro".into()],
                    env:     HashMap::from([("K".into(), "v".into())]),
                },
                ..McpServerSettings::default()
            },
            McpServerSettings {
                name: "remote".into(),
                transport: McpTransport::Http {
                    protocol: McpHttpProtocol::Sse,
                    url:      "https://mcp.example.invalid/sse".into(),
                    headers:  HashMap::new(),
                },
                ..McpServerSettings::default()
            },
            McpServerSettings {
                name: "boxed".into(),
                transport: McpTransport::Sandbox {
                    protocol: McpHttpProtocol::StreamableHttp,
                    command:  vec!["srv".into()],
                    port:     3000,
                    env:      HashMap::new(),
                },
                ..McpServerSettings::default()
            },
        ];
        let (offered, dropped) = acp_mcp_servers(&servers);
        assert_eq!(offered, [
            McpServer::Stdio {
                name:    "local".into(),
                command: "mcp-local".into(),
                args:    vec!["--ro".into()],
                env:     vec![("K".into(), "v".into())],
            },
            McpServer::Sse {
                name:    "remote".into(),
                url:     "https://mcp.example.invalid/sse".into(),
                headers: vec![],
            },
        ]);
        assert_eq!(dropped, ["boxed"]);
    }
}
