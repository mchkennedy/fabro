//! The ACP section of `fabro doctor`, shown when `[run.agent] backend =
//! "acp"`: whether the agent's command is on this machine's `PATH`, what it
//! says at `initialize` (probed by starting it in an empty directory and
//! opening one session, with every permission request rejected), how Fabro
//! will offer its tools to a stage's agent and to Ask Fabro's, and which
//! settings the agent ignores.
//!
//! The run settings are the ones a run started here would get from this
//! machine: the settings file below the project's `.fabro/project.toml`.
//! Where the server listens is the running server's record when there is
//! one, else `[server.listen]`. The transport is `fabro_tool::mcp_route`'s
//! decision, the one a run makes.
//!
//! Everything here is checked on the machine doctor runs on. A sandbox
//! image is not checked: an agent a Docker or Daytona run starts must be on
//! that image's `PATH`, so must `fabro` for the stdio bridge, and the route
//! from the sandbox to the server is inferred from the settings, not tried.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use fabro_acp::{
    AcpCommand, AcpSession, AgentInfo, HostEnvironment, HostTransport, OptionOutcome, OptionValue,
    RejectAll, SessionConfig,
};
use fabro_static::EnvVars;
use fabro_tool::mcp_route::{self, Decision, FabroProbe, Place, Route, ServerAddress, Transport};
use fabro_types::AgentBackend;
use fabro_types::settings::run::{
    FabroMcpMode, McpHttpProtocol, McpTransport, ResolvedMcpEntry, RunNamespace,
};
use tokio::fs;

use super::{CheckDetail, CheckResult, CheckSection, CheckStatus};

/// How long the agent may take to start and open a session.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// What starting the agent showed: its `initialize` answer and session
/// modes, or why it did not start.
pub(super) type Probe = Result<AgentInfo, String>;

/// Where the server listens, as doctor read it.
pub(super) struct ServerReach {
    /// The server's address, or why it is unknown.
    pub(super) address:   Result<ServerAddress, String>,
    /// Where the address was read, as a detail line.
    pub(super) read_from: String,
}

/// The ACP section for `run`, or `None` when the run is not on ACP.
/// `lookup` reads the environment (`PATH`, `DOCKER_HOST`,
/// `PETRI_SANDBOX_DOCKER_HOST_ADDRESS`).
pub(super) async fn section(
    run: &RunNamespace,
    server: &ServerReach,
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
            checks.extend(run_tools(run, None, server, &lookup).await);
            checks.push(api_only_settings(run, None));
            return Some(acp_section(checks));
        }
    };
    let found = find_program(&command.program, lookup(EnvVars::PATH).as_deref()).await;
    checks.push(command_check(&command, found.as_deref()));
    let (probe, defaults) = if found.is_some() {
        let (probe, defaults) = probe(&command).await;
        (Some(probe), defaults)
    } else {
        (None, Vec::new())
    };
    checks.extend(probe_checks(run, probe.as_ref()));
    checks.extend(defaults);
    checks.extend(run_tools(run, probe.as_ref(), server, &lookup).await);
    let info = match &probe {
        Some(Ok(info)) => Some(info),
        _ => None,
    };
    checks.push(api_only_settings(run, info));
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
    let Some(acp) = run.agent.acp.as_ref().filter(|acp| acp.names_agent()) else {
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

/// Start the agent in an empty directory, open a session, select the model
/// and reasoning effort the settings name for it, and stop it: what the
/// session offered as it opened, and a check for each of the two defaults.
async fn probe(command: &AcpCommand) -> (Probe, Vec<CheckResult>) {
    let dir = match tempfile::tempdir() {
        Ok(dir) => dir,
        Err(error) => return (Err(format!("no temporary directory: {error}")), Vec::new()),
    };
    let transport = HostTransport::new(dir.path().to_path_buf(), HostEnvironment::Inherit);
    let mut config = SessionConfig::new(Arc::new(RejectAll));
    config.handshake_timeout = HANDSHAKE_TIMEOUT;
    let mut session = match AcpSession::start(&transport, command, config).await {
        Ok(session) => session,
        Err(error) => return (Err(error.to_string()), Vec::new()),
    };
    let info = session.info().clone();
    let mut defaults = Vec::new();
    // The model first, as a session does: it decides which efforts there are.
    if let Some(model) = &command.model {
        let outcome = session.select_model(model).await;
        defaults.push(default_check(DefaultOption::Model, &outcome, &info.models));
    }
    if let Some(effort) = &command.reasoning_effort {
        let offered = session.info().efforts.clone();
        let outcome = session.select_effort(effort).await;
        defaults.push(default_check(DefaultOption::Effort, &outcome, &offered));
    }
    session.shutdown().await;
    (Ok(info), defaults)
}

/// The two session options `[run.agent.acp]` can name a default for.
#[derive(Clone, Copy)]
enum DefaultOption {
    Model,
    Effort,
}

impl DefaultOption {
    fn check_name(self) -> &'static str {
        match self {
            Self::Model => "Default model",
            Self::Effort => "Default reasoning effort",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Effort => "reasoning effort",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Effort => "reasoning_effort",
        }
    }
}

/// The values an agent offers for an option, for a detail line.
fn offered_values(values: &[OptionValue], current: Option<&str>) -> String {
    if values.is_empty() {
        return "none offered".to_string();
    }
    let listed = values
        .iter()
        .map(|value| value.value.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    match current {
        Some(current) => format!("{listed} (current: {current})"),
        None => listed,
    }
}

/// Whether the agent offers, and takes, the default `[run.agent.acp]` names.
fn default_check(
    option: DefaultOption,
    outcome: &OptionOutcome,
    offered: &[OptionValue],
) -> CheckResult {
    let (noun, key) = (option.noun(), option.key());
    let remediation = || {
        Some(format!(
            "Set [run.agent.acp] {key} to a {noun} the agent offers, or remove it."
        ))
    };
    match outcome {
        OptionOutcome::Applied { value } | OptionOutcome::AlreadyCurrent { value } => check(
            option.check_name(),
            CheckStatus::Pass,
            value.clone(),
            vec![format!("Fabro selects `{value}` when a session opens.")],
            None,
        ),
        OptionOutcome::Unavailable { requested, .. } => check(
            option.check_name(),
            CheckStatus::Warning,
            format!("the agent offers no `{requested}` {noun}"),
            vec![
                format!("Sessions run on the agent's own {noun}."),
                format!("Offered: {}", offered_values(offered, None)),
            ],
            remediation(),
        ),
        OptionOutcome::AgentError { requested, error } => check(
            option.check_name(),
            CheckStatus::Warning,
            format!("the agent did not take `{requested}`"),
            vec![
                format!("Sessions run on the agent's own {noun}."),
                error.to_string(),
            ],
            remediation(),
        ),
    }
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
            format!(
                "Models: {}",
                offered_values(&info.models, info.current_model.as_deref())
            ),
            format!(
                "Reasoning efforts: {}",
                offered_values(&info.efforts, info.current_effort.as_deref())
            ),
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

/// The two places Fabro offers its tools to an ACP agent.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Consumer {
    /// A workflow stage's agent: every run tool, when `fabro_tools` is on.
    Workflow,
    /// Ask Fabro's agent: the two read-only tools.
    AskFabro,
}

impl Consumer {
    fn check_name(self) -> &'static str {
        match self {
            Self::Workflow => "Fabro run tools",
            Self::AskFabro => "Ask Fabro tools",
        }
    }
}

/// How Fabro will offer its tools to the run's ACP agents: to a stage's
/// agent when `fabro_tools` is on, and to Ask Fabro's agent when the run
/// names one. Both go through [`mcp_route::choose`], as a run does, with
/// the sandbox's `fabro` binary unchecked.
async fn run_tools(
    run: &RunNamespace,
    probe: Option<&Probe>,
    server: &ServerReach,
    lookup: &impl Fn(&str) -> Option<String>,
) -> Vec<CheckResult> {
    let mode = run
        .agent
        .acp
        .as_ref()
        .and_then(|acp| acp.fabro_mcp)
        .unwrap_or_default();
    let agent_http = match probe {
        Some(Ok(info)) => Some(info.mcp_http),
        _ => None,
    };
    let provider = run.environment.provider.as_str();
    let place = Place::of_provider(provider, lookup);
    let mut checks = Vec::new();
    checks.push(if run.agent.fabro_tools {
        transport_check(
            Consumer::Workflow,
            mode,
            agent_http,
            server,
            &place,
            provider,
        )
        .await
    } else {
        check(
            Consumer::Workflow.check_name(),
            CheckStatus::Pass,
            "not offered to workflow nodes",
            vec!["[run.agent] fabro_tools is off.".to_string()],
            None,
        )
    });
    if run.agent.ask_fabro_backend() == AgentBackend::Acp {
        checks.push(
            transport_check(
                Consumer::AskFabro,
                mode,
                agent_http,
                server,
                &place,
                provider,
            )
            .await,
        );
    }
    checks
}

/// The check for one consumer's transport.
async fn transport_check(
    consumer: Consumer,
    mode: FabroMcpMode,
    agent_http: Option<bool>,
    server: &ServerReach,
    place: &Place,
    provider: &str,
) -> CheckResult {
    let name = consumer.check_name();
    let tools = match consumer {
        Consumer::Workflow => "the run tools",
        Consumer::AskFabro => "Ask Fabro's two read-only tools",
    };
    if mode == FabroMcpMode::Off {
        return check(
            name,
            CheckStatus::Pass,
            "off",
            vec![format!(
                "[run.agent.acp] fabro_mcp = \"off\": the agent gets none of {tools}."
            )],
            None,
        );
    }
    let address = match &server.address {
        Ok(address) => address,
        Err(reason) => {
            return check(
                name,
                CheckStatus::Warning,
                "unchecked: the server's address is unknown",
                vec![reason.clone()],
                Some(
                    "Start the server, or set [server.listen] in settings.toml, then run \
                     `fabro doctor` again."
                        .to_string(),
                ),
            );
        }
    };
    let decide = |agent_http: bool| async move {
        let own_executable = std::env::current_exe().ok();
        mcp_route::choose(
            Route {
                mode,
                agent_http,
                address,
                place,
                own_executable: own_executable.as_deref(),
            },
            || async { FabroProbe::Unchecked },
        )
        .await
    };
    let Some(agent_http) = agent_http.or((mode == FabroMcpMode::Stdio).then_some(false)) else {
        // The agent did not answer: say what each answer would give rather
        // than guess one.
        let with_http = decide(true).await;
        let without_http = decide(false).await;
        if let (Decision::Withheld(reason), Decision::Withheld(_)) = (&with_http, &without_http) {
            // Nothing reaches the server whatever the agent takes.
            return check(
                name,
                CheckStatus::Error,
                "not offered",
                vec![reason.clone(), server.read_from.clone()],
                Some(UNREACHABLE_REMEDIATION.to_string()),
            );
        }
        let mut details = vec![
            "The agent did not answer, so its HTTP MCP support is unknown.".to_string(),
            format!("If it takes HTTP MCP: {}.", describe(&with_http)),
        ];
        if without_http != with_http {
            details.push(format!("If it does not: {}.", describe(&without_http)));
        }
        details.push(server.read_from.clone());
        return check(
            name,
            CheckStatus::Warning,
            "unchecked",
            details,
            Some("Fix the agent's handshake, then run `fabro doctor` again.".to_string()),
        );
    };
    let decision = decide(agent_http).await;
    let route_note = |origin: &str| match place {
        Place::Host => format!("The agent starts on this machine and reaches {origin}."),
        Place::Sandbox { .. } => {
            format!("A `{provider}` sandbox must reach {origin}; doctor does not try that route.")
        }
    };
    let caution = address.loopback_caution(place);
    match decision {
        Decision::Off => check(name, CheckStatus::Pass, "off", Vec::new(), None),
        Decision::Offer(Transport::Http { origin }) => {
            let why = match mode {
                FabroMcpMode::Http => "[run.agent.acp] fabro_mcp = \"http\".".to_string(),
                _ => "auto picks http: the agent advertises MCP over HTTP.".to_string(),
            };
            let mut details = vec![why, route_note(&origin), server.read_from.clone()];
            let (status, remediation) = match caution {
                Some(caution) => {
                    details.push(format!("Caution: {caution}."));
                    (
                        CheckStatus::Warning,
                        Some(
                            "On a Linux Docker host, listen on an address the Docker bridge \
                             reaches, or set server.api.sandbox_url."
                                .to_string(),
                        ),
                    )
                }
                None => (CheckStatus::Pass, None),
            };
            check(name, status, "http", details, remediation)
        }
        Decision::Offer(Transport::Stdio {
            command,
            server: target,
            checked,
        }) => {
            let why = match mode {
                FabroMcpMode::Stdio => "[run.agent.acp] fabro_mcp = \"stdio\".".to_string(),
                _ if !agent_http => {
                    "auto picks stdio: the agent does not advertise MCP over HTTP.".to_string()
                }
                _ => "auto picks stdio: HTTP does not reach the server from here.".to_string(),
            };
            if checked {
                return check(
                    name,
                    CheckStatus::Pass,
                    "stdio",
                    vec![
                        why,
                        format!(
                            "`{command} mcp start --run <id> --server {target}` on this machine."
                        ),
                        server.read_from.clone(),
                    ],
                    None,
                );
            }
            let mut details = vec![
                why,
                "`fabro mcp start --run <id>` needs `fabro` on the sandbox image's PATH (not \
                 checked)."
                    .to_string(),
                route_note(&target),
                server.read_from.clone(),
            ];
            if let Some(caution) = caution {
                details.push(format!("Caution: {caution}."));
            }
            let remediation = if agent_http {
                "Install `fabro` in the sandbox image, or set [run.agent.acp] fabro_mcp to \
                 \"auto\" or \"http\": the agent takes HTTP MCP."
            } else {
                "Install `fabro` in the sandbox image, or use an agent that takes HTTP MCP."
            };
            check(
                name,
                CheckStatus::Warning,
                "stdio",
                details,
                Some(remediation.to_string()),
            )
        }
        Decision::Withheld(reason) => {
            let remediation = if mode == FabroMcpMode::Http && !agent_http {
                "Set [run.agent.acp] fabro_mcp to \"auto\" or \"stdio\"."
            } else {
                UNREACHABLE_REMEDIATION
            };
            check(
                name,
                CheckStatus::Error,
                "not offered",
                vec![reason, server.read_from.clone()],
                Some(remediation.to_string()),
            )
        }
    }
}

/// What to change when the agent's sandbox has no route to the server.
const UNREACHABLE_REMEDIATION: &str = "Set server.api.sandbox_url to an address the sandbox reaches; a \
                                       server on a Unix socket must also listen on TCP \
                                       ([server.listen] type = \"tcp\") or sit behind a proxy \
                                       at that address.";

/// A decision, as one clause.
fn describe(decision: &Decision) -> String {
    match decision {
        Decision::Off => "none".to_string(),
        Decision::Offer(Transport::Http { origin }) => format!("http, at {origin}"),
        Decision::Offer(Transport::Stdio { checked: true, .. }) => {
            "stdio, through this Fabro executable".to_string()
        }
        Decision::Offer(Transport::Stdio { .. }) => {
            "stdio, if `fabro` is on the sandbox image's PATH".to_string()
        }
        Decision::Withheld(reason) => format!("none ({reason})"),
    }
}

/// The settings an LLM use on ACP ignores: the ones only the API reads, the
/// `sandbox` MCP servers no ACP agent can be told about, and the HTTP or SSE
/// MCP servers this agent said it does not take.
fn api_only_settings(run: &RunNamespace, info: Option<&AgentInfo>) -> CheckResult {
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
    let mut refused_mcps: Vec<(&str, &str)> = info
        .map(|info| {
            run.agent
                .mcps
                .iter()
                .filter_map(|(key, entry)| match entry {
                    ResolvedMcpEntry::Resolved(server) => match &server.transport {
                        McpTransport::Http {
                            protocol: McpHttpProtocol::Sse,
                            ..
                        } if !info.mcp_sse => Some((key.as_str(), "SSE")),
                        McpTransport::Http {
                            protocol: McpHttpProtocol::StreamableHttp,
                            ..
                        } if !info.mcp_http => Some((key.as_str(), "HTTP")),
                        _ => None,
                    },
                    ResolvedMcpEntry::Reference(_) => None,
                })
                .collect()
        })
        .unwrap_or_default();
    refused_mcps.sort_unstable();
    if ignored.is_empty() && sandbox_mcps.is_empty() && refused_mcps.is_empty() {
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
            format!(
                "{key}: only LLM uses on the API read it; an ACP agent takes `model` and \
                 `reasoning_effort` from [run.agent.acp]."
            )
        })
        .collect();
    details.extend(sandbox_mcps.iter().map(|key| {
        format!(
            "[run.agent.mcps.{key}]: a `sandbox` transport is not offered to ACP agents, which \
             cannot be told about a server Fabro starts in the sandbox."
        )
    }));
    details.extend(refused_mcps.iter().map(|(key, transport)| {
        format!(
            "[run.agent.mcps.{key}]: the agent does not advertise MCP over {transport}, so this \
             server is not offered to it."
        )
    }));
    let count = ignored.len() + sandbox_mcps.len() + refused_mcps.len();
    check(
        "API-only settings",
        CheckStatus::Warning,
        format!(
            "{count} setting{} ignored on ACP",
            if count == 1 { "" } else { "s" }
        ),
        details,
        Some(
            "Set the agent's model and reasoning effort in [run.agent.acp] (`model`, \
             `reasoning_effort`), and give it MCP servers over a transport it takes (stdio, or \
             HTTP or SSE when it advertises them); or remove these settings."
                .to_string(),
        ),
    )
}

#[cfg(test)]
mod tests {
    use fabro_acp::test_support::ScriptedAcpAgent;
    use fabro_tool::mcp_route::LocalServer;
    use fabro_types::settings::run::{AcpAgentSettings, McpServerSettings};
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

    /// A server listening on loopback TCP, with `public_url` as its
    /// `server.api.url`.
    fn tcp_server(public_url: Option<&str>) -> ServerReach {
        ServerReach {
            address:   Ok(ServerAddress {
                local:       LocalServer::Http("http://127.0.0.1:32276".to_string()),
                public_url:  public_url.map(str::to_string),
                sandbox_url: None,
            }),
            read_from: "The server's address is [server.listen].".to_string(),
        }
    }

    /// A server on its default Unix socket, with no `server.api.url`.
    fn socket_server() -> ServerReach {
        ServerReach {
            address:   Ok(ServerAddress {
                local:       LocalServer::UnixSocket(PathBuf::from("/home/user/.fabro/fabro.sock")),
                public_url:  None,
                sandbox_url: None,
            }),
            read_from: "The server's address is [server.listen].".to_string(),
        }
    }

    fn http_agent_info() -> AgentInfo {
        let mut info = AgentInfo::default();
        info.mcp_http = true;
        info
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
            section(&RunNamespace::default(), &tcp_server(None), lookup)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn the_default_model_and_effort_are_checked_against_what_the_agent_offers() {
        let agent = ScriptedAcpAgent::new()
            .mcp_capabilities(true, false)
            .models(&[("sonnet", "Sonnet"), ("opus", "Opus")], "sonnet")
            .efforts(&["low", "high"], "low")
            .efforts_for_model("opus", &["medium", "max"]);
        let mut settings = agent.settings();
        settings.model = Some("opus".to_string());
        settings.reasoning_effort = Some("high".to_string());
        let mut run = acp_run(Some(settings));
        run.model.name = Some("gpt-5".to_string());
        run.environment.provider = fabro_types::SandboxProviderKind::LOCAL;
        let section = section(&run, &tcp_server(None), lookup)
            .await
            .expect("an ACP section");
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
              • session/load: no
              • Session modes: none
              • Models: sonnet, opus (current: sonnet)
              • Reasoning efforts: low, high (current: low)
          [✓] Default model (opus)
              • Fabro selects `opus` when a session opens.
          [!] Default reasoning effort (the agent offers no `high` reasoning effort)
              • Sessions run on the agent's own reasoning effort.
              • Offered: medium, max
          [✓] Fabro run tools (not offered to workflow nodes)
              • [run.agent] fabro_tools is off.
          [✓] Ask Fabro tools (http)
              • auto picks http: the agent advertises MCP over HTTP.
              • The agent starts on this machine and reaches http://127.0.0.1:32276.
              • The server's address is [server.listen].
          [!] API-only settings (1 setting ignored on ACP)
              • [run.model] name: only LLM uses on the API read it; an ACP agent takes `model` and `reasoning_effort` from [run.agent.acp].

        Found issues in 2 categories.

        Warnings:
          • Default reasoning effort — Set [run.agent.acp] reasoning_effort to a reasoning effort the agent offers, or remove it.
          • API-only settings — Set the agent's model and reasoning effort in [run.agent.acp] (model, reasoning_effort), and give it MCP servers over a transport it takes (stdio, or HTTP or SSE when it advertises them); or remove these settings.
        ");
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
        let section = section(&run, &tcp_server(None), lookup)
            .await
            .expect("an ACP section");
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
              • Models: none offered
              • Reasoning efforts: none offered
          [✓] Read-only mode (plan)
              • Ask Fabro selects `plan` before its first turn.
          [✓] Fabro run tools (http)
              • auto picks http: the agent advertises MCP over HTTP.
              • The agent starts on this machine and reaches http://127.0.0.1:32276.
              • The server's address is [server.listen].
          [✓] Ask Fabro tools (http)
              • auto picks http: the agent advertises MCP over HTTP.
              • The agent starts on this machine and reaches http://127.0.0.1:32276.
              • The server's address is [server.listen].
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
        let section = section(&run, &tcp_server(None), lookup)
            .await
            .expect("an ACP section");
        insta::assert_snapshot!(render(section), @r#"
        Fabro Doctor

          [✗] Agent command (`no-such-acp-agent` not found on PATH)
              • Checked on this machine only; a sandbox image is not checked.
          [✗] Fabro run tools (not offered)
              • `fabro_mcp = "http"`, but a `daytona` sandbox has no route to the Fabro server's host; set `server.api.sandbox_url` to an address the sandbox reaches (and, when the server listens on a Unix s…
              • The server's address is [server.listen].
          [✗] Ask Fabro tools (not offered)
              • `fabro_mcp = "http"`, but a `daytona` sandbox has no route to the Fabro server's host; set `server.api.sandbox_url` to an address the sandbox reaches (and, when the server listens on a Unix s…
              • The server's address is [server.listen].
          [!] API-only settings (3 settings ignored on ACP)
              • [run.model] name: only LLM uses on the API read it; an ACP agent takes `model` and `reasoning_effort` from [run.agent.acp].
              • [run.model.controls] reasoning_effort: only LLM uses on the API read it; an ACP agent takes `model` and `reasoning_effort` from [run.agent.acp].
              • [run.agent.mcps.browser]: a `sandbox` transport is not offered to ACP agents, which cannot be told about a server Fabro starts in the sandbox.

        Found issues in 4 categories.

        Errors:
          • Agent command — Install no-such-acp-agent, or set [run.agent.acp] command to its full path.
          • Fabro run tools — Set server.api.sandbox_url to an address the sandbox reaches; a server on a Unix socket must also listen on TCP ([server.listen] type = "tcp") or sit behind a proxy at that address.
          • Ask Fabro tools — Set server.api.sandbox_url to an address the sandbox reaches; a server on a Unix socket must also listen on TCP ([server.listen] type = "tcp") or sit behind a proxy at that address.

        Warnings:
          • API-only settings — Set the agent's model and reasoning effort in [run.agent.acp] (model, reasoning_effort), and give it MCP servers over a transport it takes (stdio, or HTTP or SSE when it advertises them); or remove these settings.
        "#);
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
            &tcp_server(Some("https://fabro.example.com")),
            &lookup,
        )
        .await;
        insta::assert_snapshot!(
            render(CheckSection { title: "ACP agent".into(), checks }),
            @"
        Fabro Doctor

          [!] Fabro run tools (stdio)
              • auto picks stdio: the agent does not advertise MCP over HTTP.
              • `fabro mcp start --run <id>` needs `fabro` on the sandbox image's PATH (not checked).
              • A `docker` sandbox must reach https://fabro.example.com; doctor does not try that route.
              • The server's address is [server.listen].
          [!] Ask Fabro tools (stdio)
              • auto picks stdio: the agent does not advertise MCP over HTTP.
              • `fabro mcp start --run <id>` needs `fabro` on the sandbox image's PATH (not checked).
              • A `docker` sandbox must reach https://fabro.example.com; doctor does not try that route.
              • The server's address is [server.listen].

        Found issues in 2 categories.

        Warnings:
          • Fabro run tools — Install fabro in the sandbox image, or use an agent that takes HTTP MCP.
          • Ask Fabro tools — Install fabro in the sandbox image, or use an agent that takes HTTP MCP.
        "
        );
    }

    #[tokio::test]
    async fn an_agent_that_fails_its_handshake_says_so() {
        let agent = ScriptedAcpAgent::new().refuse_session("not logged in");
        let run = acp_run(Some(agent.settings()));
        let section = section(&run, &tcp_server(None), lookup)
            .await
            .expect("an ACP section");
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
          [!] Ask Fabro tools (unchecked)
              • The agent did not answer, so its HTTP MCP support is unknown.
              • If it takes HTTP MCP: http, at http://127.0.0.1:32276.
              • If it does not: stdio, through this Fabro executable.
              • The server's address is [server.listen].
          [✓] API-only settings (none set)

        Found issues in 2 categories.

        Errors:
          • Handshake — Run the agent's command by hand and check that it speaks ACP on stdio and is logged in.

        Warnings:
          • Ask Fabro tools — Fix the agent's handshake, then run fabro doctor again.
        ");
    }

    /// The default deployment (a server on a Unix socket, Docker sandboxes,
    /// no `server.api.url`) offers the tools nowhere, and doctor says so.
    #[tokio::test]
    async fn a_unix_socket_server_and_docker_sandboxes_reach_no_tools() {
        let agent = ScriptedAcpAgent::new();
        let mut run = acp_run(Some(agent.settings()));
        run.agent.fabro_tools = true;
        run.environment.provider = fabro_types::SandboxProviderKind::DOCKER;
        let checks = run_tools(
            &run,
            Some(&Ok(http_agent_info())),
            &socket_server(),
            &lookup,
        )
        .await;
        insta::assert_snapshot!(
            render(CheckSection { title: "ACP agent".into(), checks }),
            @r#"
        Fabro Doctor

          [✗] Fabro run tools (not offered)
              • neither HTTP nor the stdio bridge reaches the server from the sandbox: the Fabro server listens on a Unix socket, which the sandbox cannot reach; set `server.api.sandbox_url` to an address th…
              • The server's address is [server.listen].
          [✗] Ask Fabro tools (not offered)
              • neither HTTP nor the stdio bridge reaches the server from the sandbox: the Fabro server listens on a Unix socket, which the sandbox cannot reach; set `server.api.sandbox_url` to an address th…
              • The server's address is [server.listen].

        Found issues in 2 categories.

        Errors:
          • Fabro run tools — Set server.api.sandbox_url to an address the sandbox reaches; a server on a Unix socket must also listen on TCP ([server.listen] type = "tcp") or sit behind a proxy at that address.
          • Ask Fabro tools — Set server.api.sandbox_url to an address the sandbox reaches; a server on a Unix socket must also listen on TCP ([server.listen] type = "tcp") or sit behind a proxy at that address.
        "#
        );
    }

    /// `fabro_tools` off and `fabro_mcp = "off"`: neither consumer gets
    /// tools, and doctor does not claim Ask Fabro's are offered.
    #[tokio::test]
    async fn fabro_mcp_off_turns_off_ask_fabros_tools_too() {
        let agent = ScriptedAcpAgent::new();
        let mut settings = agent.settings();
        settings.fabro_mcp = Some(FabroMcpMode::Off);
        let run = acp_run(Some(settings));
        let checks = run_tools(
            &run,
            Some(&Ok(http_agent_info())),
            &tcp_server(None),
            &lookup,
        )
        .await;
        insta::assert_snapshot!(
            render(CheckSection { title: "ACP agent".into(), checks }),
            @r#"
        Fabro Doctor

          [✓] Fabro run tools (not offered to workflow nodes)
              • [run.agent] fabro_tools is off.
          [✓] Ask Fabro tools (off)
              • [run.agent.acp] fabro_mcp = "off": the agent gets none of Ask Fabro's two read-only tools.

        All checks passed.
        "#
        );
    }

    /// A loopback server reached through the Docker alias works on Docker
    /// Desktop only: a caution, not a pass. An agent whose handshake failed
    /// is not guessed onto stdio.
    #[tokio::test]
    async fn a_loopback_server_is_cautioned_and_an_unknown_agent_is_not_guessed() {
        let agent = ScriptedAcpAgent::new();
        let mut run = acp_run(Some(agent.settings()));
        run.agent.fabro_tools = true;
        run.environment.provider = fabro_types::SandboxProviderKind::DOCKER;
        let checks = run_tools(
            &run,
            Some(&Ok(http_agent_info())),
            &tcp_server(None),
            &lookup,
        )
        .await;
        let unknown = run_tools(
            &run,
            Some(&Err("not logged in".to_string())),
            &tcp_server(None),
            &lookup,
        )
        .await;
        insta::assert_snapshot!(
            render(CheckSection { title: "ACP agent".into(), checks: vec![checks[0].clone(), unknown[0].clone()] }),
            @"
        Fabro Doctor

          [!] Fabro run tools (http)
              • auto picks http: the agent advertises MCP over HTTP.
              • A `docker` sandbox must reach http://host.docker.internal:32276; doctor does not try that route.
              • The server's address is [server.listen].
              • Caution: the server listens on loopback (`http://127.0.0.1:32276`), which a container reaches through `host.docker.internal` on Docker Desktop but not on a Linux Docker host; there, listen on…
          [!] Fabro run tools (unchecked)
              • The agent did not answer, so its HTTP MCP support is unknown.
              • If it takes HTTP MCP: http, at http://host.docker.internal:32276.
              • If it does not: stdio, if `fabro` is on the sandbox image's PATH.
              • The server's address is [server.listen].

        Found issues in 2 categories.

        Warnings:
          • Fabro run tools — On a Linux Docker host, listen on an address the Docker bridge reaches, or set server.api.sandbox_url.
          • Fabro run tools — Fix the agent's handshake, then run fabro doctor again.
        "
        );
    }

    /// An HTTP `[run.agent.mcps]` entry the agent does not take is named.
    #[test]
    fn an_http_mcp_server_the_agent_does_not_take_is_named() {
        let mut run = acp_run(None);
        run.agent.mcps.insert(
            "docs".to_string(),
            ResolvedMcpEntry::Resolved(McpServerSettings {
                name:                 "docs".to_string(),
                transport:            McpTransport::Http {
                    protocol: McpHttpProtocol::StreamableHttp,
                    url:      "https://docs.example.com/mcp".to_string(),
                    headers:  std::collections::HashMap::new(),
                },
                current_dir:          None,
                clear_env:            false,
                startup_timeout_secs: 10,
                tool_timeout_secs:    60,
            }),
        );
        let refused = api_only_settings(&run, Some(&AgentInfo::default()));
        assert_eq!(refused.status, CheckStatus::Warning);
        assert!(
            refused.details.iter().any(|detail| detail
                .text
                .contains("[run.agent.mcps.docs]: the agent does not advertise MCP over HTTP")),
            "{:?}",
            refused.details
        );
        assert_eq!(
            api_only_settings(&run, Some(&http_agent_info())).status,
            CheckStatus::Pass
        );
        assert_eq!(api_only_settings(&run, None).status, CheckStatus::Pass);
    }
}
