//! The Boat sandbox handle: lifecycle over Boat's API, commands and files
//! over SSH and SFTP.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use sandbox_driver::{
    Action, Capabilities, Error, EventEmitter, EventSubject, Exec, ExecSpec, Filesystem,
    LifecycleTimers, NetworkPolicy, PlatformInfo, PreviewUrl, PreviewUrls, Pty, Resources, Result,
    Sandbox, SandboxId, SandboxKind, SandboxSpec, SandboxState, SandboxStatus, TransportError, Vnc,
    VncConnection,
};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tokio::time;

use crate::client::{BoatClient, BoatSandbox, ResumeRequest, UpdateSandboxRequest};
use crate::error::{KIND, boat_error, provider_failure, sandbox_error};
use crate::exec::{BoatExec, ENV_FILE, shell_quote};
use crate::fs::SftpFiles;
use crate::provider::{
    WORKING_DIRECTORY_LABEL, check_labels, network_policy, network_request, sandbox_id, ttl_of,
};
use crate::pty::BoatPty;
use crate::ssh::SshPool;

/// How long the driver waits on Boat's state changes.
#[derive(Clone, Debug)]
pub struct Timing {
    /// Between two reads of a sandbox's state.
    pub poll_interval:    Duration,
    /// For a created or resumed sandbox to be ready.
    pub ready_timeout:    Duration,
    /// For a stop to finish.
    pub stop_timeout:     Duration,
    /// For a deletion to finish. The sandbox is gone from every list as soon
    /// as Boat accepts the delete, so running out of time is not an error.
    pub delete_timeout:   Duration,
    /// For the desktop to be provisioned.
    pub desktop_timeout:  Duration,
    /// The shortest wait between two extensions of the auto-stop.
    pub keep_alive_floor: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            poll_interval:    Duration::from_secs(2),
            ready_timeout:    Duration::from_mins(10),
            stop_timeout:     Duration::from_mins(5),
            delete_timeout:   Duration::from_mins(2),
            desktop_timeout:  Duration::from_mins(2),
            keep_alive_floor: Duration::from_secs(30),
        }
    }
}

impl Timing {
    /// Short waits, for tests against `fake_boat`.
    pub fn fast() -> Self {
        Self {
            poll_interval:    Duration::from_millis(20),
            ready_timeout:    Duration::from_secs(30),
            stop_timeout:     Duration::from_secs(30),
            delete_timeout:   Duration::from_secs(5),
            desktop_timeout:  Duration::from_secs(5),
            keep_alive_floor: Duration::from_millis(20),
        }
    }
}

/// What a handle is built from.
#[derive(Clone, Debug)]
pub(crate) struct HandleFacts {
    pub(crate) id:          SandboxId,
    pub(crate) working_dir: String,
    pub(crate) labels:      BTreeMap<String, String>,
    pub(crate) ttl_seconds: u64,
    pub(crate) ttl_cap:     u64,
}

/// A Boat sandbox.
pub struct BoatSandboxHandle {
    id:           SandboxId,
    client:       BoatClient,
    capabilities: Capabilities,
    working_dir:  String,
    labels:       Mutex<BTreeMap<String, String>>,
    ttl_seconds:  Arc<AtomicU64>,
    ttl_cap:      u64,
    /// Moves the auto-stop later while this handle is in use. Boat's
    /// `ttlSeconds` is a deadline from the start, not an idle timer, so a
    /// run longer than it would be stopped mid-stage without this; a worker
    /// that dies drops the handle, and the deadline then stops the machine.
    keep_alive:   Mutex<Option<JoinHandle<()>>>,
    ssh:          Arc<SshPool>,
    files:        Arc<SftpFiles>,
    exec:         BoatExec,
    pty:          BoatPty,
    emitter:      EventEmitter,
    timing:       Timing,
}

impl std::fmt::Debug for BoatSandboxHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoatSandboxHandle")
            .field("id", &self.id)
            .field("working_dir", &self.working_dir)
            .finish_non_exhaustive()
    }
}

impl BoatSandboxHandle {
    pub(crate) fn new(
        client: BoatClient,
        capabilities: Capabilities,
        facts: HandleFacts,
        emitter: EventEmitter,
        timing: Timing,
    ) -> Self {
        let ssh = Arc::new(SshPool::new(client.clone(), facts.id.as_str()));
        Self::assemble(client, capabilities, facts, emitter, timing, ssh)
    }

    fn assemble(
        client: BoatClient,
        capabilities: Capabilities,
        facts: HandleFacts,
        emitter: EventEmitter,
        timing: Timing,
        ssh: Arc<SshPool>,
    ) -> Self {
        let files = Arc::new(SftpFiles::new(Arc::clone(&ssh), &facts.working_dir));
        let exec = BoatExec::new(
            Arc::clone(&ssh),
            Arc::clone(&files),
            facts.id.as_str(),
            &facts.working_dir,
        );
        let pty = BoatPty::new(Arc::clone(&ssh), &facts.working_dir);
        Self {
            id: facts.id,
            client,
            capabilities,
            working_dir: facts.working_dir,
            labels: Mutex::new(facts.labels),
            ttl_seconds: Arc::new(AtomicU64::new(facts.ttl_seconds)),
            ttl_cap: facts.ttl_cap,
            keep_alive: Mutex::new(None),
            ssh,
            files,
            exec,
            pty,
            emitter,
            timing,
        }
    }

    /// Starts the keep-alive, once: every third of the auto-stop, a
    /// `PATCH` with `extendOnly` moves the deadline to a full period from
    /// now. Without a Tokio runtime (never in practice) it does nothing.
    pub(crate) fn keep_alive(&self) {
        let mut task = self
            .keep_alive
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if task.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        let Ok(runtime) = Handle::try_current() else {
            return;
        };
        let client = self.client.clone();
        let id = self.id.as_str().to_owned();
        let ttl_seconds = Arc::clone(&self.ttl_seconds);
        let floor = self.timing.keep_alive_floor;
        *task = Some(runtime.spawn(async move {
            loop {
                let ttl = ttl_seconds.load(Ordering::Relaxed).max(1);
                time::sleep(keep_alive_interval(ttl, floor)).await;
                let ttl = ttl_seconds.load(Ordering::Relaxed).max(1);
                let request = UpdateSandboxRequest {
                    ttl_seconds: Some(ttl),
                    extend_only: Some(true),
                    labels:      None,
                };
                if let Err(error) = client.update(&id, &request).await {
                    if error.is_not_found() {
                        return;
                    }
                    tracing::warn!(
                        provider_kind = KIND,
                        sandbox_id = %id,
                        error = %error,
                        "could not extend the Boat sandbox's auto-stop"
                    );
                }
            }
        }));
    }

    fn stop_keep_alive(&self) {
        if let Some(task) = self
            .keep_alive
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
    }

    fn labels(&self) -> BTreeMap<String, String> {
        self.labels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// After Boat accepted a create: waits for the machine, makes the
    /// working directory, writes the sandbox's environment and records the
    /// working directory in a label. Returns the handle rebuilt on the
    /// resolved working directory.
    pub(crate) async fn finish_create(
        self,
        spec: &SandboxSpec,
        requested_dir: &str,
    ) -> Result<Self> {
        wait_ready(&self.client, self.id.as_str(), &self.timing).await?;
        let dir_expr = if requested_dir.starts_with('/') {
            shell_quote(requested_dir)
        } else if requested_dir.is_empty() {
            "\"$HOME\"/workspace".to_owned()
        } else {
            format!(
                "\"$HOME\"/{}",
                shell_quote(requested_dir.trim_start_matches("./"))
            )
        };
        let script = format!(
            "dir={dir_expr}\nmkdir -p -- \"$dir\" && cd -- \"$dir\" && printf '%s\\n%s\\n' \
             \"$HOME\" \"$(pwd)\""
        );
        let (code, stdout) = self.exec.run_control(&script).await?;
        let stdout = String::from_utf8_lossy(&stdout);
        let mut lines = stdout.lines();
        let (Some(0), Some(home), Some(working_dir)) = (code, lines.next(), lines.next()) else {
            return Err(provider_failure(format!(
                "could not make the working directory {requested_dir:?} in the Boat sandbox"
            )));
        };
        if !spec.env.is_empty() {
            let mut content = Vec::new();
            for (key, value) in &spec.env {
                content.extend_from_slice(key.as_bytes());
                content.push(b'=');
                content.extend_from_slice(value.as_bytes());
                content.push(0);
            }
            self.files
                .write_private(&format!("{home}/{ENV_FILE}"), &content)
                .await?;
        }
        let mut labels = self.labels();
        if labels.get(WORKING_DIRECTORY_LABEL).map(String::as_str) != Some(working_dir) {
            labels.insert(WORKING_DIRECTORY_LABEL.to_owned(), working_dir.to_owned());
            check_labels(&labels)?;
            self.client
                .update(self.id.as_str(), &UpdateSandboxRequest {
                    labels: Some(labels.clone()),
                    ..UpdateSandboxRequest::default()
                })
                .await
                .map_err(|error| sandbox_error(self.id.as_str(), &error))?;
        }
        let facts = HandleFacts {
            id: self.id.clone(),
            working_dir: working_dir.to_owned(),
            labels,
            ttl_seconds: self.ttl_seconds.load(Ordering::Relaxed),
            ttl_cap: self.ttl_cap,
        };
        Ok(Self::assemble(
            self.client.clone(),
            self.capabilities.clone(),
            facts,
            self.emitter.clone(),
            self.timing.clone(),
            Arc::clone(&self.ssh),
        ))
    }

    async fn lifecycle<F>(&self, action: Action, operation: F) -> Result<()>
    where
        F: Future<Output = Result<()>>,
    {
        self.emitter
            .run(EventSubject::sandbox(Some(self.id.clone())), action, |_| {
                operation
            })
            .await
    }

    async fn get(&self) -> Result<BoatSandbox> {
        self.client
            .get(self.id.as_str())
            .await
            .map_err(|error| sandbox_error(self.id.as_str(), &error))
    }

    /// The machine may have changed: forget the endpoint, the pinned host
    /// key and every connection.
    async fn forget_machine(&self) {
        self.ssh.reset().await;
        self.files.reset().await;
    }

    async fn update(&self, request: &UpdateSandboxRequest) -> Result<()> {
        self.client
            .update(self.id.as_str(), request)
            .await
            .map(|_| ())
            .map_err(|error| sandbox_error(self.id.as_str(), &error))
    }

    async fn run_probe(&self, script: &str) -> Result<String> {
        let result = self.exec.run(&ExecSpec::bash(script)).await?;
        if !result.success() {
            return Err(provider_failure(format!(
                "a probe in the Boat sandbox failed: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&result.stdout).into_owned())
    }
}

fn is_running(state: &str) -> bool {
    matches!(state, "ready" | "idle" | "running")
}

fn is_starting(state: &str) -> bool {
    matches!(state, "init" | "provisioning" | "provisioned" | "cloning")
}

/// The driver's state for Boat's.
pub(crate) fn state_of(state: &str) -> SandboxState {
    match state {
        "init" | "provisioning" | "provisioned" | "cloning" => SandboxState::Starting,
        "ready" | "idle" | "running" => SandboxState::Running,
        "archiving" => SandboxState::Stopping,
        "archived" => SandboxState::Stopped,
        "error" | "cancelled" => SandboxState::Error,
        _ => SandboxState::Unknown,
    }
}

pub(crate) fn status_of(sandbox: &BoatSandbox) -> Result<SandboxStatus> {
    let mut status = SandboxStatus::new(sandbox_id(&sandbox.id)?, state_of(&sandbox.state));
    status.name.clone_from(&sandbox.name);
    status.provider_state.clone_from(&sandbox.state);
    status.error_reason.clone_from(&sandbox.error);
    status.labels = sandbox.labels.clone();
    status.sandbox_kind = Some(SandboxKind::VirtualMachine);
    status.network = network_policy(sandbox);
    if sandbox.vcpu.is_some() || sandbox.memory_gb.is_some() {
        let mut resources = Resources::default();
        resources.cpu_cores = sandbox.vcpu;
        resources.memory_mb = sandbox.memory_gb.map(|gb| gb * 1024);
        status.resources = Some(resources);
    }
    Ok(status)
}

fn timed_out(what: &str) -> Error {
    Error::Transport(TransportError::new(format!(
        "the Boat sandbox did not {what} in time"
    )))
}

fn failed_state(sandbox: &BoatSandbox) -> Error {
    provider_failure(format!(
        "the Boat sandbox is in state {}{}",
        sandbox.state,
        sandbox
            .error
            .as_deref()
            .map(|error| format!(": {error}"))
            .unwrap_or_default()
    ))
}

/// Polls until the sandbox runs.
pub(crate) async fn wait_ready(
    client: &BoatClient,
    id: &str,
    timing: &Timing,
) -> Result<BoatSandbox> {
    let deadline = Instant::now() + timing.ready_timeout;
    loop {
        let sandbox = client
            .get(id)
            .await
            .map_err(|error| sandbox_error(id, &error))?;
        if is_running(&sandbox.state) {
            return Ok(sandbox);
        }
        if matches!(sandbox.state.as_str(), "error" | "cancelled") {
            return Err(failed_state(&sandbox));
        }
        if Instant::now() >= deadline {
            return Err(timed_out("become ready"));
        }
        time::sleep(timing.poll_interval).await;
    }
}

/// Polls until the sandbox is stopped.
async fn wait_stopped(client: &BoatClient, id: &str, timing: &Timing) -> Result<()> {
    let deadline = Instant::now() + timing.stop_timeout;
    loop {
        let sandbox = client
            .get(id)
            .await
            .map_err(|error| sandbox_error(id, &error))?;
        if sandbox.state == "archived" {
            return Ok(());
        }
        if let Some(stop) = sandbox.stop.as_ref().filter(|stop| stop.status == "failed") {
            return Err(provider_failure(format!(
                "Boat could not stop the sandbox{}",
                stop.error
                    .as_deref()
                    .map(|error| format!(": {error}"))
                    .unwrap_or_default()
            )));
        }
        if matches!(sandbox.state.as_str(), "error" | "cancelled") {
            return Err(failed_state(&sandbox));
        }
        if Instant::now() >= deadline {
            return Err(timed_out("stop"));
        }
        time::sleep(timing.poll_interval).await;
    }
}

/// Deletes a sandbox and waits for Boat's deletion to finish, within
/// `timing.delete_timeout`. An unknown sandbox is already deleted.
pub(crate) async fn delete_sandbox(client: &BoatClient, id: &str, timing: &Timing) -> Result<()> {
    let operation = match client.delete(id).await {
        Ok(operation) => operation,
        Err(error) if error.is_not_found() => return Ok(()),
        Err(error) => return Err(boat_error(&error)),
    };
    let deadline = Instant::now() + timing.delete_timeout;
    let mut status = operation.status;
    while status != "completed" {
        if Instant::now() >= deadline {
            tracing::warn!(
                provider_kind = KIND,
                sandbox_id = id,
                status = %status,
                "the Boat deletion is still running; the sandbox is already gone from every list"
            );
            return Ok(());
        }
        time::sleep(timing.poll_interval).await;
        status = match client.deletion_operation(&operation.id).await {
            Ok(operation) => operation.status,
            Err(error) if error.is_not_found() => return Ok(()),
            Err(error) => return Err(boat_error(&error)),
        };
    }
    Ok(())
}

#[async_trait]
impl Sandbox for BoatSandboxHandle {
    fn id(&self) -> &SandboxId {
        &self.id
    }

    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    async fn describe(&self) -> Result<SandboxStatus> {
        status_of(&self.get().await?)
    }

    fn working_directory(&self) -> &str {
        &self.working_dir
    }

    async fn environment(&self) -> Result<BTreeMap<String, String>> {
        let mut spec = ExecSpec::new("env");
        spec.args = vec!["-0".to_owned()];
        let result = self.exec.run(&spec).await?;
        if !result.success() {
            return Err(provider_failure(
                "could not read the Boat sandbox's environment",
            ));
        }
        Ok(result
            .stdout
            .split(|byte| *byte == 0)
            .filter_map(|entry| {
                let entry = String::from_utf8_lossy(entry);
                let (key, value) = entry.split_once('=')?;
                (!key.is_empty()).then(|| (key.to_owned(), value.to_owned()))
            })
            .collect())
    }

    async fn platform_info(&self) -> Result<PlatformInfo> {
        let output = self.run_probe("uname -s; uname -m; uname -r").await?;
        let mut lines = output.lines().map(str::trim);
        let os = lines.next().unwrap_or("Linux").to_lowercase();
        let arch = lines.next().unwrap_or_default().to_owned();
        let version = lines.next().unwrap_or_default().to_owned();
        Ok(PlatformInfo::new(os, arch, version))
    }

    #[tracing::instrument(skip_all, fields(provider_kind = KIND, sandbox_id = %self.id), err)]
    async fn start(&self) -> Result<()> {
        self.lifecycle(Action::Start, async {
            let sandbox = self.get().await?;
            match sandbox.state.as_str() {
                state if is_running(state) => return Ok(()),
                state if is_starting(state) => {}
                "archiving" => {
                    wait_stopped(&self.client, self.id.as_str(), &self.timing).await?;
                    self.resume().await?;
                }
                "archived" => self.resume().await?,
                _ => return Err(failed_state(&sandbox)),
            }
            wait_ready(&self.client, self.id.as_str(), &self.timing).await?;
            self.keep_alive();
            // Every resume runs on a new machine with a new host key: the
            // next channel registers the key again and pins what Boat
            // answers then.
            self.forget_machine().await;
            Ok(())
        })
        .await
    }

    #[tracing::instrument(skip_all, fields(provider_kind = KIND, sandbox_id = %self.id), err)]
    async fn stop(&self) -> Result<()> {
        self.lifecycle(Action::Stop, async {
            self.stop_keep_alive();
            let sandbox = self.get().await?;
            match sandbox.state.as_str() {
                "archived" => {}
                "archiving" => wait_stopped(&self.client, self.id.as_str(), &self.timing).await?,
                _ => {
                    let action = self
                        .client
                        .stop(self.id.as_str())
                        .await
                        .map_err(|error| sandbox_error(self.id.as_str(), &error))?;
                    if action
                        .operation
                        .as_ref()
                        .is_some_and(|operation| operation.status == "failed")
                    {
                        return Err(provider_failure("Boat could not stop the sandbox"));
                    }
                    wait_stopped(&self.client, self.id.as_str(), &self.timing).await?;
                }
            }
            self.forget_machine().await;
            Ok(())
        })
        .await
    }

    #[tracing::instrument(skip_all, fields(provider_kind = KIND, sandbox_id = %self.id), err)]
    async fn delete(&self) -> Result<()> {
        self.lifecycle(Action::Delete, async {
            self.stop_keep_alive();
            delete_sandbox(&self.client, self.id.as_str(), &self.timing).await?;
            self.forget_machine().await;
            Ok(())
        })
        .await
    }

    async fn refresh_activity(&self) -> Result<()> {
        let ttl = self.ttl_seconds.load(Ordering::Relaxed);
        self.lifecycle(
            Action::RefreshActivity,
            self.update(&UpdateSandboxRequest {
                ttl_seconds: Some(ttl),
                extend_only: Some(true),
                labels:      None,
            }),
        )
        .await
    }

    async fn set_timers(&self, timers: &LifecycleTimers) -> Result<()> {
        let Some(ttl) = ttl_of(timers) else {
            return Ok(());
        };
        let ttl = ttl.as_secs().clamp(1, self.ttl_cap);
        self.lifecycle(Action::SetTimers, async {
            self.update(&UpdateSandboxRequest {
                ttl_seconds: Some(ttl),
                extend_only: Some(false),
                labels:      None,
            })
            .await?;
            self.ttl_seconds.store(ttl, Ordering::Relaxed);
            Ok(())
        })
        .await
    }

    /// Replaces the caller's labels. The working-directory label stays, so
    /// a later `attach` still finds the directory.
    async fn set_labels(&self, labels: &BTreeMap<String, String>) -> Result<()> {
        let mut labels = labels.clone();
        labels.insert(WORKING_DIRECTORY_LABEL.to_owned(), self.working_dir.clone());
        check_labels(&labels)?;
        self.lifecycle(Action::SetLabels, async {
            self.update(&UpdateSandboxRequest {
                labels: Some(labels.clone()),
                ..UpdateSandboxRequest::default()
            })
            .await?;
            *self.labels.lock().unwrap_or_else(PoisonError::into_inner) = labels;
            Ok(())
        })
        .await
    }

    async fn update_network(&self, policy: &NetworkPolicy) -> Result<()> {
        policy.validate()?;
        let request = network_request(policy, true)
            .ok_or_else(|| Error::invalid_spec("network", "unknown network policy"))?;
        self.lifecycle(Action::UpdateNetwork, async {
            self.client
                .set_network(self.id.as_str(), &request)
                .await
                .map_err(|error| sandbox_error(self.id.as_str(), &error))
        })
        .await
    }

    fn exec(&self) -> &dyn Exec {
        self.keep_alive();
        &self.exec
    }

    fn fs(&self) -> &dyn Filesystem {
        &*self.files
    }

    fn pty(&self) -> Option<&dyn Pty> {
        Some(&self.pty)
    }

    fn preview_urls(&self) -> Option<&dyn PreviewUrls> {
        Some(self)
    }

    fn vnc(&self) -> Option<&dyn Vnc> {
        Some(self)
    }
}

impl Drop for BoatSandboxHandle {
    fn drop(&mut self) {
        self.stop_keep_alive();
    }
}

/// How often the keep-alive extends an auto-stop of `ttl` seconds: a third
/// of it, so two missed extensions still leave time, and never more often
/// than `floor` (30 seconds outside tests).
pub(crate) fn keep_alive_interval(ttl: u64, floor: Duration) -> Duration {
    Duration::from_secs(ttl / 3).max(floor)
}

impl BoatSandboxHandle {
    async fn resume(&self) -> Result<()> {
        let request = ResumeRequest {
            ttl_seconds: Some(self.ttl_seconds.load(Ordering::Relaxed)),
        };
        self.client
            .resume(self.id.as_str(), &request)
            .await
            .map(|_| ())
            .map_err(|error| sandbox_error(self.id.as_str(), &error))
    }
}

#[async_trait]
impl PreviewUrls for BoatSandboxHandle {
    /// Boat's URL carries its own `_token`, so it needs no headers.
    async fn preview_url(&self, port: u16) -> Result<PreviewUrl> {
        let response = self
            .client
            .host_port(self.id.as_str(), port)
            .await
            .map_err(|error| sandbox_error(self.id.as_str(), &error))?;
        let url = response
            .url
            .ok_or_else(|| provider_failure("Boat returned no URL for the port"))?;
        Ok(PreviewUrl::new(url))
    }

    async fn signed_preview_url(&self, port: u16, _expires_in: Duration) -> Result<PreviewUrl> {
        self.preview_url(port).await
    }
}

#[async_trait]
impl Vnc for BoatSandboxHandle {
    async fn vnc_connection(&self) -> Result<VncConnection> {
        let deadline = Instant::now() + self.timing.desktop_timeout;
        loop {
            let response = self
                .client
                .desktop_vnc(self.id.as_str())
                .await
                .map_err(|error| sandbox_error(self.id.as_str(), &error))?;
            if let Some(url) = response.desktop_url {
                return Ok(VncConnection::new(url));
            }
            if Instant::now() >= deadline {
                return Err(timed_out("provision its desktop"));
            }
            time::sleep(self.timing.poll_interval).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boat_states_map_onto_driver_states() {
        assert_eq!(state_of("provisioning"), SandboxState::Starting);
        assert_eq!(state_of("idle"), SandboxState::Running);
        assert_eq!(state_of("archiving"), SandboxState::Stopping);
        assert_eq!(state_of("archived"), SandboxState::Stopped);
        assert_eq!(state_of("cancelled"), SandboxState::Error);
        assert_eq!(state_of("something-new"), SandboxState::Unknown);
    }
}
