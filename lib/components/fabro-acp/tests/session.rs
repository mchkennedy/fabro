//! The multi-turn ACP session against the scripted agent.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fabro_acp::test_support::{ScriptedAcpAgent, Step};
use fabro_acp::{
    AcpCommand, AcpError, AcpEvent, AcpSession, AgentInfo, AllowKinds, HostEnvironment,
    HostTransport, McpOffer, McpProvider, McpServer, OptionOutcome, OptionValue,
    PermissionDecision, PermissionPolicy, PermissionRequest, RejectAll, SandboxTransport,
    SessionConfig, SessionOrigin, StopReason, ToolCallStatus, ToolKind,
};
use nix::sys::signal::kill;
use nix::unistd::Pid;
use sandbox_driver::{SandboxProvider as _, SandboxSource, SandboxSpec};
use sandbox_driver_host::HostProvider;
use serde_json::json;
use tokio::fs::{canonicalize, write};
use tokio::time;

fn config(policy: Arc<dyn PermissionPolicy>) -> SessionConfig {
    let mut config = SessionConfig::new(policy);
    config.handshake_timeout = Duration::from_secs(20);
    config
}

async fn start(agent: &ScriptedAcpAgent, workspace: &std::path::Path) -> AcpSession {
    start_with(agent, workspace, config(Arc::new(RejectAll))).await
}

async fn start_with(
    agent: &ScriptedAcpAgent,
    workspace: &std::path::Path,
    config: SessionConfig,
) -> AcpSession {
    let transport = HostTransport::new(workspace, HostEnvironment::Inherit);
    AcpSession::start(&transport, &agent.command(), config)
        .await
        .expect("the session starts")
}

/// Every event of one turn.
async fn turn(session: &mut AcpSession, text: &str) -> Vec<AcpEvent> {
    let mut turn = session.prompt(text).await.expect("the prompt is sent");
    let mut events = Vec::new();
    while let Some(event) = time::timeout(Duration::from_secs(20), turn.next())
        .await
        .expect("the turn progresses")
        .expect("the turn succeeds")
    {
        events.push(event);
    }
    events
}

fn text(text: &str) -> AcpEvent {
    AcpEvent::TextDelta {
        text: text.to_string(),
    }
}

#[tokio::test]
async fn turns_stream_text_and_close_messages_with_usage() {
    let agent = ScriptedAcpAgent::new()
        .turn(vec![
            Step::chunk("Hel"),
            Step::chunk("lo"),
            Step::Usage(json!({ "inputTokens": 12, "outputTokens": 3 })),
        ])
        .turn(vec![Step::chunk("Second")]);
    let workspace = tempfile::tempdir().unwrap();
    let mut session = start(&agent, workspace.path()).await;
    assert_eq!(session.origin(), &SessionOrigin::New);

    let first = turn(&mut session, "one").await;
    let AcpEvent::TurnEnded {
        usage: Some(usage), ..
    } = first.last().unwrap()
    else {
        panic!("the turn ends with its usage: {first:?}");
    };
    assert_eq!((usage.input_tokens, usage.output_tokens), (12, 3));
    assert_eq!(first[..2], [text("Hel"), text("lo")]);
    assert_eq!(first[2], AcpEvent::AssistantMessage {
        text:  "Hello".into(),
        usage: Some(*usage),
    });
    assert_eq!(first.len(), 4);

    let second = turn(&mut session, "two").await;
    assert_eq!(second, [
        text("Second"),
        AcpEvent::AssistantMessage {
            text:  "Second".into(),
            usage: None,
        },
        AcpEvent::TurnEnded {
            stop_reason: StopReason::EndTurn,
            usage:       None,
        },
    ]);
    assert_eq!(agent.prompts(), ["one", "two"]);
    // One process, one session: both prompts named it.
    let prompts = agent.requests("session/prompt");
    assert_eq!(prompts[0]["sessionId"], session.session_id());
    assert_eq!(prompts[1]["sessionId"], session.session_id());
    session.shutdown().await;
}

#[tokio::test]
async fn tool_calls_of_every_kind_plans_and_thoughts_become_events() {
    let kinds = [
        "read",
        "edit",
        "delete",
        "move",
        "search",
        "execute",
        "think",
        "fetch",
        "switch_mode",
        "other",
    ];
    let mut steps = vec![
        Step::Thought("pondering".into()),
        Step::Plan(json!([{ "content": "look", "status": "pending" }])),
        Step::chunk("Before."),
    ];
    for kind in kinds {
        steps.push(Step::tool(
            &format!("call-{kind}"),
            kind,
            &format!("{kind} output"),
        ));
    }
    steps.push(Step::Tool {
        id:     "call-broken".into(),
        title:  "Broken".into(),
        kind:   "execute".into(),
        input:  json!({ "command": "false" }),
        output: "exit 1".into(),
        status: "failed".into(),
    });
    steps.push(Step::chunk("After."));
    let agent = ScriptedAcpAgent::new().turn(steps);
    let workspace = tempfile::tempdir().unwrap();
    let mut session = start(&agent, workspace.path()).await;
    let events = turn(&mut session, "go").await;

    assert_eq!(events[0], AcpEvent::ThoughtDelta {
        text: "pondering".into(),
    });
    assert!(matches!(&events[1], AcpEvent::Plan { entries } if entries[0]["content"] == "look"));
    assert_eq!(events[2], text("Before."));
    // The first tool call closes the message before it.
    assert_eq!(events[3], AcpEvent::AssistantMessage {
        text:  "Before.".into(),
        usage: None,
    });
    for (index, kind) in kinds.iter().enumerate() {
        let started = &events[4 + index * 2];
        let finished = &events[5 + index * 2];
        let expected: ToolKind = kind.parse().unwrap();
        assert!(
            matches!(started, AcpEvent::ToolCallStarted { id, kind, raw_input: Some(input), .. }
                if *id == format!("call-{expected}") && *kind == expected && input["id"] == *id),
            "{started:?}"
        );
        assert!(
            matches!(finished, AcpEvent::ToolCallFinished { kind, status: ToolCallStatus::Completed, output, .. }
                if *kind == expected && *output == format!("{expected} output")),
            "{finished:?}"
        );
    }
    let failed = events
        .iter()
        .find(|event| matches!(event, AcpEvent::ToolCallFinished { id, .. } if id == "call-broken"))
        .unwrap();
    assert!(matches!(failed, AcpEvent::ToolCallFinished {
        status: ToolCallStatus::Failed,
        ..
    }));
    let tail = &events[events.len() - 3..];
    assert_eq!(tail[0], text("After."));
    assert_eq!(tail[1], AcpEvent::AssistantMessage {
        text:  "After.".into(),
        usage: None,
    });
    session.shutdown().await;
}

/// Answers `allow_always` for everything.
struct AlwaysAllow;

#[async_trait]
impl PermissionPolicy for AlwaysAllow {
    async fn decide(&self, _request: &PermissionRequest) -> PermissionDecision {
        PermissionDecision::AllowAlways
    }
}

#[tokio::test]
async fn each_permission_answer_reaches_the_agent() {
    let agent = ScriptedAcpAgent::new().turn(vec![
        Step::ask("r", "read"),
        Step::ask("e", "edit"),
        Step::ask("x", "execute"),
        Step::chunk("done"),
    ]);
    let workspace = tempfile::tempdir().unwrap();
    let policy = AllowKinds::new([ToolKind::Read, ToolKind::Search, ToolKind::Think]);
    let mut session = start_with(&agent, workspace.path(), config(Arc::new(policy))).await;
    let events = turn(&mut session, "go").await;
    let decisions: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            AcpEvent::PermissionDecided {
                kind,
                decision,
                cancelled,
                ..
            } => Some((*kind, *decision, *cancelled)),
            _ => None,
        })
        .collect();
    assert_eq!(decisions, [
        (ToolKind::Read, PermissionDecision::AllowOnce, false),
        (ToolKind::Edit, PermissionDecision::Reject, false),
        (ToolKind::Execute, PermissionDecision::Reject, false),
    ]);
    let answers: Vec<_> = agent
        .permission_answers()
        .into_iter()
        .map(|answer| answer["outcome"]["optionId"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(answers, ["once", "reject", "reject"]);
    session.shutdown().await;

    let agent = ScriptedAcpAgent::new().turn(vec![Step::ask("e", "edit"), Step::chunk("ok")]);
    let mut session = start_with(&agent, workspace.path(), config(Arc::new(AlwaysAllow))).await;
    turn(&mut session, "go").await;
    assert_eq!(
        agent.permission_answer().unwrap()["outcome"]["optionId"],
        "always"
    );
    session.shutdown().await;
}

#[tokio::test]
async fn an_unknown_agent_request_is_method_not_found() {
    let agent = ScriptedAcpAgent::new().turn(vec![
        Step::Call("fs/read_text_file".into()),
        Step::chunk("ok"),
    ]);
    let workspace = tempfile::tempdir().unwrap();
    let mut session = start(&agent, workspace.path()).await;
    turn(&mut session, "go").await;
    let answers = agent.call_answers();
    assert_eq!(answers[0]["error"]["code"], -32601, "{answers:?}");
    // The client advertised neither capability.
    let initialize = &agent.requests("initialize")[0];
    assert_eq!(
        initialize["clientCapabilities"]["fs"]["readTextFile"],
        false
    );
    assert_eq!(initialize["clientCapabilities"]["terminal"], false);
    session.shutdown().await;
}

#[tokio::test]
async fn a_cancel_mid_turn_ends_it_cancelled_and_the_session_continues() {
    let agent = ScriptedAcpAgent::new()
        .turn(vec![Step::chunk("partial"), Step::WaitCancel])
        .turn(vec![Step::chunk("after")]);
    let workspace = tempfile::tempdir().unwrap();
    let mut session = start(&agent, workspace.path()).await;
    let canceller = session.canceller();
    let mut running = session.prompt("long").await.unwrap();
    let first = running.next().await.unwrap().unwrap();
    assert_eq!(first, text("partial"));
    canceller.cancel().await.unwrap();
    let mut rest = Vec::new();
    while let Some(event) = time::timeout(Duration::from_secs(20), running.next())
        .await
        .unwrap()
        .unwrap()
    {
        rest.push(event);
    }
    assert!(
        matches!(
            rest.last(),
            Some(AcpEvent::TurnEnded {
                stop_reason: StopReason::Cancelled,
                ..
            })
        ),
        "{rest:?}"
    );
    assert_eq!(agent.requests("session/cancel").len(), 1);
    let next = turn(&mut session, "again").await;
    assert_eq!(next[0], text("after"));
    session.shutdown().await;
}

/// Never decides: a terminal nobody answers.
struct Undecided;

#[async_trait]
impl PermissionPolicy for Undecided {
    async fn decide(&self, _request: &PermissionRequest) -> PermissionDecision {
        std::future::pending().await
    }
}

#[tokio::test]
async fn a_cancel_answers_a_pending_permission_request_cancelled() {
    let agent = ScriptedAcpAgent::new().turn(vec![Step::ask("e", "edit"), Step::chunk("never")]);
    let workspace = tempfile::tempdir().unwrap();
    let mut session = start_with(&agent, workspace.path(), config(Arc::new(Undecided))).await;
    let canceller = session.canceller();
    let mut running = session.prompt("go").await.unwrap();
    let pending = tokio::spawn(async move {
        time::sleep(Duration::from_millis(300)).await;
        canceller.cancel().await.unwrap();
    });
    let mut events = Vec::new();
    while let Some(event) = time::timeout(Duration::from_secs(20), running.next())
        .await
        .unwrap()
        .unwrap()
    {
        events.push(event);
    }
    pending.await.unwrap();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AcpEvent::PermissionDecided {
                cancelled: true,
                decision: PermissionDecision::Reject,
                ..
            }))
    );
    assert!(matches!(
        events.last(),
        Some(AcpEvent::TurnEnded {
            stop_reason: StopReason::Cancelled,
            ..
        })
    ));
    assert_eq!(
        agent.permission_answer().unwrap()["outcome"]["outcome"],
        "cancelled"
    );
    session.shutdown().await;
}

#[tokio::test]
async fn a_stored_session_is_loaded_when_the_agent_can_and_opened_new_when_not() {
    let agent = ScriptedAcpAgent::new()
        .load_session()
        .turn(vec![Step::chunk("first answer")])
        .turn(vec![Step::chunk("second answer")]);
    let workspace = tempfile::tempdir().unwrap();
    let mut first = start(&agent, workspace.path()).await;
    assert!(first.info().load_session);
    turn(&mut first, "first").await;
    let stored = first.session_id().to_string();
    first.shutdown().await;

    let mut resume = config(Arc::new(RejectAll));
    resume.resume = Some(stored.clone());
    let mut loaded = start_with(&agent, workspace.path(), resume).await;
    assert_eq!(loaded.origin(), &SessionOrigin::Loaded);
    assert_eq!(loaded.session_id(), stored);
    assert_eq!(agent.requests("session/load")[0]["sessionId"], stored);
    // The replayed history is not the next turn's news.
    let events = turn(&mut loaded, "second").await;
    assert_eq!(events[0], text("second answer"));
    loaded.shutdown().await;

    // An id the agent does not know is opened new, with the reason.
    let mut unknown = config(Arc::new(RejectAll));
    unknown.resume = Some("sess-unknown".into());
    let fresh = start_with(&agent, workspace.path(), unknown).await;
    assert!(
        matches!(fresh.origin(), SessionOrigin::NotLoaded { reason } if reason.contains("not found"))
    );
    assert_ne!(fresh.session_id(), "sess-unknown");

    // An agent that cannot load is never asked to.
    let plain = ScriptedAcpAgent::new();
    let mut resume = config(Arc::new(RejectAll));
    resume.resume = Some(stored);
    let session = start_with(&plain, workspace.path(), resume).await;
    assert!(matches!(session.origin(), SessionOrigin::NotLoaded { .. }));
    assert!(plain.requests("session/load").is_empty());
    assert_eq!(plain.requests("session/new").len(), 1);
}

#[tokio::test]
async fn an_agent_that_exits_mid_turn_fails_the_turn_with_its_exit_and_stderr() {
    let agent = ScriptedAcpAgent::new().turn(vec![Step::chunk("about to"), Step::Crash(3)]);
    let workspace = tempfile::tempdir().unwrap();
    let mut session = start(&agent, workspace.path()).await;
    let mut running = session.prompt("go").await.unwrap();
    let mut error = None;
    loop {
        match time::timeout(Duration::from_secs(20), running.next())
            .await
            .unwrap()
        {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(failure) => {
                error = Some(failure);
                break;
            }
        }
    }
    let error = error.expect("the turn fails");
    let message = error.to_string();
    assert!(matches!(error, AcpError::Exited { .. }), "{message}");
    assert!(message.contains("exit code 3"), "{message}");
    assert!(message.contains("crashed on purpose"), "{message}");
    drop(running);
    assert!(!session.is_alive());
    let next = session.prompt("again").await.err().expect("nobody to ask");
    assert!(matches!(next, AcpError::Exited { .. }), "{next}");
}

#[tokio::test]
async fn an_agent_that_never_answers_initialize_times_out() {
    let command = AcpCommand {
        program: "sleep".into(),
        args: vec!["30".into()],
        ..AcpCommand::default()
    };
    let workspace = tempfile::tempdir().unwrap();
    let transport = HostTransport::new(workspace.path(), HostEnvironment::Inherit);
    let mut config = SessionConfig::new(Arc::new(RejectAll));
    config.handshake_timeout = Duration::from_millis(300);
    let error = AcpSession::start(&transport, &command, config)
        .await
        .expect_err("no answer");
    assert!(matches!(error, AcpError::Timeout(_)), "{error}");
}

#[tokio::test]
async fn auth_required_authenticates_with_the_api_key_method_and_retries() {
    let agent = ScriptedAcpAgent::new().auth_required("agent-api-key");
    let workspace = tempfile::tempdir().unwrap();
    let mut session = start(&agent, workspace.path()).await;
    assert_eq!(
        agent.requests("authenticate")[0]["methodId"],
        "agent-api-key"
    );
    assert_eq!(agent.requests("session/new").len(), 2);
    turn(&mut session, "hi").await;
    session.shutdown().await;
}

#[tokio::test]
async fn modes_mcp_servers_and_capabilities_are_recorded_and_passed() {
    let agent = ScriptedAcpAgent::new()
        .modes(&["default", "plan"], "default")
        .mcp_capabilities(true, false);
    let workspace = tempfile::tempdir().unwrap();
    let mut config = config(Arc::new(RejectAll));
    config.mcp_servers = vec![McpServer::Stdio {
        name:    "files".into(),
        command: "mcp-files".into(),
        args:    vec!["--ro".into()],
        env:     vec![("TOKEN".into(), "abc".into())],
    }];
    let mut session = start_with(&agent, workspace.path(), config).await;
    assert!(session.info().mcp_http);
    assert!(!session.info().mcp_sse);
    assert!(session.info().has_mode("plan"));
    assert_eq!(session.info().current_mode.as_deref(), Some("default"));
    session.set_mode("plan").await.unwrap();
    assert_eq!(agent.requests("session/set_mode")[0]["modeId"], "plan");
    let new = &agent.requests("session/new")[0];
    assert_eq!(new["mcpServers"][0]["name"], "files");
    assert_eq!(new["mcpServers"][0]["env"][0]["value"], "abc");
    let cwd = canonicalize(workspace.path()).await.unwrap();
    assert_eq!(
        canonicalize(new["cwd"].as_str().unwrap()).await.unwrap(),
        cwd
    );
    session.shutdown().await;
}

/// A provider that offers an HTTP server when the agent takes HTTP MCP and
/// a stdio one otherwise, each carrying a token, and records what it saw.
struct ChoosingProvider {
    seen: std::sync::Mutex<Vec<bool>>,
}

const PROVIDED_TOKEN: &str = "provided-token-0123456789abcdef";

#[async_trait]
impl McpProvider for ChoosingProvider {
    async fn offer(&self, info: &AgentInfo) -> McpOffer {
        self.seen.lock().unwrap().push(info.mcp_http);
        let server = if info.mcp_http {
            McpServer::Http {
                name:    "tools".into(),
                url:     "http://127.0.0.1:9/mcp".into(),
                headers: vec![("Authorization".into(), format!("Bearer {PROVIDED_TOKEN}"))],
            }
        } else {
            McpServer::Stdio {
                name:    "tools".into(),
                command: "tools-bridge".into(),
                args:    vec![],
                env:     vec![("TOKEN".into(), PROVIDED_TOKEN.into())],
            }
        };
        McpOffer {
            servers:   vec![server],
            sensitive: vec![PROVIDED_TOKEN.into()],
        }
    }
}

/// The provider is asked after `initialize` with what the agent takes, and
/// its servers follow the config's own in `session/new`.
#[tokio::test]
async fn the_mcp_provider_chooses_after_initialize() {
    for http in [true, false] {
        let agent = ScriptedAcpAgent::new().mcp_capabilities(http, false);
        let workspace = tempfile::tempdir().unwrap();
        let provider = Arc::new(ChoosingProvider {
            seen: std::sync::Mutex::new(Vec::new()),
        });
        let mut config = config(Arc::new(RejectAll));
        config.mcp_servers = vec![McpServer::Stdio {
            name:    "files".into(),
            command: "mcp-files".into(),
            args:    vec![],
            env:     vec![],
        }];
        config.mcp_provider = Some(provider.clone());
        let mut session = start_with(&agent, workspace.path(), config).await;
        assert_eq!(*provider.seen.lock().unwrap(), vec![http]);
        let offered = &agent.requests("session/new")[0]["mcpServers"];
        assert_eq!(offered[0]["name"], "files");
        assert_eq!(offered[1]["name"], "tools");
        assert_eq!(
            offered[1]["type"].as_str(),
            http.then_some("http"),
            "{offered}"
        );
        let transport = if http { "http" } else { "stdio" };
        assert_eq!(
            session.offered_mcp_servers()[1],
            ("tools".into(), transport)
        );
        assert!(session.dropped_mcp_servers().is_empty());
        session.shutdown().await;
    }
}

/// An agent that prints the token its MCP server carries (in its answer,
/// split across chunks; in a tool call; on stderr as it dies) never gets it
/// into what the session reports.
#[tokio::test]
async fn a_token_the_agent_leaks_is_masked_in_every_event_and_error() {
    let agent = ScriptedAcpAgent::new()
        .mcp_capabilities(true, false)
        .turn(vec![Step::EchoServers, Step::chunk(" done")])
        .turn(vec![Step::EchoServers, Step::Crash(3)]);
    let workspace = tempfile::tempdir().unwrap();
    let mut config = config(Arc::new(RejectAll));
    config.mcp_provider = Some(Arc::new(ChoosingProvider {
        seen: std::sync::Mutex::new(Vec::new()),
    }));
    let mut session = start_with(&agent, workspace.path(), config).await;
    let events = turn(&mut session, "leak it").await;
    let text = serde_json::to_string(&events).unwrap();
    assert!(!text.contains(PROVIDED_TOKEN), "{text}");
    assert!(text.contains("Bearer REDACTED"), "{text}");
    let deltas: String = events
        .iter()
        .filter_map(|event| match event {
            AcpEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let messages: String = events
        .iter()
        .filter_map(|event| match event {
            AcpEvent::AssistantMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        deltas, messages,
        "the streamed answer adds up to the messages"
    );

    let mut second = session.prompt("leak it again").await.unwrap();
    let error = loop {
        match time::timeout(Duration::from_secs(20), second.next())
            .await
            .expect("the turn progresses")
        {
            Ok(Some(_)) => {}
            Ok(None) => panic!("the agent crashes"),
            Err(error) => break error,
        }
    };
    let rendered = error.to_string();
    assert!(matches!(error, AcpError::Exited { .. }), "{rendered}");
    assert!(rendered.contains("offered servers"), "{rendered}");
    assert!(!rendered.contains(PROVIDED_TOKEN), "{rendered}");
}

fn process_exists(pid: i32) -> bool {
    kill(Pid::from_raw(pid), None).is_ok()
}

async fn wait_gone(pid: i32) -> bool {
    for _ in 0..100 {
        if !process_exists(pid) {
            return true;
        }
        time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn dropping_a_session_stops_its_agent() {
    let agent = ScriptedAcpAgent::new();
    let workspace = tempfile::tempdir().unwrap();
    let mut session = start(&agent, workspace.path()).await;
    turn(&mut session, "hi").await;
    let pid = agent.pid().expect("the agent recorded its pid");
    assert!(process_exists(pid));
    drop(session);
    assert!(wait_gone(pid).await, "the agent outlived its session");
}

#[tokio::test]
async fn a_sandbox_agent_runs_in_the_sandbox_workspace_and_stops_with_the_session() {
    let workspace = tempfile::tempdir().unwrap();
    write(workspace.path().join("README.md"), "hello")
        .await
        .unwrap();
    let spec = SandboxSpec::new(SandboxSource::HostDirectory)
        .working_directory(workspace.path().display().to_string());
    let sandbox = HostProvider::new()
        .create(&spec, None)
        .await
        .expect("a host sandbox");
    let transport = SandboxTransport::new(sandbox, workspace.path().display().to_string());
    let agent = ScriptedAcpAgent::new()
        .reply("from the sandbox")
        .env("SCRIPTED_MARKER", "x");
    let mut session = AcpSession::start(&transport, &agent.command(), config(Arc::new(RejectAll)))
        .await
        .expect("the sandbox agent starts");
    let events = turn(&mut session, "hi").await;
    assert!(events.contains(&AcpEvent::AssistantMessage {
        text:  "from the sandbox".into(),
        usage: None,
    }));
    assert_eq!(
        canonicalize(agent.cwd().unwrap()).await.unwrap(),
        canonicalize(workspace.path()).await.unwrap()
    );
    assert_eq!(agent.environment()["SCRIPTED_MARKER"], "x");
    let pid = agent.pid().unwrap();
    drop(session);
    assert!(
        wait_gone(pid).await,
        "the sandbox agent outlived its session"
    );
}

#[tokio::test]
async fn a_missing_sandbox_program_is_a_spawn_error() {
    let workspace = tempfile::tempdir().unwrap();
    let spec = SandboxSpec::new(SandboxSource::HostDirectory)
        .working_directory(workspace.path().display().to_string());
    let sandbox = HostProvider::new().create(&spec, None).await.unwrap();
    let transport = SandboxTransport::new(sandbox, workspace.path().display().to_string());
    let command = AcpCommand::from_line("fabro-no-such-acp-agent --acp").unwrap();
    let error = AcpSession::start(&transport, &command, config(Arc::new(RejectAll)))
        .await
        .expect_err("no such program");
    assert!(matches!(error, AcpError::Spawn { .. }), "{error}");
}

#[tokio::test]
async fn http_and_sse_servers_reach_only_an_agent_that_takes_them() {
    let agent = ScriptedAcpAgent::new().mcp_capabilities(true, false);
    let workspace = tempfile::tempdir().unwrap();
    let mut config = config(Arc::new(RejectAll));
    config.mcp_servers = vec![
        McpServer::Stdio {
            name:    "local".into(),
            command: "mcp-local".into(),
            args:    vec![],
            env:     vec![],
        },
        McpServer::Http {
            name:    "remote".into(),
            url:     "https://mcp.example.invalid/mcp".into(),
            headers: vec![],
        },
        McpServer::Sse {
            name:    "events".into(),
            url:     "https://mcp.example.invalid/sse".into(),
            headers: vec![],
        },
    ];
    let mut session = start_with(&agent, workspace.path(), config).await;
    let new = &agent.requests("session/new")[0];
    let names: Vec<&str> = new["mcpServers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|server| server["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["local", "remote"]);
    assert_eq!(session.dropped_mcp_servers(), ["events".to_string()]);
    session.shutdown().await;
}

fn values(offered: &[OptionValue]) -> Vec<&str> {
    offered.iter().map(|value| value.value.as_str()).collect()
}

#[tokio::test]
async fn a_model_and_an_effort_are_selected_through_config_options() {
    let workspace = tempfile::tempdir().unwrap();
    let agent = ScriptedAcpAgent::new()
        .models(&[("sonnet", "Sonnet 5"), ("opus", "Opus 5")], "sonnet")
        .efforts(&["low", "high"], "low")
        .efforts_for_model("opus", &["medium", "max"]);
    let mut session = start(&agent, workspace.path()).await;

    let info = session.info().clone();
    assert_eq!(info.protocol_version, Some(1));
    assert_eq!(values(&info.models), ["sonnet", "opus"]);
    assert_eq!(info.models[1].name, "Opus 5");
    assert_eq!(info.models[1].group, None);
    assert_eq!(info.current_model.as_deref(), Some("sonnet"));
    assert_eq!(values(&info.efforts), ["low", "high"]);
    assert_eq!(info.current_effort.as_deref(), Some("low"));

    // The current value is not sent again.
    let outcome = session.select_model("SONNET").await;
    assert!(matches!(outcome, OptionOutcome::AlreadyCurrent { ref value } if value == "sonnet"));
    assert!(agent.requests("session/set_config_option").is_empty());

    // By name, whatever the case; the answer carries the model's own efforts.
    let outcome = session.select_model("opus 5").await;
    assert!(matches!(outcome, OptionOutcome::Applied { ref value } if value == "opus"));
    assert_eq!(session.info().current_model.as_deref(), Some("opus"));
    assert_eq!(values(&session.info().efforts), ["medium", "max"]);
    assert_eq!(session.info().current_effort.as_deref(), Some("medium"));

    // An effort the new model does not offer is not sent.
    let outcome = session.select_effort("high").await;
    let OptionOutcome::Unavailable { requested, offered } = &outcome else {
        panic!("high is not offered on opus: {outcome:?}");
    };
    assert_eq!(requested, "high");
    assert_eq!(values(offered), ["medium", "max"]);
    assert_eq!(
        outcome.note("reasoning effort").as_deref(),
        Some(
            "The agent does not offer the reasoning effort `high` (it offers: medium, max); it \
             runs on its own."
        )
    );

    let outcome = session.select_effort("Max").await;
    assert!(outcome.is_in_effect());
    assert_eq!(outcome.note("reasoning effort"), None);
    assert_eq!(session.info().current_effort.as_deref(), Some("max"));

    let sets = agent.requests("session/set_config_option");
    assert_eq!(sets, [
        json!({ "sessionId": "sess-1", "configId": "model", "value": "opus" }),
        json!({ "sessionId": "sess-1", "configId": "effort", "value": "max" }),
    ]);
    session.shutdown().await;
}

#[tokio::test]
async fn grouped_values_carry_their_group_and_ids_stand_in_for_categories() {
    let workspace = tempfile::tempdir().unwrap();
    let agent = ScriptedAcpAgent::new()
        .grouped_models(
            &[
                ("Anthropic", &[("opus", "Opus")]),
                ("OpenAI", &[("gpt", "GPT"), ("codex", "Codex")]),
            ],
            "opus",
        )
        // Not a choice of values, and not the effort: neither is read.
        .config_option(json!({
            "id": "verbose", "name": "Verbose", "type": "boolean", "currentValue": true,
        }))
        .config_option(json!({
            "id": "mode", "name": "Mode", "category": "mode", "type": "select",
            "currentValue": "ask", "options": [{ "value": "ask", "name": "Ask" }],
        }))
        // No category: the id names it.
        .config_option(json!({
            "id": "reasoning_effort", "name": "Reasoning", "type": "select",
            "currentValue": "low",
            "options": [
                { "value": "low", "name": "Low", "description": "Quick" },
                { "value": "high", "name": "High" },
            ],
        }));
    let mut session = start(&agent, workspace.path()).await;

    let info = session.info();
    assert_eq!(values(&info.models), ["opus", "gpt", "codex"]);
    assert_eq!(info.models[0].group.as_deref(), Some("Anthropic"));
    assert_eq!(info.models[2].group.as_deref(), Some("OpenAI"));
    assert_eq!(values(&info.efforts), ["low", "high"]);
    assert_eq!(info.efforts[0].description.as_deref(), Some("Quick"));
    assert_eq!(
        info.find_model("CODEX").map(|model| model.name.as_str()),
        Some("Codex")
    );

    assert!(session.select_model("codex").await.is_in_effect());
    assert!(session.select_effort("HIGH").await.is_in_effect());
    let sets = agent.requests("session/set_config_option");
    assert_eq!(sets[0]["value"], "codex");
    assert_eq!(sets[1]["configId"], "reasoning_effort");
    assert_eq!(sets[1]["value"], "high");
    session.shutdown().await;
}

#[tokio::test]
async fn an_older_agent_sets_its_model_and_offers_no_effort() {
    let workspace = tempfile::tempdir().unwrap();
    let agent =
        ScriptedAcpAgent::new().legacy_models(&[("fast", "Fast"), ("smart", "Smart")], "fast");
    let mut session = start(&agent, workspace.path()).await;

    let info = session.info();
    assert_eq!(values(&info.models), ["fast", "smart"]);
    assert_eq!(
        info.models[1].description.as_deref(),
        Some("The Smart model")
    );
    assert_eq!(info.current_model.as_deref(), Some("fast"));
    assert!(info.efforts.is_empty());

    let notes = session.apply_defaults(Some("Smart"), Some("high")).await;
    assert_eq!(notes, [
        "The agent offers no choice of reasoning effort, so `high` was not selected; it runs on \
         its own."
    ]);
    assert_eq!(session.info().current_model.as_deref(), Some("smart"));
    assert_eq!(
        agent.requests("session/set_model")[0],
        json!({
            "sessionId": "sess-1", "modelId": "smart",
        })
    );
    assert!(agent.requests("session/set_config_option").is_empty());
    session.shutdown().await;
}

#[tokio::test]
async fn a_refused_selection_is_an_outcome_and_the_session_goes_on() {
    let workspace = tempfile::tempdir().unwrap();
    let agent = ScriptedAcpAgent::new()
        .models(&[("sonnet", "Sonnet"), ("opus", "Opus")], "sonnet")
        .fail_setting("model")
        .reply("still here");
    let mut session = start(&agent, workspace.path()).await;

    let outcome = session.select_model("opus").await;
    let OptionOutcome::AgentError { requested, error } = &outcome else {
        panic!("the agent refuses: {outcome:?}");
    };
    assert_eq!(requested, "opus");
    assert!(
        error.to_string().contains("refuses to set model"),
        "{error}"
    );
    assert!(
        outcome
            .note("model")
            .unwrap()
            .contains("did not take the model `opus`")
    );
    assert_eq!(session.info().current_model.as_deref(), Some("sonnet"));

    // No model at all on offer: nothing is sent.
    let outcome = session.select_effort("high").await;
    assert!(
        matches!(outcome, OptionOutcome::Unavailable { ref offered, .. } if offered.is_empty())
    );

    let events = turn(&mut session, "hello").await;
    assert!(events.contains(&text("still")));
    session.shutdown().await;
}

#[tokio::test]
async fn a_config_option_update_replaces_what_the_session_offers() {
    let workspace = tempfile::tempdir().unwrap();
    let agent = ScriptedAcpAgent::new()
        .models(&[("sonnet", "Sonnet")], "sonnet")
        .efforts(&["low"], "low")
        .turn(vec![
            Step::ConfigUpdate(json!([{
                "id": "model", "name": "Model", "category": "model", "type": "select",
                "currentValue": "haiku",
                "options": [
                    { "value": "haiku", "name": "Haiku" },
                    { "value": "sonnet", "name": "Sonnet" },
                ],
            }])),
            Step::chunk("switched"),
        ]);
    let mut session = start(&agent, workspace.path()).await;
    turn(&mut session, "switch").await;

    let info = session.info();
    assert_eq!(values(&info.models), ["haiku", "sonnet"]);
    assert_eq!(info.current_model.as_deref(), Some("haiku"));
    // The list is the whole list: the effort it no longer carries is gone.
    assert!(info.efforts.is_empty());
    assert_eq!(info.current_effort, None);
    session.shutdown().await;
}
