//! The ACP section of `fabro doctor`, shown when `[run.agent] backend =
//! "acp"`: whether the agent's command is on this machine's `PATH`, what it
//! says at `initialize` (probed by starting it in an empty directory and
//! opening one session, with every permission request rejected), how Fabro
//! will offer it the run tools, and which settings the API alone reads.
//!
//! Everything here is checked on the machine doctor runs on. A sandbox
//! image is not checked: an agent a Docker or Daytona run starts must be on
//! that image's `PATH`, and the route from the sandbox to the server is
//! inferred from the settings, not tried.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use fabro_acp::{
    AcpCommand, AcpSession, AgentInfo, HostEnvironment, HostTransport, RejectAll, SessionConfig,
};
use fabro_petri::run_mcp::Place;
use fabro_static::EnvVars;
use fabro_types::AgentBackend;
use fabro_types::settings::run::{FabroMcpMode, McpTransport, ResolvedMcpEntry, RunNamespace};
use tokio::fs;

use super::{CheckDetail, CheckResult, CheckSection, CheckStatus};

/// How long the agent may take to start and open a session.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// What starting the agent showed: its `initialize` answer and session
/// modes, or why it did not start.
pub(super) type Probe = Result<AgentInfo, String>;

/// The ACP section for `run`, or `None` when the run is not on ACP.
/// `api_url` is `server.api.url` from the settings file; `lookup` reads the
/// environment (`PATH`, `DOCKER_HOST`, `PETRI_SANDBOX_DOCKER_HOST_ADDRESS`).
pub(super) async fn section(
    run: &RunNamespace,
    api_url: Option<&str>,
    lookup: impl Fn(&str) -> Option<String>,
) -> Option<CheckSection> {
    if run.agent.backend != Some(AgentBackend::Acp) {
        return None;
    }
    let mut checks = Vec::new();
    let command = match agent_command(run) {
        Ok(command) => command,
        Err(check) => {
            checks.push(*check);
            checks.push(api_only_settings(run));
            return Some(acp_section(checks));
        }
    };
    let found = find_program(&command.program, lookup(EnvVars::PATH).as_deref()).await;
    checks.push(command_check(&command, found.as_deref()));
    let probe = if found.is_some() {
        Some(probe(&command).await)
    } else {
        None
    };
    checks.extend(probe_checks(run, probe.as_ref()));
    checks.push(run_tools(run, probe.as_ref(), api_url, &lookup));
    checks.push(api_only_settings(run));
    Some(acp_section(checks))
}

fn acp_section(checks: Vec<CheckResult>) -> CheckSection {
    CheckSection {
        title: "ACP agent".to_string(),
        checks,
    }
}

fn check(
    name: &str,
    status: CheckStatus,
    summary: impl Into<String>,
    details: Vec<String>,
    remediation: Option<String>,
) -> CheckResult {
    CheckResult {
        name: name.to_string(),
        status,
        summary: summary.into(),
        details: details
            .into_iter()
            .map(|text| CheckDetail {
                warn: status != CheckStatus::Pass,
                text,
            })
            .collect(),
        remediation,
    }
}

/// The run's own agent, or the check that says why there is none.
fn agent_command(run: &RunNamespace) -> Result<AcpCommand, Box<CheckResult>> {
    let Some(acp) = &run.agent.acp else {
        return Err(Box::new(check(
            "Agent command",
            CheckStatus::Warning,
            "no [run.agent.acp] agent",
            vec![
                "Each agent or prompt node must name its own `acp.command`.".to_string(),
                "Ask Fabro on these runs uses the API.".to_string(),
            ],
            Some(
                "Set [run.agent.acp] command (such as \"claude-code-acp\") to give the run one \
                 agent."
                    .to_string(),
            ),
        )));
    };
    AcpCommand::from_settings(acp).map_err(|error| {
        Box::new(check(
            "Agent command",
            CheckStatus::Error,
            "invalid [run.agent.acp]",
            vec![error.to_string()],
            Some("Set either `command` or a `config` table with a `command`.".to_string()),
        ))
    })
}

/// Where `program` is: itself when it names a path, else the first
/// executable of that name on `path`.
async fn find_program(program: &str, path: Option<&str>) -> Option<PathBuf> {
    let candidates: Vec<PathBuf> = if program.contains('/') {
        vec![PathBuf::from(program)]
    } else {
        std::env::split_paths(path.unwrap_or_default())
            .map(|dir| dir.join(program))
            .collect()
    };
    for candidate in candidates {
        if is_executable(&candidate).await {
            return Some(candidate);
        }
    }
    None
}

async fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path).await else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

fn command_check(command: &AcpCommand, found: Option<&Path>) -> CheckResult {
    let not_checked = "Checked on this machine only; a sandbox image is not checked.".to_string();
    match found {
        Some(path) => check(
            "Agent command",
            CheckStatus::Pass,
            command.display_name(),
            vec![format!("Found at {}", path.display()), not_checked],
            None,
        ),
        None => check(
            "Agent command",
            CheckStatus::Error,
            format!("`{}` not found on PATH", command.program),
            vec![not_checked],
            Some(format!(
                "Install `{}`, or set [run.agent.acp] command to its full path.",
                command.program
            )),
        ),
    }
}

/// Start the agent in an empty directory, open a session, and stop it.
async fn probe(command: &AcpCommand) -> Probe {
    let dir = tempfile::tempdir().map_err(|error| format!("no temporary directory: {error}"))?;
    let transport = HostTransport::new(dir.path().to_path_buf(), HostEnvironment::Inherit);
    let mut config = SessionConfig::new(Arc::new(RejectAll));
    config.handshake_timeout = HANDSHAKE_TIMEOUT;
    let mut session = AcpSession::start(&transport, command, config)
        .await
        .map_err(|error| error.to_string())?;
    let info = session.info().clone();
    session.shutdown().await;
    Ok(info)
}

fn yes_no(flag: bool) -> &'static str {
    if flag { "yes" } else { "no" }
}

/// The handshake, and the read-only mode Ask Fabro asks for.
fn probe_checks(run: &RunNamespace, probe: Option<&Probe>) -> Vec<CheckResult> {
    let Some(probe) = probe else {
        return Vec::new();
    };
    let info = match probe {
        Ok(info) => info,
        Err(error) => {
            return vec![check(
                "Handshake",
                CheckStatus::Error,
                "the agent did not open a session",
                vec![error.clone()],
                Some(
                    "Run the agent's command by hand and check that it speaks ACP on stdio and \
                     is logged in."
                        .to_string(),
                ),
            )];
        }
    };
    let modes = if info.modes.is_empty() {
        "none".to_string()
    } else {
        let ids: Vec<&str> = info.modes.iter().map(|mode| mode.id.as_str()).collect();
        match &info.current_mode {
            Some(current) => format!("{} (current: {current})", ids.join(", ")),
            None => ids.join(", "),
        }
    };
    let mut checks = vec![check(
        "Handshake",
        CheckStatus::Pass,
        info.protocol_version.map_or_else(
            || "protocol version not stated".to_string(),
            |version| format!("protocol version {version}"),
        ),
        vec![
            format!("MCP over HTTP: {}", yes_no(info.mcp_http)),
            format!("MCP over SSE: {}", yes_no(info.mcp_sse)),
            format!("session/load: {}", yes_no(info.load_session)),
            format!("Session modes: {modes}"),
        ],
        None,
    )];
    let read_only = run
        .agent
        .acp
        .as_ref()
        .and_then(|acp| acp.read_only_mode.as_deref());
    if let Some(mode) = read_only {
        checks.push(if info.has_mode(mode) {
            check(
                "Read-only mode",
                CheckStatus::Pass,
                mode,
                vec![format!("Ask Fabro selects `{mode}` before its first turn.")],
                None,
            )
        } else {
            check(
                "Read-only mode",
                CheckStatus::Warning,
                format!("the agent offers no `{mode}` mode"),
                vec![
                    "Ask Fabro relies on its permission answers alone.".to_string(),
                    format!("Session modes: {modes}"),
                ],
                Some(
                    "Set [run.agent.acp] read_only_mode to a mode the agent offers, or remove \
                     it."
                    .to_string(),
                ),
            )
        });
    }
    checks
}

/// Where a process in the run's sandbox reaches the server, or why it
/// cannot.
fn reach(place: &Place, api_url: Option<&str>) -> Result<String, String> {
    match place {
        Place::Host => Ok(api_url.map_or_else(
            || "the server's own address (a host scope)".to_string(),
            str::to_string,
        )),
        Place::Sandbox { host_address } => match (api_url, host_address) {
            (Some(url), _) => Ok(url.to_string()),
            (None, Ok(host)) => Ok(format!("the server's port on {host}")),
            (None, Err(reason)) => Err(reason.clone()),
        },
    }
}

/// Which transport the run tools will take, and why.
fn run_tools(
    run: &RunNamespace,
    probe: Option<&Probe>,
    api_url: Option<&str>,
    lookup: &impl Fn(&str) -> Option<String>,
) -> CheckResult {
    let name = "Fabro run tools";
    if !run.agent.fabro_tools {
        return check(
            name,
            CheckStatus::Pass,
            "not offered to workflow nodes",
            vec![
                "[run.agent] fabro_tools is off.".to_string(),
                "Ask Fabro on ACP still offers its two read-only tools.".to_string(),
            ],
            None,
        );
    }
    let mode = run
        .agent
        .acp
        .as_ref()
        .and_then(|acp| acp.fabro_mcp)
        .unwrap_or_default();
    let provider = run.environment.provider.as_str();
    let place = Place::of_provider(provider, lookup);
    let origin = reach(&place, api_url);
    let http = match probe {
        Some(Ok(info)) => Some(info.mcp_http),
        _ => None,
    };
    let route = |origin: &str| match place {
        Place::Host => format!("The run's agents start on this machine and reach {origin}."),
        Place::Sandbox { .. } => {
            format!("A `{provider}` sandbox must reach {origin}; doctor does not try that route.")
        }
    };
    let stdio = |why: String| -> CheckResult {
        let (status, mut details, remediation) = match (&place, &origin) {
            (Place::Host, _) => (
                CheckStatus::Pass,
                vec!["`fabro mcp start --run <id>` from this Fabro executable.".to_string()],
                None,
            ),
            (Place::Sandbox { .. }, Ok(origin)) => (
                CheckStatus::Warning,
                vec![
                    "`fabro mcp start --run <id>` needs `fabro` on the sandbox image's PATH \
                     (not checked)."
                        .to_string(),
                    route(origin),
                ],
                Some(
                    "Install `fabro` in the sandbox image, or use an agent that takes HTTP MCP."
                        .to_string(),
                ),
            ),
            (Place::Sandbox { .. }, Err(reason)) => (
                CheckStatus::Error,
                vec![reason.clone()],
                Some("Set server.api.url to an address the sandbox reaches.".to_string()),
            ),
        };
        details.insert(0, why);
        check(name, status, "stdio", details, remediation)
    };
    let http_check = |why: &str, origin: &str| {
        check(
            name,
            CheckStatus::Pass,
            "http",
            vec![why.to_string(), route(origin)],
            None,
        )
    };
    let unreachable_http = |reason: &String| {
        check(
            name,
            CheckStatus::Error,
            "http, which the sandbox cannot reach",
            vec![reason.clone()],
            Some("Set server.api.url to an address the sandbox reaches.".to_string()),
        )
    };
    match mode {
        FabroMcpMode::Off => check(
            name,
            CheckStatus::Pass,
            "off",
            vec!["[run.agent.acp] fabro_mcp = \"off\": no ACP agent gets the run tools.".into()],
            None,
        ),
        FabroMcpMode::Http if http == Some(false) => check(
            name,
            CheckStatus::Error,
            "http, which the agent does not take",
            vec!["The agent does not advertise MCP over HTTP.".to_string()],
            Some("Set [run.agent.acp] fabro_mcp to \"auto\" or \"stdio\".".to_string()),
        ),
        FabroMcpMode::Http => match &origin {
            Ok(origin) if http.is_none() => check(
                name,
                CheckStatus::Warning,
                "http, unchecked",
                vec![
                    "[run.agent.acp] fabro_mcp = \"http\".".to_string(),
                    "The agent did not answer, so its HTTP MCP support is unchecked.".to_string(),
                    route(origin),
                ],
                Some("Fix the agent's handshake, then run `fabro doctor` again.".to_string()),
            ),
            Ok(origin) => http_check("[run.agent.acp] fabro_mcp = \"http\".", origin),
            Err(reason) => unreachable_http(reason),
        },
        FabroMcpMode::Stdio => stdio("[run.agent.acp] fabro_mcp = \"stdio\".".to_string()),
        FabroMcpMode::Auto => match (http, &origin) {
            (Some(true), Ok(origin)) => http_check(
                "auto picks http: the agent advertises MCP over HTTP.",
                origin,
            ),
            (Some(true), Err(reason)) => {
                stdio(format!("auto picks stdio: no HTTP route ({reason})."))
            }
            (Some(false), _) => {
                stdio("auto picks stdio: the agent does not advertise MCP over HTTP.".to_string())
            }
            (None, _) => stdio(
                "auto: the agent did not answer, so its HTTP MCP support is unknown.".to_string(),
            ),
        },
    }
}

/// The settings only the API reads, which an LLM use on ACP ignores.
fn api_only_settings(run: &RunNamespace) -> CheckResult {
    let model = &run.model;
    let mut ignored = Vec::new();
    if model.provider.is_some() {
        ignored.push("[run.model] provider".to_string());
    }
    if model.name.is_some() {
        ignored.push("[run.model] name".to_string());
    }
    if !model.fallbacks.is_empty() {
        ignored.push("[run.model] fallbacks".to_string());
    }
    if model.controls.reasoning_effort.is_some() {
        ignored.push("[run.model.controls] reasoning_effort".to_string());
    }
    if model.controls.speed.is_some() {
        ignored.push("[run.model.controls] speed".to_string());
    }
    let mut sandbox_mcps: Vec<&str> = run
        .agent
        .mcps
        .iter()
        .filter(|(_, entry)| {
            matches!(entry, ResolvedMcpEntry::Resolved(server)
                if matches!(server.transport, McpTransport::Sandbox { .. }))
        })
        .map(|(key, _)| key.as_str())
        .collect();
    sandbox_mcps.sort_unstable();
    if ignored.is_empty() && sandbox_mcps.is_empty() {
        return check(
            "API-only settings",
            CheckStatus::Pass,
            "none set",
            Vec::new(),
            None,
        );
    }
    let mut details: Vec<String> = ignored
        .iter()
        .map(|key| {
            format!("{key}: the ACP agent chooses its own model; only LLM uses on the API read it.")
        })
        .collect();
    details.extend(sandbox_mcps.iter().map(|key| {
        format!(
            "[run.agent.mcps.{key}]: a `sandbox` transport is not offered to ACP agents, which \
             cannot be told about a server Fabro starts in the sandbox."
        )
    }));
    let count = ignored.len() + sandbox_mcps.len();
    check(
        "API-only settings",
        CheckStatus::Warning,
        format!(
            "{count} setting{} ignored on ACP",
            if count == 1 { "" } else { "s" }
        ),
        details,
        Some(
            "Configure the model in the agent itself, and give it MCP servers over stdio or \
             HTTP; or remove these settings."
                .to_string(),
        ),
    )
}

#[cfg(test)]
mod tests {
    use fabro_acp::test_support::ScriptedAcpAgent;
    use fabro_types::settings::run::{AcpAgentSettings, McpHttpProtocol, McpServerSettings};
    use fabro_util::check_report::CheckReport;
    use fabro_util::terminal::Styles;

    use super::*;

    fn acp_run(acp: Option<AcpAgentSettings>) -> RunNamespace {
        let mut run = RunNamespace::default();
        run.agent.backend = Some(AgentBackend::Acp);
        run.agent.acp = acp;
        run
    }

    fn render(section: CheckSection) -> String {
        let report = CheckReport {
            title:    "Fabro Doctor".to_string(),
            sections: vec![section],
        };
        report.render(&Styles::new(false), true, None, Some(200))
    }

    /// `PATH` from the test process; no Docker overrides.
    fn lookup(key: &str) -> Option<String> {
        if key == EnvVars::PATH {
            crate::process_env_var(EnvVars::PATH)
        } else {
            None
        }
    }

    #[tokio::test]
    async fn an_api_run_has_no_acp_section() {
        assert!(
            section(&RunNamespace::default(), None, lookup)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_working_agent_on_a_host_scope_with_http_mcp() {
        let agent = ScriptedAcpAgent::new()
            .mcp_capabilities(true, false)
            .load_session()
            .modes(&["default", "plan"], "default");
        let mut settings = agent.settings();
        settings.read_only_mode = Some("plan".to_string());
        let mut run = acp_run(Some(settings));
        run.agent.fabro_tools = true;
        run.environment.provider = fabro_types::SandboxProviderKind::LOCAL;
        let section = section(&run, None, lookup).await.expect("an ACP section");
        let python = find_program("python3", lookup(EnvVars::PATH).as_deref())
            .await
            .expect("python3 on PATH");
        let text = render(section)
            .replace(&python.display().to_string(), "[PYTHON3]")
            .replace(&agent.record_dir().display().to_string(), "[AGENT]");
        insta::assert_snapshot!(text, @"
        Fabro Doctor

          [✓] Agent command (python3 [AGENT]/agent.py [AGENT])
              • Found at [PYTHON3]
              • Checked on this machine only; a sandbox image is not checked.
          [✓] Handshake (protocol version 1)
              • MCP over HTTP: yes
              • MCP over SSE: no
              • session/load: yes
              • Session modes: default, plan (current: default)
          [✓] Read-only mode (plan)
              • Ask Fabro selects `plan` before its first turn.
          [✓] Fabro run tools (http)
              • auto picks http: the agent advertises MCP over HTTP.
              • The run's agents start on this machine and reach the server's own address (a host scope).
          [✓] API-only settings (none set)

        All checks passed.
        ");
    }

    #[tokio::test]
    async fn a_missing_agent_and_api_only_settings_say_what_to_change() {
        let mut run = acp_run(Some(AcpAgentSettings {
            command: Some("no-such-acp-agent --flag".to_string()),
            fabro_mcp: Some(FabroMcpMode::Http),
            read_only_mode: Some("plan".to_string()),
            ..AcpAgentSettings::default()
        }));
        run.agent.fabro_tools = true;
        run.environment.provider = fabro_types::SandboxProviderKind::DAYTONA;
        run.model.name = Some("claude-sonnet-4-5".to_string());
        run.model.controls.reasoning_effort = Some("high".to_string());
        run.agent.mcps.insert(
            "browser".to_string(),
            ResolvedMcpEntry::Resolved(McpServerSettings {
                name:                 "browser".to_string(),
                transport:            McpTransport::Sandbox {
                    protocol: McpHttpProtocol::default(),
                    command:  vec!["browser-mcp".to_string()],
                    port:     3100,
                    env:      std::collections::HashMap::new(),
                },
                current_dir:          None,
                clear_env:            false,
                startup_timeout_secs: 10,
                tool_timeout_secs:    60,
            }),
        );
        let section = section(&run, None, lookup).await.expect("an ACP section");
        insta::assert_snapshot!(render(section), @"
        Fabro Doctor

          [✗] Agent command (`no-such-acp-agent` not found on PATH)
              • Checked on this machine only; a sandbox image is not checked.
          [✗] Fabro run tools (http, which the sandbox cannot reach)
              • a `daytona` sandbox has no route to the Fabro server's host
          [!] API-only settings (3 settings ignored on ACP)
              • [run.model] name: the ACP agent chooses its own model; only LLM uses on the API read it.
              • [run.model.controls] reasoning_effort: the ACP agent chooses its own model; only LLM uses on the API read it.
              • [run.agent.mcps.browser]: a `sandbox` transport is not offered to ACP agents, which cannot be told about a server Fabro starts in the sandbox.

        Found issues in 3 categories.

        Errors:
          • Agent command — Install no-such-acp-agent, or set [run.agent.acp] command to its full path.
          • Fabro run tools — Set server.api.url to an address the sandbox reaches.

        Warnings:
          • API-only settings — Configure the model in the agent itself, and give it MCP servers over stdio or HTTP; or remove these settings.
        ");
    }

    #[tokio::test]
    async fn an_agent_without_http_in_a_docker_sandbox_needs_fabro_in_the_image() {
        let agent = ScriptedAcpAgent::new();
        let mut run = acp_run(Some(agent.settings()));
        run.agent.fabro_tools = true;
        run.environment.provider = fabro_types::SandboxProviderKind::DOCKER;
        let checks = run_tools(
            &run,
            Some(&Ok(AgentInfo::default())),
            Some("https://fabro.example.com"),
            &lookup,
        );
        insta::assert_snapshot!(
            render(CheckSection { title: "ACP agent".into(), checks: vec![checks] }),
            @"
        Fabro Doctor

          [!] Fabro run tools (stdio)
              • auto picks stdio: the agent does not advertise MCP over HTTP.
              • `fabro mcp start --run <id>` needs `fabro` on the sandbox image's PATH (not checked).
              • A `docker` sandbox must reach https://fabro.example.com; doctor does not try that route.

        Found issues in 1 category.

        Warnings:
          • Fabro run tools — Install fabro in the sandbox image, or use an agent that takes HTTP MCP.
        "
        );
    }

    #[tokio::test]
    async fn an_agent_that_fails_its_handshake_says_so() {
        let agent = ScriptedAcpAgent::new().refuse_session("not logged in");
        let run = acp_run(Some(agent.settings()));
        let section = section(&run, None, lookup).await.expect("an ACP section");
        let python = find_program("python3", lookup(EnvVars::PATH).as_deref())
            .await
            .expect("python3 on PATH");
        let text = render(section)
            .replace(&python.display().to_string(), "[PYTHON3]")
            .replace(&agent.record_dir().display().to_string(), "[AGENT]");
        insta::assert_snapshot!(text, @"
        Fabro Doctor

          [✓] Agent command (python3 [AGENT]/agent.py [AGENT])
              • Found at [PYTHON3]
              • Checked on this machine only; a sandbox image is not checked.
          [✗] Handshake (the agent did not open a session)
              • the ACP agent refused `session/new`: not logged in
          [✓] Fabro run tools (not offered to workflow nodes)
              • [run.agent] fabro_tools is off.
              • Ask Fabro on ACP still offers its two read-only tools.
          [✓] API-only settings (none set)

        Found issues in 1 category.

        Errors:
          • Handshake — Run the agent's command by hand and check that it speaks ACP on stdio and is logged in.
        ");
    }
}
