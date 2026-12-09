//! Fabro's run tools for a Petri run's ACP agents: the run's MCP endpoint,
//! offered through Petri's `HostMcpServers` capability.
//!
//! A native agent session gets the run tools as `HostTools`
//! ([`crate::host_tools`]); an ACP agent owns its tools, so the run offers
//! them as an MCP server in the session's `session/new` instead, named
//! [`fabro_tool::MCP_SERVER_NAME`]. Both are gated the same way: the run's
//! `[run.agent] fabro_tools` and a token the server issued for the run (here
//! the run's `mcp:run_tools` token, which the server's
//! `/api/v1/runs/{id}/mcp` endpoint, and no other route, accepts for this
//! run alone).
//!
//! # Transport
//!
//! Petri asks once per session, after the agent's `initialize`, with the
//! MCP transports the agent advertised and the scope's environment. The run's
//! `[run.agent.acp] fabro_mcp` picks:
//!
//! - `http`: the endpoint, with the token as a bearer header, when the agent's
//!   environment reaches the server ([`ServerAddress::for_env`]);
//! - `stdio`: `fabro mcp start --run <id> --server <server>` with the token in
//!   `FABRO_MCP_TOKEN`, a bridge that forwards each JSON-RPC message to the
//!   same endpoint (so the endpoint is the one place a token is checked). On a
//!   host scope the command is the worker's own executable and the server the
//!   worker's own target (a Unix socket works); in a sandbox it is `fabro` when
//!   a probe finds it on the sandbox's `PATH`, and the server the address the
//!   sandbox reaches;
//! - `auto` (the default): http when the agent advertises it and the server is
//!   reachable, else stdio when possible, else nothing;
//! - `off`: nothing, silently.
//!
//! What is not offered is withheld with a reason: the node puts it on its
//! stderr once and in its `attractor.acp.mcp` event. The token is declared
//! sensitive, so Petri masks it in every log and event.
//!
//! # Reaching the server
//!
//! A host scope reaches the server at the worker's own target. A sandbox
//! reaches it at `server.api.url` when the operator set one (the server's
//! public origin), else at the server's TCP port on the address the
//! sandbox's provider gives for the host (`ExecEnv::host_address`:
//! `host.docker.internal` on Docker). A server on a Unix socket, or a sandbox
//! with no route to the host (Daytona) without `server.api.url`, gets no
//! http and no sandbox stdio.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fabro_static::EnvVars;
use fabro_types::RunId;
use fabro_types::settings::run::FabroMcpMode;
use petri_attractor_steps::acp::{AcpMcpServer, McpDrop};
use petri_attractor_steps::host_mcp::{HostMcpContext, HostMcpOffer, HostMcpServers};
use petri_runtime::executor::{ExecEnv, ProcessSpec};
use tracing::debug;

/// How long the sandbox probe for a `fabro` binary may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Where the worker reaches the Fabro server, and the public origin an
/// operator configured for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerAddress {
    /// The worker's own server target.
    pub local:      LocalServer,
    /// `server.api.url`: the origin the server is reachable at from
    /// elsewhere, when configured.
    pub public_url: Option<String>,
}

/// The worker's own server target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalServer {
    /// An http(s) origin, such as `http://127.0.0.1:32276`.
    Http(String),
    /// A Unix socket path.
    UnixSocket(PathBuf),
}

/// Where a process that wants the server runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// On the server's own machine (a host scope).
    Host,
    /// In a sandbox, which reaches the host at this address, or cannot,
    /// for this reason.
    Sandbox {
        host_address: Result<String, String>,
    },
}

impl Place {
    /// Where a process in `env` runs.
    pub fn of_env(env: &dyn ExecEnv) -> Self {
        if env.shares_host_filesystem() {
            return Self::Host;
        }
        Self::Sandbox {
            host_address: env
                .host_address()
                .map(str::to_owned)
                .map_err(|_| "the sandbox has no route to the Fabro server's host".to_owned()),
        }
    }

    /// Where a process in a sandbox of the provider `kind` runs, as Petri's
    /// sandbox layer infers it: the host provider (`local` in Fabro's record,
    /// `host` in Petri's) is the host; a local
    /// Docker daemon reaches the host at `host.docker.internal`, a remote one
    /// at `PETRI_SANDBOX_DOCKER_HOST_ADDRESS`; Daytona has no route.
    pub fn of_provider(kind: &str, lookup: impl Fn(&str) -> Option<String>) -> Self {
        let configured = lookup(EnvVars::PETRI_SANDBOX_DOCKER_HOST_ADDRESS)
            .filter(|address| !address.trim().is_empty());
        let host_address = match kind {
            // Fabro's record names the host provider `local`; Petri's,
            // `host`.
            "host" | "local" => return Self::Host,
            "docker" => {
                if let Some(address) = configured {
                    Ok(address)
                } else {
                    let docker_host = lookup(EnvVars::DOCKER_HOST).unwrap_or_default();
                    let docker_host = docker_host.trim();
                    if docker_host.is_empty()
                        || docker_host.starts_with("unix://")
                        || docker_host.starts_with("npipe://")
                    {
                        Ok("host.docker.internal".to_owned())
                    } else {
                        Err("the Docker daemon is remote and \
                             `PETRI_SANDBOX_DOCKER_HOST_ADDRESS` is not set"
                            .to_owned())
                    }
                }
            }
            other => Err(format!(
                "a `{other}` sandbox has no route to the Fabro server's host"
            )),
        };
        Self::Sandbox { host_address }
    }
}

impl ServerAddress {
    /// The server origin a process in `env` reaches, or why there is none.
    pub fn for_env(&self, env: &dyn ExecEnv) -> Result<String, String> {
        self.origin(&Place::of_env(env))
    }

    /// The server origin a process at `place` reaches, or why there is
    /// none: on the host, the server's own target (`server.api.url` when the
    /// server is on a Unix socket); in a sandbox, `server.api.url`, else the
    /// server's port on the host address the sandbox uses.
    pub fn origin(&self, place: &Place) -> Result<String, String> {
        let Place::Sandbox { host_address } = place else {
            return match &self.local {
                LocalServer::Http(origin) => Ok(trim(origin)),
                LocalServer::UnixSocket(_) => match &self.public_url {
                    Some(url) => Ok(trim(url)),
                    None => Err("the Fabro server listens on a Unix socket, which HTTP MCP \
                                 cannot reach"
                        .into()),
                },
            };
        };
        if let Some(url) = &self.public_url {
            return Ok(trim(url));
        }
        let LocalServer::Http(origin) = &self.local else {
            return Err(
                "the Fabro server listens on a Unix socket, which the sandbox cannot \
                        reach; set `server.api.url` to an address the sandbox reaches"
                    .into(),
            );
        };
        let host = host_address.as_ref().map_err(|reason| {
            format!("{reason}; set `server.api.url` to an address the sandbox reaches")
        })?;
        rehost(origin, host).ok_or_else(|| format!("cannot read the server origin `{origin}`"))
    }
}

/// `origin` with its host replaced by `host` when it names a loopback or
/// unspecified address (one only the host itself can use); otherwise
/// unchanged.
fn rehost(origin: &str, host: &str) -> Option<String> {
    let (scheme, rest) = origin.split_once("://")?;
    let authority = rest.split('/').next().unwrap_or(rest);
    let (name, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (name, after) = bracketed.split_once(']')?;
        (name, after.strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((name, port)) => (name, Some(port)),
            None => (authority, None),
        }
    };
    let local = matches!(name, "127.0.0.1" | "localhost" | "0.0.0.0" | "::1" | "::");
    if !local {
        return Some(trim(origin));
    }
    Some(match port {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    })
}

fn trim(origin: &str) -> String {
    origin.trim_end_matches('/').to_owned()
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
    if run.mode == FabroMcpMode::Off {
        return HostMcpOffer::default();
    }
    let env = context.env.as_ref();
    let origin = run.address.for_env(env);
    let http = || -> Result<AcpMcpServer, String> {
        let origin = origin.clone()?;
        if !context.support.http {
            return Err("the agent does not advertise http MCP support".into());
        }
        Ok(AcpMcpServer::Http {
            name:    name.to_owned(),
            url:     format!(
                "{origin}{}",
                fabro_tool::run_mcp_path(&run.run_id.to_string())
            ),
            headers: vec![("Authorization".into(), format!("Bearer {}", run.token))],
        })
    };
    let chosen = match run.mode {
        FabroMcpMode::Off => unreachable!("handled above"),
        FabroMcpMode::Http => http().map_err(|reason| format!("fabro_mcp = \"http\": {reason}")),
        FabroMcpMode::Stdio => stdio(run, env, origin.clone())
            .await
            .map_err(|reason| format!("fabro_mcp = \"stdio\": {reason}")),
        FabroMcpMode::Auto => match http() {
            Ok(server) => Ok(server),
            Err(http_reason) => stdio(run, env, origin.clone())
                .await
                .map_err(|stdio_reason| {
                    format!("no http ({http_reason}); no stdio ({stdio_reason})")
                }),
        },
    };
    debug!(
        run = %context.run,
        node = %context.node,
        mode = %run.mode,
        offered = ?chosen.as_ref().map(AcpMcpServer::transport).ok(),
        "Fabro's run tools for an ACP agent session"
    );
    match chosen {
        Ok(server) => HostMcpOffer {
            servers:   vec![server],
            sensitive: vec![run.token.clone()],
            withheld:  Vec::new(),
        },
        Err(reason) => HostMcpOffer {
            servers:   Vec::new(),
            sensitive: Vec::new(),
            withheld:  vec![McpDrop::new(name, "fabro", reason)],
        },
    }
}

/// The stdio bridge for `env`, or why there is none.
async fn stdio(
    run: &RunMcp,
    env: &dyn ExecEnv,
    origin: Result<String, String>,
) -> Result<AcpMcpServer, String> {
    let (command, server) = if env.shares_host_filesystem() {
        let Some(fabro) = &run.fabro else {
            return Err("the worker's own executable is unknown".into());
        };
        let server = match &run.address.local {
            LocalServer::Http(origin) => trim(origin),
            LocalServer::UnixSocket(path) => path.display().to_string(),
        };
        (fabro.display().to_string(), server)
    } else {
        let origin = origin?;
        if !on_path(env, "fabro").await {
            return Err("no `fabro` binary on the sandbox's PATH".into());
        }
        ("fabro".to_owned(), origin)
    };
    Ok(AcpMcpServer::Stdio {
        name: fabro_tool::MCP_SERVER_NAME.to_owned(),
        command,
        args: vec![
            "mcp".into(),
            "start".into(),
            "--run".into(),
            run.run_id.to_string(),
            "--server".into(),
            server,
        ],
        env: vec![(EnvVars::FABRO_MCP_TOKEN.to_owned(), run.token.clone())],
    })
}

/// Whether `program` is on `env`'s `PATH`.
async fn on_path(env: &dyn ExecEnv, program: &str) -> bool {
    let spec = ProcessSpec::new("sh", &["-c", &format!("command -v {program}")])
        .with_timeout(Some(PROBE_TIMEOUT));
    let Ok(mut handle) = env.spawn(spec).await else {
        return false;
    };
    handle
        .wait()
        .await
        .is_ok_and(|status| status.code == Some(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loopback_origin_is_rehosted_and_any_other_kept() {
        assert_eq!(
            rehost("http://127.0.0.1:32276", "host.docker.internal").as_deref(),
            Some("http://host.docker.internal:32276")
        );
        assert_eq!(
            rehost("http://0.0.0.0:80/", "host.docker.internal").as_deref(),
            Some("http://host.docker.internal:80")
        );
        assert_eq!(
            rehost("http://[::1]:9", "10.0.0.1").as_deref(),
            Some("http://10.0.0.1:9")
        );
        assert_eq!(
            rehost("https://fabro.example.com/", "host.docker.internal").as_deref(),
            Some("https://fabro.example.com")
        );
        assert_eq!(rehost("not a url", "h"), None);
    }

    #[test]
    fn the_origin_depends_on_where_the_process_runs() {
        let tcp = ServerAddress {
            local:      LocalServer::Http("http://127.0.0.1:32276".into()),
            public_url: None,
        };
        let socket = ServerAddress {
            local:      LocalServer::UnixSocket("/tmp/fabro.sock".into()),
            public_url: None,
        };
        let public = ServerAddress {
            public_url: Some("https://fabro.example.com/".into()),
            ..socket.clone()
        };
        let docker = Place::of_provider("docker", |_| None);
        let daytona = Place::of_provider("daytona", |_| None);
        assert_eq!(Place::of_provider("host", |_| None), Place::Host);
        assert_eq!(Place::of_provider("local", |_| None), Place::Host);
        assert_eq!(
            tcp.origin(&Place::Host).as_deref(),
            Ok("http://127.0.0.1:32276")
        );
        assert_eq!(
            tcp.origin(&docker).as_deref(),
            Ok("http://host.docker.internal:32276")
        );
        assert!(tcp.origin(&daytona).unwrap_err().contains("server.api.url"));
        assert!(socket.origin(&Place::Host).is_err());
        assert!(socket.origin(&docker).unwrap_err().contains("Unix socket"));
        assert_eq!(
            public.origin(&daytona).as_deref(),
            Ok("https://fabro.example.com")
        );
        let remote = Place::of_provider("docker", |name| {
            (name == EnvVars::DOCKER_HOST).then(|| "tcp://10.0.0.5:2376".to_owned())
        });
        assert!(
            tcp.origin(&remote)
                .unwrap_err()
                .contains("PETRI_SANDBOX_DOCKER_HOST_ADDRESS")
        );
        let configured = Place::of_provider("docker", |name| {
            (name == EnvVars::PETRI_SANDBOX_DOCKER_HOST_ADDRESS).then(|| "10.0.0.1".to_owned())
        });
        assert_eq!(
            tcp.origin(&configured).as_deref(),
            Ok("http://10.0.0.1:32276")
        );
    }
}
