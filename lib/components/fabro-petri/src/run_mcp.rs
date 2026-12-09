//! Fabro's run tools for a Petri run's ACP agents: the run's MCP endpoint,
//! offered through Petri's `HostMcpServers` capability.
//!
//! A native agent session gets the run tools as `HostTools`
//! ([`crate::host_tools`]); an ACP agent owns its tools, so the run offers
//! them as an MCP server in the session's `session/new` instead, named
//! [`fabro_tool::MCP_SERVER_NAME`]. Both are gated the same way: the run's
//! `[run.agent] fabro_tools` and a token the server issued for the run (here
//! the run's `mcp:run_tools` token, which no route but this run's
//! `/api/v1/runs/{id}/mcp` endpoint accepts). The tools behind it are a
//! native agent's: like `HostTools`, they can find, read and act on other
//! runs, not only this one.
//!
//! # Transport and reach
//!
//! Petri asks once per session, after the agent's `initialize`, with the
//! MCP transports the agent advertised and the scope's environment. The
//! transport, and how the agent's environment reaches the server, are
//! [`fabro_tool::mcp_route`]'s, the one decision Ask Fabro and `fabro doctor`
//! share: [`place_of_env`] says where the scope runs (a host
//! scope, or a sandbox reaching the host at `ExecEnv::host_address`), and a
//! sandbox's stdio bridge needs a probe that finds `fabro` on its `PATH`.
//!
//! What is not offered is withheld with a reason: the node puts it on its
//! stderr once and in its `attractor.acp.mcp` event, under the transport
//! `fabro_mcp` asked for. The token is declared sensitive, so Petri masks it
//! in every log and event.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fabro_tool::mcp_route::{
    self, Decision, Endpoint, FabroProbe, ON_PATH_SCRIPT, Place, Route, ServerAddress,
};
use fabro_types::RunId;
use fabro_types::settings::run::FabroMcpMode;
use petri_attractor_steps::acp::{AcpMcpServer, McpDrop};
use petri_attractor_steps::host_mcp::{HostMcpContext, HostMcpOffer, HostMcpServers};
use petri_runtime::executor::{ExecEnv, ProcessSpec};
use tracing::debug;

/// How long the sandbox probe for a `fabro` binary may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Where a process in `env` runs: on the host when the scope shares the
/// host's file system, else in a sandbox that reaches the host at the
/// address the environment gives, or not at all.
pub fn place_of_env(env: &dyn ExecEnv) -> Place {
    if env.shares_host_filesystem() {
        return Place::Host;
    }
    Place::Sandbox {
        host_address: env
            .host_address()
            .map(str::to_owned)
            .map_err(|_| "the sandbox has no route to the Fabro server's host".to_owned()),
    }
}

/// Everything the capability needs to offer one run's tools.
#[derive(Clone)]
pub struct RunMcp {
    pub run_id:  RunId,
    /// The run's `mcp:run_tools` token.
    pub token:   String,
    pub mode:    FabroMcpMode,
    pub address: ServerAddress,
    /// The worker's own executable, for the stdio bridge on a host scope.
    pub fabro:   Option<PathBuf>,
}

impl std::fmt::Debug for RunMcp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunMcp")
            .field("run_id", &self.run_id)
            .field("mode", &self.mode)
            .field("address", &self.address)
            .field("fabro", &self.fabro)
            .finish_non_exhaustive()
    }
}

/// The `HostMcpServers` capability offering `run`'s tools to every ACP
/// agent node of the run; nothing when the mode is `off`.
#[must_use]
pub fn capability(run: RunMcp) -> HostMcpServers {
    let run = Arc::new(run);
    HostMcpServers::new().with(move |context: HostMcpContext| {
        let run = Arc::clone(&run);
        async move { offer(&run, &context).await }
    })
}

/// What `run` offers the session `context` names.
pub async fn offer(run: &RunMcp, context: &HostMcpContext) -> HostMcpOffer {
    let name = fabro_tool::MCP_SERVER_NAME;
    if context.run.as_str() != run.run_id.to_string() {
        tracing::error!(
            run = %context.run,
            mcp_run_id = %run.run_id,
            node = %context.node,
            "the Petri run key is not the run the Fabro MCP token serves; the session gets no run tools"
        );
        return HostMcpOffer::default();
    }
    let env = context.env.as_ref();
    let place = place_of_env(env);
    let decision = mcp_route::choose(
        Route {
            mode:           run.mode,
            agent_http:     context.support.http,
            address:        &run.address,
            place:          &place,
            own_executable: run.fabro.as_deref(),
        },
        || async move {
            if on_path(env, "fabro").await {
                FabroProbe::Found
            } else {
                FabroProbe::Missing
            }
        },
    )
    .await;
    debug!(
        run = %context.run,
        node = %context.node,
        mode = %run.mode,
        decision = ?decision,
        "Fabro's run tools for an ACP agent session"
    );
    match decision {
        Decision::Off => HostMcpOffer::default(),
        Decision::Offer(transport) => HostMcpOffer {
            servers:   vec![acp_server(
                transport.endpoint(&run.run_id.to_string(), &run.token),
            )],
            sensitive: vec![run.token.clone()],
            withheld:  Vec::new(),
        },
        Decision::Withheld(reason) => HostMcpOffer {
            servers:   Vec::new(),
            sensitive: Vec::new(),
            withheld:  vec![McpDrop::new(name, run.mode.to_string(), reason)],
        },
    }
}

fn acp_server(endpoint: Endpoint) -> AcpMcpServer {
    match endpoint {
        Endpoint::Http { name, url, headers } => AcpMcpServer::Http { name, url, headers },
        Endpoint::Stdio {
            name,
            command,
            args,
            env,
        } => AcpMcpServer::Stdio {
            name,
            command,
            args,
            env,
        },
    }
}

/// Whether `program` is on `env`'s `PATH`. The name is the script's
/// argument, never part of it.
async fn on_path(env: &dyn ExecEnv, program: &str) -> bool {
    let spec = ProcessSpec::new("sh", &["-c", ON_PATH_SCRIPT, "sh", program])
        .with_timeout(Some(PROBE_TIMEOUT));
    let Ok(mut handle) = env.spawn(spec).await else {
        return false;
    };
    handle
        .wait()
        .await
        .is_ok_and(|status| status.code == Some(0))
}
