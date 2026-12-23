//! Where an ACP agent runs: a process with a writable stdin and a streamed
//! stdout, which the session speaks line-delimited JSON-RPC over.
//!
//! Two transports start one:
//!
//! - [`HostTransport`]: a `tokio::process` child on this machine, in its own
//!   process group so stopping it stops whatever it started. Its environment is
//!   either a short allowlist (the server's one-shot calls, which must not hand
//!   the agent Fabro's secrets) or the caller's whole environment (`fabro
//!   exec`, where the agent is the user's own).
//! - [`SandboxTransport`]: the sandbox driver's long-lived stdio process
//!   ([`sandbox_driver::Exec::spawn_stdio`]), in a run's sandbox and working
//!   directory, so the agent's own tools see the run's workspace.
//!
//! Either way the session gets an [`AgentProcess`]: both pipe ends and a
//! [`ProcessControl`] that stops the process and reports how it ended.
//! Dropping the last handle to a process control stops the process.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use sandbox_driver::{Sandbox, SpawnSpec, StderrTail, StdioProcessHandle, Termination};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::{Child, Command};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::time;

use crate::command::AcpCommand;
use crate::error::AcpError;

/// How long a stopped agent has between TERM and KILL.
const TERM_GRACE: Duration = Duration::from_secs(2);

/// The ambient variables an agent keeps under
/// [`HostEnvironment::Allowlist`]: what a command needs to start and to find
/// its own login state under `HOME`.
pub const ENV_ALLOWLIST: &[&str] = &["PATH", "HOME", "TMPDIR", "USER", "LANG"];

/// How a process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessExit {
    /// The exit code, when the process exited on its own and the platform
    /// reported one.
    pub code:       Option<i32>,
    /// Whether the process was stopped by its control rather than exiting.
    pub terminated: bool,
}

impl fmt::Display for ProcessExit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.terminated, self.code) {
            (true, _) => f.write_str("stopped"),
            (false, Some(code)) => write!(f, "exit code {code}"),
            (false, None) => f.write_str("exit status unavailable"),
        }
    }
}

/// The lifecycle of one agent process.
#[async_trait]
pub trait ProcessControl: Send + Sync {
    /// Stop the process: TERM, a grace period, then KILL. Idempotent.
    async fn terminate(&self);

    /// Wait for the process to end.
    async fn wait(&self) -> ProcessExit;

    /// The tail of what the process wrote to stderr, for diagnostics.
    fn stderr_tail(&self) -> String;
}

/// A started agent: its stdio and its lifecycle.
pub struct AgentProcess {
    pub stdin:   Pin<Box<dyn AsyncWrite + Send>>,
    pub stdout:  Pin<Box<dyn AsyncRead + Send>>,
    pub control: Arc<dyn ProcessControl>,
}

impl fmt::Debug for AgentProcess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentProcess").finish_non_exhaustive()
    }
}

/// Starts agent processes in one place.
#[async_trait]
pub trait Transport: Send + Sync {
    /// Start `command`.
    async fn spawn(&self, command: &AcpCommand) -> Result<AgentProcess, AcpError>;

    /// The directory the agent starts in, which is also the session's `cwd`.
    fn cwd(&self) -> String;
}

/// Which environment a host agent starts with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostEnvironment {
    /// A cleared environment with only [`ENV_ALLOWLIST`] carried over, plus
    /// the command's own `env`: the agent sees no secret it was not given.
    Allowlist,
    /// [`Self::Allowlist`] with `HOME` set to this directory, which the
    /// caller keeps empty: the agent does not pick up the server account's
    /// own sign-ins (`~/.claude`, `~/.codex`, `~/.gemini`), only the
    /// credentials in the command's `env`.
    AllowlistEmptyHome(PathBuf),
    /// This process's whole environment, plus the command's own `env`.
    Inherit,
}

/// Agents started as children of this process.
#[derive(Clone, Debug)]
pub struct HostTransport {
    cwd:         PathBuf,
    environment: HostEnvironment,
}

impl HostTransport {
    #[must_use]
    pub fn new(cwd: impl Into<PathBuf>, environment: HostEnvironment) -> Self {
        Self {
            cwd: cwd.into(),
            environment,
        }
    }
}

#[async_trait]
impl Transport for HostTransport {
    async fn spawn(&self, command: &AcpCommand) -> Result<AgentProcess, AcpError> {
        let mut process = Command::new(&command.program);
        process
            .args(&command.args)
            .current_dir(&self.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Its own group: a terminal's Ctrl-C reaches Fabro, which cancels the
        // turn, rather than killing the agent mid-answer; and stopping the
        // group stops whatever the agent started.
        #[cfg(unix)]
        process.process_group(0);
        match &self.environment {
            HostEnvironment::Allowlist | HostEnvironment::AllowlistEmptyHome(_) => {
                process.env_clear();
                for key in ENV_ALLOWLIST {
                    if let Some(value) = ambient(key) {
                        process.env(key, value);
                    }
                }
                if let HostEnvironment::AllowlistEmptyHome(home) = &self.environment {
                    process.env("HOME", home);
                }
            }
            HostEnvironment::Inherit => {}
        }
        process.envs(&command.env);
        let mut child = process.spawn().map_err(|source| AcpError::Spawn {
            program: command.program.clone(),
            source:  Box::new(source),
        })?;
        let missing = || AcpError::Protocol("the agent process has no stdio pipes".into());
        let stdin = child.stdin.take().ok_or_else(missing)?;
        let stdout = child.stdout.take().ok_or_else(missing)?;
        let stderr = child.stderr.take().ok_or_else(missing)?;
        let stderr_tail = StderrTail::default();
        tokio::spawn(stderr_tail.clone().pump(stderr));
        Ok(AgentProcess {
            stdin:   Box::pin(stdin),
            stdout:  Box::pin(stdout),
            control: Arc::new(HostControl::supervise(child, stderr_tail)),
        })
    }

    fn cwd(&self) -> String {
        self.cwd.display().to_string()
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "the agent's environment is an explicit allowlist copied from the process env"
)]
fn ambient(key: &str) -> Option<OsString> {
    std::env::var_os(key)
}

/// A host child owned by a supervisor task, so it can be stopped while
/// another task waits on it, and is stopped when the control is dropped.
struct HostControl {
    stop:    watch::Sender<bool>,
    outcome: watch::Receiver<Option<ProcessExit>>,
    stderr:  StderrTail,
}

impl HostControl {
    fn supervise(mut child: Child, stderr: StderrTail) -> Self {
        let (stop, mut stop_rx) = watch::channel(false);
        let (outcome_tx, outcome) = watch::channel(None);
        let group = child.id();
        tokio::spawn(async move {
            let natural = tokio::select! {
                status = child.wait() => Some(status.ok().and_then(|status| status.code())),
                // A requested stop, or every control dropped.
                () = async {
                    let _ = stop_rx.wait_for(|stop| *stop).await;
                } => None,
            };
            let exit = if let Some(code) = natural {
                ProcessExit {
                    code,
                    terminated: false,
                }
            } else {
                signal_group(group, &mut child, false);
                if time::timeout(TERM_GRACE, child.wait()).await.is_err() {
                    signal_group(group, &mut child, true);
                    let _ = child.wait().await;
                }
                ProcessExit {
                    code:       None,
                    terminated: true,
                }
            };
            // Whatever the agent left running in its group goes with it.
            signal_group(group, &mut child, true);
            let _ = outcome_tx.send(Some(exit));
        });
        Self {
            stop,
            outcome,
            stderr,
        }
    }
}

/// TERM (or KILL) the child's process group, falling back to the child
/// alone where groups do not exist.
#[cfg(unix)]
fn signal_group(group: Option<u32>, child: &mut Child, kill: bool) {
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;
    let signal = if kill {
        Signal::SIGKILL
    } else {
        Signal::SIGTERM
    };
    match group.and_then(|id| i32::try_from(id).ok()) {
        Some(id) => {
            let _ = killpg(Pid::from_raw(id), signal);
        }
        None => {
            let _ = child.start_kill();
        }
    }
}

#[cfg(not(unix))]
fn signal_group(_group: Option<u32>, child: &mut Child, _kill: bool) {
    let _ = child.start_kill();
}

#[async_trait]
impl ProcessControl for HostControl {
    async fn terminate(&self) {
        let _ = self.stop.send(true);
        self.wait().await;
    }

    async fn wait(&self) -> ProcessExit {
        let mut outcome = self.outcome.clone();
        let exit = outcome
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|exit| *exit);
        exit.unwrap_or(ProcessExit {
            code:       None,
            terminated: false,
        })
    }

    fn stderr_tail(&self) -> String {
        self.stderr.to_string_lossy()
    }
}

/// Agents started in a sandbox, through the sandbox driver's long-lived
/// stdio process.
#[derive(Clone)]
pub struct SandboxTransport {
    sandbox: Arc<dyn Sandbox>,
    cwd:     String,
    env:     BTreeMap<String, String>,
}

impl fmt::Debug for SandboxTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SandboxTransport")
            .field("sandbox", &self.sandbox.id())
            .field("cwd", &self.cwd)
            .finish_non_exhaustive()
    }
}

impl SandboxTransport {
    /// Agents in `sandbox`, starting in `cwd` (the run's working directory).
    #[must_use]
    pub fn new(sandbox: Arc<dyn Sandbox>, cwd: impl Into<String>) -> Self {
        Self {
            sandbox,
            cwd: cwd.into(),
            env: BTreeMap::new(),
        }
    }

    /// Variables every agent started here gets, below the command's own.
    #[must_use]
    pub fn with_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.env = env;
        self
    }
}

#[async_trait]
impl Transport for SandboxTransport {
    async fn spawn(&self, command: &AcpCommand) -> Result<AgentProcess, AcpError> {
        let mut spec = SpawnSpec::new(&command.program)
            .args(&command.args)
            .working_dir(&self.cwd);
        for (key, value) in self.env.iter().chain(&command.env) {
            spec = spec.env_var(key, value);
        }
        let process = self
            .sandbox
            .exec()
            .spawn_stdio(&spec)
            .await
            .map_err(|source| AcpError::Spawn {
                program: command.program.clone(),
                source:  Box::new(source),
            })?;
        Ok(AgentProcess {
            stdin:   process.stdin,
            stdout:  process.stdout,
            control: Arc::new(SandboxControl {
                handle:     Arc::from(process.handle),
                stderr:     process.stderr_tail,
                terminated: AtomicBool::new(false),
            }),
        })
    }

    fn cwd(&self) -> String {
        self.cwd.clone()
    }
}

/// A sandbox stdio process. The driver's handle does not stop the process
/// when dropped, so this control does: no agent outlives its session.
struct SandboxControl {
    handle:     Arc<dyn StdioProcessHandle>,
    stderr:     StderrTail,
    terminated: AtomicBool,
}

#[async_trait]
impl ProcessControl for SandboxControl {
    async fn terminate(&self) {
        self.terminated.store(true, Ordering::SeqCst);
        self.handle.terminate().await;
        let _ = time::timeout(TERM_GRACE * 2, self.handle.wait()).await;
    }

    async fn wait(&self) -> ProcessExit {
        let (termination, code) = self.handle.wait().await;
        ProcessExit {
            code,
            terminated: !matches!(termination, Termination::Exited),
        }
    }

    fn stderr_tail(&self) -> String {
        self.stderr.to_string_lossy()
    }
}

impl Drop for SandboxControl {
    fn drop(&mut self) {
        if self.terminated.load(Ordering::SeqCst) {
            return;
        }
        let handle = Arc::clone(&self.handle);
        if let Ok(runtime) = Handle::try_current() {
            runtime.spawn(async move { handle.terminate().await });
        }
    }
}
