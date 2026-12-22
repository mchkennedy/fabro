//! The Boat [`SandboxProvider`]: create, attach, list, delete by id and
//! health over Boat's HTTP API.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::process;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use sandbox_driver::{
    Action, Capabilities, Error, EventContext, EventEmitter, EventSubject, HealthStatus, Isolation,
    NetworkPolicy, ProviderHealth, ProviderKind, PtyCaps, Result, Sandbox, SandboxFilter,
    SandboxId, SandboxProvider, SandboxSource, SandboxSpec, SandboxStatus,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::client::{
    BoatClient, BoatConfig, BoatError, BoatSandbox, CreateSandboxRequest, NetworkPolicyRequest,
};
use crate::error::{KIND, boat_error, provider_failure, provider_kind, sandbox_error};
use crate::sandbox::{self, BoatSandboxHandle, HandleFacts, Timing, status_of};
use crate::sizes;

/// The snapshot id that names Boat's own base image: a create that names it
/// sends no `from`.
pub const BASE_SNAPSHOT: &str = "boat-base";
/// The label that records the sandbox's working directory, so `attach`
/// recovers it.
pub const WORKING_DIRECTORY_LABEL: &str = "sandbox-driver/working-directory";
/// The working directory on Boat's image when no label names one.
pub const DEFAULT_WORKING_DIRECTORY: &str = "/home/user/workspace";
/// The auto-stop a sandbox gets when the spec sets none and `/limits` cannot
/// be read: Boat's trial cap, so the create is accepted on every plan.
const FALLBACK_TTL_SECONDS: u64 = 2 * 60 * 60;
/// The auto-stop when the spec asks for none: Boat's own default. The
/// handle's keep-alive extends it while the sandbox is in use, so a lost
/// sandbox bills for at most this long.
pub(crate) const DEFAULT_TTL_SECONDS: u64 = 60 * 60;
/// Boat's limit on labels per sandbox.
const MAX_LABELS: usize = 20;

/// Spec settings that only the Boat provider reads, from
/// `SandboxSpec::provider_config`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BoatProviderConfig {
    /// A Boat machine size (`small`, `default`, `large`, `xlarge`), written
    /// `"type"` as in Boat's create request. Without one the smallest size
    /// that covers the spec's resources is used.
    #[serde(rename = "type", alias = "size")]
    pub size:            Option<String>,
    /// Makes a create retried after a lost answer return the same sandbox.
    /// Hosts pass something stable per run and scope; without one a fresh
    /// key is made per call.
    pub idempotency_key: Option<String>,
}

/// The Boat provider.
pub struct BoatProvider {
    client:       BoatClient,
    kind:         ProviderKind,
    capabilities: Capabilities,
    timing:       Timing,
    nonce:        AtomicU64,
}

impl BoatProvider {
    /// A provider over Boat's API with the given key and settings.
    pub fn new(config: BoatConfig) -> Result<Self> {
        let client = BoatClient::new(config).map_err(|error| boat_error(&error))?;
        Ok(Self::with_client(client))
    }

    /// A provider over a caller's client (tests point it at `fake_boat`).
    pub fn with_client(client: BoatClient) -> Self {
        Self {
            client,
            kind: provider_kind(),
            capabilities: capabilities(),
            timing: Timing::default(),
            nonce: AtomicU64::new(0),
        }
    }

    /// Shortens the waits for state changes, for tests against the fake.
    #[must_use]
    pub fn with_timing(mut self, timing: Timing) -> Self {
        self.timing = timing;
        self
    }

    pub fn client(&self) -> &BoatClient {
        &self.client
    }

    fn idempotency_key(&self, config: &BoatProviderConfig) -> String {
        if let Some(key) = config
            .idempotency_key
            .as_deref()
            .filter(|key| !key.is_empty())
        {
            return key.to_owned();
        }
        let count = self.nonce.fetch_add(1, Ordering::Relaxed);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let digest = Sha256::digest(format!("{}-{now}-{count}", process::id()));
        let hex = digest.iter().take(16).fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        });
        format!("sandbox-driver-{hex}")
    }

    /// The longest auto-stop the account accepts.
    async fn ttl_cap(&self) -> u64 {
        match self.client.limits().await {
            Ok(limits) => limits.max_ttl_seconds(),
            Err(error) => {
                tracing::warn!(
                    provider_kind = KIND,
                    error = %error,
                    "could not read the Boat account's limits; capping the auto-stop at two hours"
                );
                FALLBACK_TTL_SECONDS
            }
        }
    }

    fn handle(&self, facts: HandleFacts, emitter: EventEmitter) -> BoatSandboxHandle {
        BoatSandboxHandle::new(
            self.client.clone(),
            self.capabilities.clone(),
            facts,
            emitter,
            self.timing.clone(),
        )
    }

    async fn create_inner(
        &self,
        spec: &SandboxSpec,
        emitter: &EventEmitter,
        reporter_subject: impl Fn(SandboxId),
    ) -> Result<Arc<BoatSandboxHandle>> {
        let plan = plan_create(spec)?;
        let ttl_cap = self.ttl_cap().await;
        let ttl = requested_ttl(spec)
            .unwrap_or(DEFAULT_TTL_SECONDS)
            .clamp(1, ttl_cap);
        let mut request = plan.request;
        request.ttl_seconds = ttl;
        let key = self.idempotency_key(&plan.config);
        let created = self
            .client
            .create(&request, &key)
            .await
            .map_err(|error| boat_error(&error))?;
        let id = sandbox_id(&created.id)?;
        reporter_subject(id.clone());
        let facts = HandleFacts {
            id: id.clone(),
            working_dir: plan.working_dir.clone(),
            labels: request.labels.clone(),
            ttl_seconds: ttl,
            ttl_cap,
        };
        let handle = self.handle(facts, emitter.clone());
        match handle.finish_create(spec, &plan.working_dir).await {
            Ok(handle) => {
                handle.keep_alive();
                Ok(Arc::new(handle))
            }
            Err(error) => {
                // A sandbox that never became usable is not left running on
                // the owner's bill.
                let cleanup = self.client.delete(id.as_str()).await;
                if let Err(cleanup) = cleanup.as_ref().map(|_| ()).or_else(|error| {
                    if error.is_not_found() {
                        Ok(())
                    } else {
                        Err(error)
                    }
                }) {
                    tracing::warn!(
                        provider_kind = KIND,
                        sandbox_id = %id,
                        error = %cleanup,
                        "could not delete a Boat sandbox whose create failed"
                    );
                }
                Err(error)
            }
        }
    }
}

#[async_trait]
impl SandboxProvider for BoatProvider {
    fn kind(&self) -> &ProviderKind {
        &self.kind
    }

    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    #[tracing::instrument(skip_all, fields(provider_kind = KIND), err)]
    async fn create(
        &self,
        spec: &SandboxSpec,
        events: Option<EventContext>,
    ) -> Result<Arc<dyn Sandbox>> {
        spec.validate()?;
        let emitter = EventEmitter::new(self.kind.clone(), events);
        let handle_emitter = emitter.clone();
        let handle = emitter
            .run(
                EventSubject::pending_sandbox(spec.name.clone()),
                Action::Create,
                |reporter| async move {
                    self.create_inner(spec, &handle_emitter, |id| {
                        reporter.set_subject(EventSubject::sandbox(Some(id)));
                    })
                    .await
                },
            )
            .await?;
        Ok(handle as Arc<dyn Sandbox>)
    }

    #[tracing::instrument(skip_all, fields(provider_kind = KIND, sandbox_id = %id), err)]
    async fn attach(
        &self,
        id: &SandboxId,
        events: Option<EventContext>,
    ) -> Result<Arc<dyn Sandbox>> {
        let emitter = EventEmitter::new(self.kind.clone(), events);
        let handle_emitter = emitter.clone();
        let handle = emitter
            .run(
                EventSubject::sandbox(Some(id.clone())),
                Action::Attach,
                |_| async move {
                    let sandbox = self
                        .client
                        .get(id.as_str())
                        .await
                        .map_err(|error| sandbox_error(id.as_str(), &error))?;
                    if matches!(sandbox.state.as_str(), "cancelled") {
                        return Err(Error::NotFound {
                            resource: sandbox_driver::ResourceKind::Sandbox,
                            id:       id.as_str().to_owned(),
                        });
                    }
                    let ttl_cap = self.ttl_cap().await;
                    let facts = HandleFacts {
                        id: id.clone(),
                        working_dir: sandbox
                            .labels
                            .get(WORKING_DIRECTORY_LABEL)
                            .cloned()
                            .unwrap_or_else(|| DEFAULT_WORKING_DIRECTORY.to_owned()),
                        labels: sandbox.labels.clone(),
                        ttl_seconds: sandbox.ttl_seconds.unwrap_or(ttl_cap).min(ttl_cap),
                        ttl_cap,
                    };
                    Ok(Arc::new(self.handle(facts, handle_emitter)))
                },
            )
            .await?;
        Ok(handle as Arc<dyn Sandbox>)
    }

    /// Deletes without attaching first: a sandbox in any state, or one Boat
    /// no longer knows, is handled the same.
    async fn delete(&self, id: &SandboxId, events: Option<EventContext>) -> Result<()> {
        let emitter = EventEmitter::new(self.kind.clone(), events);
        let client = self.client.clone();
        let timing = self.timing.clone();
        emitter
            .run(
                EventSubject::sandbox(Some(id.clone())),
                Action::Delete,
                |_| async move { sandbox::delete_sandbox(&client, id.as_str(), &timing).await },
            )
            .await
    }

    async fn list(&self, filter: &SandboxFilter) -> Result<Vec<SandboxStatus>> {
        let sandboxes = self
            .client
            .list(&filter.labels)
            .await
            .map_err(|error| boat_error(&error))?;
        sandboxes
            .iter()
            // A label filter Boat ignored must not widen the answer.
            .filter(|sandbox| {
                filter
                    .labels
                    .iter()
                    .all(|(key, value)| sandbox.labels.get(key) == Some(value))
            })
            .filter(|sandbox| sandbox.state != "cancelled")
            .map(status_of)
            .collect()
    }

    /// Reads `/limits`, and `/me` when the key bills a personal wallet, for
    /// the account's identity. Never opens SSH and never starts a machine.
    async fn health(&self) -> Result<ProviderHealth> {
        let limits = match self.client.limits().await {
            Ok(limits) => limits,
            Err(error) => return Ok(unhealthy(&error)),
        };
        let identity = match &limits.team_id {
            Some(team) => Some(format!("team:{team}")),
            None => match self.client.me().await {
                Ok(me) => me.user.login.map(|login| format!("user:{login}")),
                Err(error) => return Ok(unhealthy(&error)),
            },
        };
        let mut health = ProviderHealth::new(HealthStatus::Ok);
        health.identity = identity;
        if !limits.can_start {
            health.message = Some(format!(
                "Boat will not start a sandbox now: {}",
                limits
                    .start_blocked_reason
                    .as_deref()
                    .unwrap_or("the account's limits refuse a start")
            ));
        }
        Ok(health)
    }
}

fn unhealthy(error: &BoatError) -> ProviderHealth {
    let status = match error {
        BoatError::Api {
            status: 401 | 403, ..
        } => HealthStatus::Unauthorized,
        BoatError::Api { .. } | BoatError::Transport { .. } => HealthStatus::Unreachable,
    };
    let mut health = ProviderHealth::new(status);
    health.message = Some(error.to_string());
    health
}

/// What the driver declares: a VM over SSH and SFTP, with Boat's preview
/// URLs and desktop.
pub(crate) fn capabilities() -> Capabilities {
    let mut caps = Capabilities::minimal(Isolation::Vm);
    caps.lifecycle.timers = true;
    caps.lifecycle.refresh_activity = true;
    caps.lifecycle.labels = true;
    caps.lifecycle.update_network = true;
    caps.exec.live_streaming = true;
    caps.exec.streams_separated = true;
    caps.exec.stdin = true;
    caps.exec.stop = true;
    caps.exec.stdio_process = true;
    caps.exec.stdin_stream = true;
    caps.exec.environment = true;
    caps.fs.native = true;
    caps.fs.upload = true;
    caps.fs.download = true;
    caps.fs.permissions = true;
    caps.search.supported = true;
    caps.git.supported = true;
    caps.services.supported = true;
    let mut pty = PtyCaps::default();
    pty.resize = true;
    caps.pty = Some(pty);
    caps.access.preview_urls = true;
    caps.access.signed_preview_urls = true;
    caps.access.vnc = true;
    caps.network.allow_all = true;
    caps.network.block_all = true;
    caps.network.cidr_allow_list = true;
    caps.network.domain_allow_list = true;
    caps
}

pub(crate) fn sandbox_id(id: &str) -> Result<SandboxId> {
    SandboxId::try_new(id.to_owned())
        .map_err(|error| provider_failure(format!("Boat returned an unusable sandbox id: {error}")))
}

/// A create request and what the driver does after it.
#[derive(Debug)]
pub(crate) struct CreatePlan {
    pub(crate) request:     CreateSandboxRequest,
    pub(crate) config:      BoatProviderConfig,
    /// Absolute, or relative to `$HOME`; empty means `$HOME/workspace`.
    pub(crate) working_dir: String,
}

/// Maps a spec onto Boat's create request. Refuses what Boat cannot do
/// rather than ignoring it.
pub(crate) fn plan_create(spec: &SandboxSpec) -> Result<CreatePlan> {
    let config: BoatProviderConfig = if spec.provider_config.is_null() {
        BoatProviderConfig::default()
    } else {
        serde_json::from_value(spec.provider_config.clone())
            .map_err(|error| Error::invalid_spec("provider_config", error.to_string()))?
    };
    let from = match &spec.source {
        SandboxSource::Snapshot { id } if id.as_str() == BASE_SNAPSHOT => None,
        SandboxSource::Snapshot { id } => Some(id.as_str().to_owned()),
        SandboxSource::Image { .. } | SandboxSource::Dockerfile { .. } => {
            return Err(Error::invalid_spec(
                "source",
                "Boat sandboxes start from Boat's base image or a saved snapshot; install \
                 tools with a bootstrap script (.fabro/sandbox/bootstrap.sh) instead of an \
                 image or a Dockerfile",
            ));
        }
        SandboxSource::HostDirectory => {
            return Err(Error::invalid_spec(
                "source",
                "a Boat sandbox cannot use a host directory",
            ));
        }
        _ => return Err(Error::invalid_spec("source", "unknown sandbox source")),
    };
    if !spec.volumes.is_empty() {
        return Err(Error::invalid_spec(
            "volumes",
            "Boat sandboxes have no volumes",
        ));
    }
    let size = sizes::choose_size(config.size.as_deref(), &spec.resources)?;
    let working_dir = spec
        .working_directory
        .clone()
        .unwrap_or_default()
        .trim()
        .to_owned();
    let mut labels = spec.labels.clone();
    if working_dir.starts_with('/') {
        labels.insert(WORKING_DIRECTORY_LABEL.to_owned(), working_dir.clone());
    }
    check_labels(&labels)?;
    let request = CreateSandboxRequest {
        machine_type: Some(size.size.name.to_owned()),
        ttl_seconds: FALLBACK_TTL_SECONDS,
        labels,
        no_env: true,
        name: spec.name.clone(),
        from,
        network: network_request(&spec.network, false),
    };
    Ok(CreatePlan {
        request,
        config,
        working_dir,
    })
}

pub(crate) fn check_labels(labels: &BTreeMap<String, String>) -> Result<()> {
    // One slot stays free for the working-directory label added after
    // create.
    if labels.len() > MAX_LABELS {
        return Err(Error::invalid_spec(
            "labels",
            format!("Boat accepts at most {MAX_LABELS} labels on a sandbox"),
        ));
    }
    for (key, value) in labels {
        let valid_key = key.len() <= 63
            && key
                .bytes()
                .next()
                .is_some_and(|first| first.is_ascii_alphanumeric())
            && key.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'/' | b'-')
            });
        if !valid_key {
            return Err(Error::invalid_spec(
                "labels",
                format!("Boat refuses the label key {key:?}"),
            ));
        }
        if value.len() > 256 {
            return Err(Error::invalid_spec(
                "labels",
                format!("the value of label {key:?} is longer than Boat's 256 bytes"),
            ));
        }
    }
    Ok(())
}

/// The auto-stop the spec asks for, in seconds.
pub(crate) fn requested_ttl(spec: &SandboxSpec) -> Option<u64> {
    spec.timers
        .ttl
        .or(spec.timers.auto_stop_after_idle)
        .map(|duration| duration.as_secs().max(1))
}

pub(crate) fn ttl_of(timers: &sandbox_driver::LifecycleTimers) -> Option<Duration> {
    timers.ttl.or(timers.auto_stop_after_idle)
}

/// Boat's network body for a policy. On create an open policy sends
/// nothing, so a key without `network.write` and a plan without network
/// controls still create; on update it names the mode.
pub(crate) fn network_request(
    policy: &NetworkPolicy,
    explicit: bool,
) -> Option<NetworkPolicyRequest> {
    match policy {
        NetworkPolicy::ProviderDefault => explicit.then(|| NetworkPolicyRequest {
            mode:  "environment".to_owned(),
            allow: Vec::new(),
        }),
        NetworkPolicy::AllowAll => explicit.then(|| NetworkPolicyRequest {
            mode:  "open".to_owned(),
            allow: Vec::new(),
        }),
        NetworkPolicy::Block => Some(NetworkPolicyRequest {
            mode:  "deny".to_owned(),
            allow: Vec::new(),
        }),
        NetworkPolicy::CidrAllowList { cidrs } => Some(NetworkPolicyRequest {
            mode:  "allow".to_owned(),
            allow: cidrs.clone(),
        }),
        NetworkPolicy::DomainAllowList { domains } => Some(NetworkPolicyRequest {
            mode:  "allow".to_owned(),
            allow: domains.clone(),
        }),
        _ => None,
    }
}

/// The driver's policy for what Boat reports.
pub(crate) fn network_policy(sandbox: &BoatSandbox) -> Option<NetworkPolicy> {
    let network = sandbox.network.as_ref()?;
    Some(match network.mode.as_str() {
        "deny" => NetworkPolicy::Block,
        "allow" => {
            let cidr =
                |entry: &String| entry.contains('/') || entry.parse::<std::net::IpAddr>().is_ok();
            if network.allow.iter().all(cidr) {
                NetworkPolicy::CidrAllowList {
                    cidrs: network.allow.clone(),
                }
            } else {
                NetworkPolicy::DomainAllowList {
                    domains: network.allow.clone(),
                }
            }
        }
        "open" => NetworkPolicy::AllowAll,
        _ => NetworkPolicy::ProviderDefault,
    })
}

#[cfg(test)]
mod tests {
    use sandbox_driver::{Resources, SnapshotId};

    use super::*;
    use crate::client::SandboxNetwork;

    fn spec() -> SandboxSpec {
        SandboxSpec::new(SandboxSource::Snapshot {
            id: SnapshotId::try_new(BASE_SNAPSHOT.to_owned()).unwrap(),
        })
        .label("petri.run", "run-1")
    }

    #[test]
    fn base_snapshot_sends_no_from_and_no_network() {
        let plan = plan_create(&spec()).unwrap();
        let body = serde_json::to_value(&plan.request).unwrap();
        assert_eq!(body["type"], "default");
        assert_eq!(body["noEnv"], true);
        assert_eq!(body["labels"]["petri.run"], "run-1");
        assert!(body.get("from").is_none());
        assert!(body.get("network").is_none());
        assert!(body.get("env").is_none());
    }

    #[test]
    fn images_and_dockerfiles_are_refused_with_the_bootstrap_hint() {
        let spec = SandboxSpec::new(SandboxSource::Image {
            reference: "ubuntu:24.04".to_owned(),
        });
        let error = plan_create(&spec).unwrap_err().to_string();
        assert!(error.contains("bootstrap.sh"), "{error}");
    }

    #[test]
    fn block_sends_deny_and_reads_back_as_blocked() {
        let plan = plan_create(&spec().network(NetworkPolicy::Block)).unwrap();
        assert_eq!(plan.request.network.as_ref().unwrap().mode, "deny");
        let sandbox = BoatSandbox {
            network: Some(SandboxNetwork {
                mode: "deny".to_owned(),
                ..SandboxNetwork::default()
            }),
            ..BoatSandbox::default()
        };
        assert_eq!(network_policy(&sandbox), Some(NetworkPolicy::Block));
    }

    #[test]
    fn resources_choose_the_smallest_covering_size() {
        let mut resources = Resources::default();
        resources.cpu_cores = Some(6);
        let plan = plan_create(&spec().resources(resources)).unwrap();
        assert_eq!(plan.request.machine_type.as_deref(), Some("large"));
    }

    #[test]
    fn a_named_size_comes_as_type() {
        let plan =
            plan_create(&spec().provider_config(serde_json::json!({"type": "large"}))).unwrap();
        assert_eq!(plan.request.machine_type.as_deref(), Some("large"));
        assert!(plan_create(&spec().provider_config(serde_json::json!({"type": "huge"}))).is_err());
        assert!(plan_create(&spec().provider_config(serde_json::json!({"cpu": 2}))).is_err());
    }

    #[test]
    fn an_absolute_working_directory_is_recorded_in_a_label() {
        let plan = plan_create(&spec().working_directory("/srv/app")).unwrap();
        assert_eq!(
            plan.request
                .labels
                .get(WORKING_DIRECTORY_LABEL)
                .map(String::as_str),
            Some("/srv/app")
        );
    }

    #[test]
    fn bad_label_keys_are_refused_before_boat_sees_them() {
        assert!(plan_create(&spec().label("-bad", "x")).is_err());
    }
}
