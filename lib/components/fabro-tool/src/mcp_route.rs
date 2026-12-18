//! How an ACP agent reaches Fabro's run tools over MCP: the address of the
//! Fabro server a process reaches from where it runs, and the transport
//! `[run.agent.acp] fabro_mcp` picks for it.
//!
//! One decision, three callers: a workflow run's ACP agent nodes
//! (`fabro-petri`), Ask Fabro on ACP (`fabro-server`) and `fabro doctor`
//! (`fabro-cli`). Each says where the agent runs ([`Place`]), where the
//! server listens ([`ServerAddress`]), whether the agent takes HTTP MCP, and
//! how to look for a `fabro` binary there; [`choose`] answers the same way
//! for all three, so what doctor reports is what a run does.
//!
//! # Reaching the server
//!
//! A process on the server's machine (a host scope) reaches the server at
//! its own target, a Unix socket included (only the stdio bridge can use a
//! socket). A process in a sandbox reaches it at `server.api.url` when the
//! operator set one, else at the server's TCP port on the address the
//! sandbox's provider gives for the host (`host.docker.internal` on a local
//! Docker daemon). A server on a Unix socket, or a sandbox with no route to
//! the host (Daytona), needs `server.api.url`: no HTTP and no stdio bridge
//! in the sandbox without it, since the bridge forwards over HTTP too.
//!
//! # Transport
//!
//! - `http`: the run's endpoint, when the agent takes HTTP MCP and the server
//!   is reachable from where it runs;
//! - `stdio`: `fabro mcp start --run <id> --server <server>`, a bridge that
//!   forwards each message to the same endpoint; on a host scope the command is
//!   the server's (or worker's) own executable, in a sandbox `fabro` when a
//!   probe finds it on the sandbox's `PATH`;
//! - `auto` (the default): http when it works, else stdio, else nothing;
//! - `off`: nothing, silently.

use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};

use fabro_static::EnvVars;
use fabro_types::settings::run::FabroMcpMode;

use crate::dispatch::{MCP_SERVER_NAME, run_mcp_path};

/// Where the Fabro server listens, and the public origin an operator
/// configured for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerAddress {
    /// The server's own target.
    pub local:       LocalServer,
    /// `server.api.url`: the origin the server is reachable at from
    /// elsewhere, when configured.
    pub public_url:  Option<String>,
    /// `server.api.sandbox_url`: the origin a sandbox reaches the server
    /// at, when it is not the public one.
    pub sandbox_url: Option<String>,
}

/// The server's own target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalServer {
    /// An http(s) origin, such as `http://127.0.0.1:32276`.
    Http(String),
    /// A Unix socket path.
    UnixSocket(PathBuf),
}

impl LocalServer {
    /// The target as `fabro mcp start --server` takes it: the origin, or the
    /// socket's path.
    #[must_use]
    pub fn bridge_target(&self) -> String {
        match self {
            Self::Http(origin) => trim(origin),
            Self::UnixSocket(path) => path.display().to_string(),
        }
    }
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
    /// Where a process in a sandbox of the provider `kind` runs, as Petri's
    /// sandbox layer infers it: the host provider (`local` in Fabro's record,
    /// `host` in Petri's) is the host; a local Docker daemon reaches the host
    /// at `host.docker.internal`, a remote one (`DOCKER_HOST` not a socket)
    /// at `PETRI_SANDBOX_DOCKER_HOST_ADDRESS`; Daytona has no route.
    pub fn of_provider(kind: &str, lookup: impl Fn(&str) -> Option<String>) -> Self {
        let configured = lookup(EnvVars::PETRI_SANDBOX_DOCKER_HOST_ADDRESS)
            .map(|address| address.trim().to_owned())
            .filter(|address| !address.is_empty());
        let host_address = match kind {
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
                        Ok(DOCKER_HOST_ALIAS.to_owned())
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

/// The name a local Docker daemon's containers reach the host by.
pub const DOCKER_HOST_ALIAS: &str = "host.docker.internal";

/// The advice every "the sandbox cannot reach the server" reason ends with.
const REACH_ADVICE: &str = "set `server.api.sandbox_url` to an address the sandbox reaches (and, \
                            when the server listens on a Unix socket, serve that address: \
                            `[server.listen] type = \"tcp\"`, or a proxy in front of the socket)";

impl ServerAddress {
    /// The server origin a process at `place` reaches, or why there is
    /// none: on the host, the server's own target (`server.api.url` when the
    /// server is on a Unix socket); in a sandbox, `server.api.sandbox_url`,
    /// else `server.api.url`, else the server's port on the host address the
    /// sandbox uses.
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
        if let Some(url) = self.sandbox_url.as_ref().or(self.public_url.as_ref()) {
            return Ok(trim(url));
        }
        let LocalServer::Http(origin) = &self.local else {
            return Err(format!(
                "the Fabro server listens on a Unix socket, which the sandbox cannot reach; \
                 {REACH_ADVICE}"
            ));
        };
        let host = host_address
            .as_ref()
            .map_err(|reason| format!("{reason}; {REACH_ADVICE}"))?;
        rehost(origin, host).ok_or_else(|| format!("cannot read the server origin `{origin}`"))
    }

    /// A caution when a sandbox at `place` reaches the server through the
    /// Docker host alias while the server listens on a loopback address: a
    /// Linux Docker host routes `host.docker.internal` to its bridge, where a
    /// loopback-bound server does not listen (Docker Desktop forwards it).
    #[must_use]
    pub fn loopback_caution(&self, place: &Place) -> Option<String> {
        let Place::Sandbox {
            host_address: Ok(host),
        } = place
        else {
            return None;
        };
        if self.sandbox_url.is_some() || self.public_url.is_some() || host != DOCKER_HOST_ALIAS {
            return None;
        }
        let LocalServer::Http(origin) = &self.local else {
            return None;
        };
        let (name, _) = authority(origin)?;
        matches!(name, "127.0.0.1" | "localhost" | "::1").then(|| {
            format!(
                "the server listens on loopback (`{}`), which a container reaches through \
                 `{DOCKER_HOST_ALIAS}` on Docker Desktop but not on a Linux Docker host; there, \
                 listen on an address the Docker bridge reaches (such as `0.0.0.0`) or set \
                 `server.api.sandbox_url`",
                trim(origin)
            )
        })
    }
}

/// Whether a client reaching `origin` should skip any configured proxy: the
/// origin names this host (a loopback address) or the Docker host alias,
/// which no proxy reaches. Any other origin is left to the proxy settings.
#[must_use]
pub fn is_local_origin(origin: &str) -> bool {
    authority(origin).is_some_and(|(name, _)| {
        matches!(name, "127.0.0.1" | "localhost" | "::1") || name == DOCKER_HOST_ALIAS
    })
}

/// `origin`'s host and port.
fn authority(origin: &str) -> Option<(&str, Option<&str>)> {
    let (_, rest) = origin.split_once("://")?;
    let authority = rest.split('/').next().unwrap_or(rest);
    if let Some(bracketed) = authority.strip_prefix('[') {
        let (name, after) = bracketed.split_once(']')?;
        return Some((name, after.strip_prefix(':')));
    }
    Some(match authority.rsplit_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (authority, None),
    })
}

/// `origin` with its host replaced by `host` when it names a loopback or
/// unspecified address (one only the host itself can use); otherwise
/// unchanged. An IPv6 `host` is bracketed.
fn rehost(origin: &str, host: &str) -> Option<String> {
    let (scheme, _) = origin.split_once("://")?;
    let (name, port) = authority(origin)?;
    let local = matches!(name, "127.0.0.1" | "localhost" | "0.0.0.0" | "::1" | "::");
    if !local {
        return Some(trim(origin));
    }
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    Some(match port {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    })
}

fn trim(origin: &str) -> String {
    origin.trim().trim_end_matches('/').to_owned()
}

/// What a look for a `fabro` binary in a sandbox found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FabroProbe {
    Found,
    Missing,
    /// Not looked for (`fabro doctor` cannot see a sandbox image).
    Unchecked,
}

/// The transport the run tools take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Transport {
    /// The run's endpoint at `origin`.
    Http { origin: String },
    /// `<command> mcp start --run <id> --server <server>`.
    Stdio {
        command: String,
        server:  String,
        /// Whether a probe found `command` where the agent runs (always on
        /// a host scope, which runs the server's own executable).
        checked: bool,
    },
}

impl Transport {
    /// The transport's name: `http` or `stdio`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Http { .. } => "http",
            Self::Stdio { .. } => "stdio",
        }
    }

    /// The MCP server for `run_id`'s tools over this transport, carrying
    /// `token`: as a bearer header over HTTP, in `FABRO_MCP_TOKEN` for the
    /// bridge.
    #[must_use]
    pub fn endpoint(&self, run_id: &str, token: &str) -> Endpoint {
        let name = MCP_SERVER_NAME.to_owned();
        match self {
            Self::Http { origin } => Endpoint::Http {
                name,
                url: format!("{origin}{}", run_mcp_path(run_id)),
                headers: vec![("Authorization".to_owned(), format!("Bearer {token}"))],
            },
            Self::Stdio {
                command, server, ..
            } => Endpoint::Stdio {
                name,
                command: command.clone(),
                args: vec![
                    "mcp".into(),
                    "start".into(),
                    "--run".into(),
                    run_id.to_owned(),
                    "--server".into(),
                    server.clone(),
                ],
                env: vec![(EnvVars::FABRO_MCP_TOKEN.to_owned(), token.to_owned())],
            },
        }
    }
}

/// The run tools' MCP server, in ACP's `mcpServers` shape; each caller maps
/// it onto its own ACP client's type. Its `Debug` names it and its
/// transport only: a header or env value carries the token.
#[derive(Clone, PartialEq, Eq)]
pub enum Endpoint {
    Http {
        name:    String,
        url:     String,
        headers: Vec<(String, String)>,
    },
    Stdio {
        name:    String,
        command: String,
        args:    Vec<String>,
        env:     Vec<(String, String)>,
    },
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, transport) = match self {
            Self::Http { name, .. } => (name, "http"),
            Self::Stdio { name, .. } => (name, "stdio"),
        };
        f.debug_struct("Endpoint")
            .field("name", name)
            .field("transport", &transport)
            .finish_non_exhaustive()
    }
}

/// What [`choose`] decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// `fabro_mcp = "off"`: nothing, silently.
    Off,
    /// Offer the tools over this transport.
    Offer(Transport),
    /// No transport works, for this reason.
    Withheld(String),
}

/// Everything [`choose`] reads.
#[derive(Clone, Copy, Debug)]
pub struct Route<'a> {
    pub mode:           FabroMcpMode,
    /// Whether the agent advertised HTTP MCP at `initialize`.
    pub agent_http:     bool,
    pub address:        &'a ServerAddress,
    pub place:          &'a Place,
    /// The server's (or worker's) own executable: the bridge on a host
    /// scope.
    pub own_executable: Option<&'a Path>,
}

/// The transport the run tools take on `route`. `probe` looks for a `fabro`
/// binary where the agent runs; it is called only when a sandbox's stdio
/// bridge is the transport in question, so an HTTP choice costs no probe.
pub async fn choose<P, Fut>(route: Route<'_>, probe: P) -> Decision
where
    P: FnOnce() -> Fut,
    Fut: Future<Output = FabroProbe>,
{
    let origin = route.address.origin(route.place);
    let http = || -> Result<Transport, String> {
        let origin = origin.clone()?;
        if !route.agent_http {
            return Err("the agent does not advertise HTTP MCP support".into());
        }
        Ok(Transport::Http { origin })
    };
    match route.mode {
        FabroMcpMode::Off => Decision::Off,
        FabroMcpMode::Http => match http() {
            Ok(transport) => Decision::Offer(transport),
            Err(reason) => Decision::Withheld(format!("`fabro_mcp = \"http\"`, but {reason}")),
        },
        FabroMcpMode::Stdio => match stdio(&route, &origin, probe).await {
            Ok(transport) => Decision::Offer(transport),
            Err(reason) => Decision::Withheld(format!("`fabro_mcp = \"stdio\"`, but {reason}")),
        },
        FabroMcpMode::Auto => {
            // A sandbox with no route to the server has neither: the bridge
            // forwards over HTTP too. Say so once.
            if let (Place::Sandbox { .. }, Err(reason)) = (route.place, &origin) {
                return Decision::Withheld(format!(
                    "neither HTTP nor the stdio bridge reaches the server from the sandbox: \
                     {reason}"
                ));
            }
            match http() {
                Ok(transport) => Decision::Offer(transport),
                Err(http_reason) => match stdio(&route, &origin, probe).await {
                    Ok(transport) => Decision::Offer(transport),
                    Err(stdio_reason) => Decision::Withheld(format!(
                        "no HTTP ({http_reason}) and no stdio bridge ({stdio_reason})"
                    )),
                },
            }
        }
    }
}

/// The stdio bridge on `route`, or why there is none.
async fn stdio<P, Fut>(
    route: &Route<'_>,
    origin: &Result<String, String>,
    probe: P,
) -> Result<Transport, String>
where
    P: FnOnce() -> Fut,
    Fut: Future<Output = FabroProbe>,
{
    match route.place {
        Place::Host => {
            let command = route
                .own_executable
                .ok_or("the server's own executable is unknown")?;
            Ok(Transport::Stdio {
                command: command.display().to_string(),
                server:  route.address.local.bridge_target(),
                checked: true,
            })
        }
        Place::Sandbox { .. } => {
            let origin = origin.clone()?;
            let checked = match probe().await {
                FabroProbe::Found => true,
                FabroProbe::Unchecked => false,
                FabroProbe::Missing => return Err("no `fabro` binary on the sandbox's PATH".into()),
            };
            Ok(Transport::Stdio {
                command: "fabro".to_owned(),
                server: origin,
                checked,
            })
        }
    }
}

/// The shell script that exits 0 when `$1` names a program on `PATH`: run as
/// `sh -c <script> sh fabro`, so the name is an argument, never part of the
/// script.
pub const ON_PATH_SCRIPT: &str = "command -v \"$1\" >/dev/null 2>&1";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_and_the_docker_alias_skip_the_proxy() {
        assert!(is_local_origin("http://127.0.0.1:3000"));
        assert!(is_local_origin("http://[::1]:3000"));
        assert!(is_local_origin("http://host.docker.internal:3000/"));
        assert!(!is_local_origin("https://fabro.example.com"));
        assert!(!is_local_origin("not a url"));
    }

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
            rehost("http://127.0.0.1:9", "fd00::1").as_deref(),
            Some("http://[fd00::1]:9"),
            "a bare IPv6 host is bracketed"
        );
        assert_eq!(
            rehost("http://127.0.0.1:9", "[fd00::1]").as_deref(),
            Some("http://[fd00::1]:9")
        );
        assert_eq!(
            rehost("https://fabro.example.com/", "host.docker.internal").as_deref(),
            Some("https://fabro.example.com")
        );
        assert_eq!(rehost("not a url", "h"), None);
    }

    fn tcp() -> ServerAddress {
        ServerAddress {
            local:       LocalServer::Http("http://127.0.0.1:32276".into()),
            public_url:  None,
            sandbox_url: None,
        }
    }

    fn socket() -> ServerAddress {
        ServerAddress {
            local:       LocalServer::UnixSocket("/tmp/fabro.sock".into()),
            public_url:  None,
            sandbox_url: None,
        }
    }

    #[test]
    fn the_origin_depends_on_where_the_process_runs() {
        let tcp = tcp();
        let socket = socket();
        let public = ServerAddress {
            public_url: Some(" https://fabro.example.com/ ".into()),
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
        assert!(
            tcp.origin(&daytona)
                .unwrap_err()
                .contains("server.api.sandbox_url")
        );
        assert!(socket.origin(&Place::Host).is_err());
        let unreachable = socket.origin(&docker).unwrap_err();
        assert!(unreachable.contains("Unix socket"), "{unreachable}");
        assert!(
            unreachable.contains("[server.listen]"),
            "the advice names the listen setting: {unreachable}"
        );
        assert_eq!(
            public.origin(&daytona).as_deref(),
            Ok("https://fabro.example.com")
        );
        // A sandbox route of its own wins in a sandbox and nowhere else: the
        // public origin stays what the host (and GitHub) uses.
        let both = ServerAddress {
            sandbox_url: Some("http://host.docker.internal:32276/".into()),
            ..public.clone()
        };
        assert_eq!(
            both.origin(&docker).as_deref(),
            Ok("http://host.docker.internal:32276")
        );
        assert_eq!(
            both.origin(&Place::Host).as_deref(),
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
            (name == EnvVars::PETRI_SANDBOX_DOCKER_HOST_ADDRESS).then(|| " 10.0.0.1 ".to_owned())
        });
        assert_eq!(
            configured,
            Place::Sandbox {
                host_address: Ok("10.0.0.1".into()),
            },
            "the configured address is used trimmed"
        );
        assert_eq!(
            tcp.origin(&configured).as_deref(),
            Ok("http://10.0.0.1:32276")
        );
    }

    #[test]
    fn a_loopback_server_behind_the_docker_alias_is_cautioned() {
        let docker = Place::of_provider("docker", |_| None);
        assert!(tcp().loopback_caution(&docker).is_some());
        assert!(tcp().loopback_caution(&Place::Host).is_none());
        let all = ServerAddress {
            local:       LocalServer::Http("http://0.0.0.0:32276".into()),
            public_url:  None,
            sandbox_url: None,
        };
        assert!(all.loopback_caution(&docker).is_none());
        let public = ServerAddress {
            public_url: Some("https://fabro.example.com".into()),
            ..tcp()
        };
        assert!(public.loopback_caution(&docker).is_none());
    }

    async fn decide(
        mode: FabroMcpMode,
        agent_http: bool,
        address: &ServerAddress,
        place: &Place,
        probe: FabroProbe,
    ) -> (Decision, bool) {
        let probed = std::cell::Cell::new(false);
        let decision = choose(
            Route {
                mode,
                agent_http,
                address,
                place,
                own_executable: Some(Path::new("/usr/bin/fabro")),
            },
            || {
                probed.set(true);
                async move { probe }
            },
        )
        .await;
        (decision, probed.get())
    }

    #[tokio::test]
    async fn auto_prefers_http_and_probes_only_for_the_bridge() {
        let docker = Place::of_provider("docker", |_| None);
        let (decision, probed) =
            decide(FabroMcpMode::Auto, true, &tcp(), &docker, FabroProbe::Found).await;
        assert_eq!(
            decision,
            Decision::Offer(Transport::Http {
                origin: "http://host.docker.internal:32276".into(),
            })
        );
        assert!(!probed, "an HTTP choice does not probe the sandbox");

        let (decision, probed) = decide(
            FabroMcpMode::Auto,
            false,
            &tcp(),
            &docker,
            FabroProbe::Found,
        )
        .await;
        assert_eq!(
            decision,
            Decision::Offer(Transport::Stdio {
                command: "fabro".into(),
                server:  "http://host.docker.internal:32276".into(),
                checked: true,
            })
        );
        assert!(probed);

        let (decision, _) = decide(
            FabroMcpMode::Auto,
            false,
            &tcp(),
            &docker,
            FabroProbe::Missing,
        )
        .await;
        let Decision::Withheld(reason) = decision else {
            panic!("withheld: {decision:?}");
        };
        assert!(reason.contains("no stdio bridge (no `fabro`"), "{reason}");
    }

    #[tokio::test]
    async fn a_sandbox_with_no_route_says_so_once() {
        let docker = Place::of_provider("docker", |_| None);
        let (decision, probed) = decide(
            FabroMcpMode::Auto,
            true,
            &socket(),
            &docker,
            FabroProbe::Found,
        )
        .await;
        let Decision::Withheld(reason) = decision else {
            panic!("withheld: {decision:?}");
        };
        assert!(!probed);
        assert_eq!(
            reason.matches("which the sandbox cannot reach").count(),
            1,
            "{reason}"
        );
        assert!(
            reason.starts_with("neither HTTP nor the stdio bridge"),
            "{reason}"
        );
    }

    #[tokio::test]
    async fn a_host_scope_bridges_over_the_socket_and_explicit_modes_say_why_not() {
        let (decision, probed) = decide(
            FabroMcpMode::Auto,
            true,
            &socket(),
            &Place::Host,
            FabroProbe::Missing,
        )
        .await;
        assert_eq!(
            decision,
            Decision::Offer(Transport::Stdio {
                command: "/usr/bin/fabro".into(),
                server:  "/tmp/fabro.sock".into(),
                checked: true,
            })
        );
        assert!(!probed, "a host scope runs the server's own executable");

        let (decision, _) = decide(
            FabroMcpMode::Http,
            false,
            &tcp(),
            &Place::Host,
            FabroProbe::Found,
        )
        .await;
        assert_eq!(
            decision,
            Decision::Withheld(
                "`fabro_mcp = \"http\"`, but the agent does not advertise HTTP MCP support".into()
            )
        );
        let (decision, _) = decide(
            FabroMcpMode::Off,
            true,
            &tcp(),
            &Place::Host,
            FabroProbe::Found,
        )
        .await;
        assert_eq!(decision, Decision::Off);
        let docker = Place::of_provider("docker", |_| None);
        let (decision, _) = decide(
            FabroMcpMode::Stdio,
            true,
            &tcp(),
            &docker,
            FabroProbe::Unchecked,
        )
        .await;
        assert!(
            matches!(
                decision,
                Decision::Offer(Transport::Stdio { checked: false, .. })
            ),
            "{decision:?}"
        );
    }

    #[test]
    fn the_endpoint_carries_the_token_and_its_debug_does_not() {
        let http = Transport::Http {
            origin: "http://h:1".into(),
        }
        .endpoint("RUN", "secret-token");
        assert_eq!(http, Endpoint::Http {
            name:    "fabro".into(),
            url:     "http://h:1/api/v1/runs/RUN/mcp".into(),
            headers: vec![("Authorization".into(), "Bearer secret-token".into())],
        });
        let stdio = Transport::Stdio {
            command: "fabro".into(),
            server:  "http://h:1".into(),
            checked: true,
        }
        .endpoint("RUN", "secret-token");
        let Endpoint::Stdio { args, env, .. } = &stdio else {
            panic!("stdio");
        };
        assert_eq!(args, &[
            "mcp",
            "start",
            "--run",
            "RUN",
            "--server",
            "http://h:1"
        ]);
        assert_eq!(env, &[(
            EnvVars::FABRO_MCP_TOKEN.to_owned(),
            "secret-token".to_owned()
        )]);
        assert!(!format!("{http:?}{stdio:?}").contains("secret-token"));
    }
}
