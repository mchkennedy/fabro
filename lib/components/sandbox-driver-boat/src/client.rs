//! A hand-written client for the parts of Boat's v1 HTTP API the driver uses.
//!
//! Request and response shapes follow Boat's published OpenAPI document
//! (`https://docs.boat.dev/openapi/boat-v1.yaml`). Every type ignores fields it
//! does not name, so a field Boat adds later never breaks a response.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
use reqwest::{Method, RequestBuilder, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::time;

/// Boat's public API base URL.
pub const DEFAULT_API_URL: &str = "https://boat.dev/api/v1";

/// How long a single HTTP request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_mins(1);
/// The longest `Retry-After` the client waits out on its own. A longer wait
/// is reported to the caller instead.
const MAX_RETRY_WAIT: Duration = Duration::from_mins(1);
/// How many times a start that Boat refused for a start window is retried.
const MAX_START_RETRIES: u32 = 3;
/// The wait before sending a start again whose answer was lost.
const LOST_ANSWER_WAIT: Duration = Duration::from_millis(500);

/// Where the client finds Boat and which account it acts for.
#[derive(Clone)]
pub struct BoatConfig {
    api_key:     Arc<str>,
    /// Base URL of the v1 API, without a trailing slash.
    pub api_url: String,
    /// The organization to bill and list (`X-Boat-Org`), when not the key's
    /// default wallet.
    pub org:     Option<String>,
}

impl BoatConfig {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: Arc::from(api_key.into()),
            api_url: DEFAULT_API_URL.to_owned(),
            org:     None,
        }
    }

    #[must_use]
    pub fn api_url(mut self, url: impl Into<String>) -> Self {
        url.into()
            .trim_end_matches('/')
            .clone_into(&mut self.api_url);
        self
    }

    #[must_use]
    pub fn org(mut self, org: Option<String>) -> Self {
        self.org = org.filter(|org| !org.is_empty());
        self
    }

    /// The API key. The driver derives each sandbox's SSH key from it, so it
    /// is never logged.
    pub(crate) fn api_key(&self) -> &str {
        &self.api_key
    }
}

impl fmt::Debug for BoatConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BoatConfig")
            .field("api_key", &"<redacted>")
            .field("api_url", &self.api_url)
            .field("org", &self.org)
            .finish()
    }
}

/// A failed Boat request.
#[derive(Debug, Clone, thiserror::Error)]
pub enum BoatError {
    /// Boat answered with an error envelope (or a non-success status).
    #[error("Boat answered {status} {code}: {message}")]
    Api {
        status:      u16,
        code:        String,
        message:     String,
        /// `Retry-After`, when Boat sent one.
        retry_after: Option<Duration>,
        /// `cause` on a `rate_limited` answer: `trial`, `plan`, `cap` or
        /// `ceiling`.
        cause:       Option<String>,
    },
    /// The request never got an answer, or the answer was not JSON of the
    /// expected shape.
    #[error("{context}: {message}")]
    Transport { context: String, message: String },
}

impl BoatError {
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Api { status, .. } => Some(*status),
            Self::Transport { .. } => None,
        }
    }

    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Api { code, .. } => Some(code),
            Self::Transport { .. } => None,
        }
    }

    pub fn is_not_found(&self) -> bool {
        self.status() == Some(404)
    }

    /// Whether the request may have been carried out with its answer lost:
    /// no answer, an unreadable one, or a gateway error.
    pub fn answer_may_be_lost(&self) -> bool {
        match self {
            Self::Transport { .. } => true,
            Self::Api { status, code, .. } => {
                matches!(status, 502 | 504) || (*status == 503 && code != "no_ready_machine")
            }
        }
    }

    /// Whether waiting for `Retry-After` and sending the same start again can
    /// succeed. Boat documents no general `retryable` field, so this matches
    /// on status and code: a full start window clears with time unless its
    /// cause is the plan's `ceiling`; the concurrent-sandbox cap
    /// (`limit_reached`, `member_limit_reached`), the trial compute cap and
    /// plan gates do not clear by waiting.
    pub fn start_is_retryable(&self) -> bool {
        match self {
            Self::Api {
                status: 429,
                code,
                cause,
                ..
            } => code == "rate_limited" && cause.as_deref() != Some("ceiling"),
            Self::Api {
                status: 503, code, ..
            } => code == "no_ready_machine",
            _ => false,
        }
    }

    fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Api { retry_after, .. } => *retry_after,
            Self::Transport { .. } => None,
        }
    }
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    #[serde(default)]
    code:             Option<String>,
    #[serde(default)]
    message:          Option<String>,
    #[serde(default)]
    error:            Option<ErrorDetail>,
    #[serde(default)]
    cause:            Option<String>,
    #[serde(default, rename = "retryAfterSeconds")]
    retry_after_secs: Option<f64>,
}

#[derive(Deserialize)]
struct ErrorDetail {
    #[serde(default)]
    code:    Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    details: Option<serde_json::Value>,
}

// --- Sandboxes ----------------------------------------------------------

/// `POST /sandboxes`.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSandboxRequest {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub machine_type: Option<String>,
    /// Never null: a sandbox Fabro loses track of must stop by itself.
    pub ttl_seconds:  u64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub labels:       BTreeMap<String, String>,
    /// Always true: the account's own secrets and AI sign-ins never reach a
    /// Fabro sandbox.
    pub no_env:       bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name:         Option<String>,
    /// A saved snapshot to start from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from:         Option<String>,
    /// Omitted unless the sandbox's outbound network is restricted, so an
    /// open sandbox works on every plan and with a key that lacks
    /// `network.write`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network:      Option<NetworkPolicyRequest>,
}

/// `network` on create and `PUT /sandboxes/{id}/network`. Inbound is never
/// sent: the driver needs SSH in, and naming it is refused below the plan
/// with network controls.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkPolicyRequest {
    pub mode:  String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSandboxRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extend_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels:      Option<BTreeMap<String, String>>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
}

/// Boat's sandbox object, reduced to what the driver reads.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoatSandbox {
    pub id:              String,
    #[serde(default)]
    pub name:            Option<String>,
    #[serde(default)]
    pub state:           String,
    #[serde(default)]
    pub error:           Option<String>,
    #[serde(default)]
    pub labels:          BTreeMap<String, String>,
    #[serde(default, rename = "type")]
    pub machine_type:    Option<String>,
    #[serde(default)]
    pub vcpu:            Option<u32>,
    #[serde(default, rename = "memoryGB")]
    pub memory_gb:       Option<u64>,
    #[serde(default)]
    pub url:             Option<String>,
    #[serde(default)]
    pub ip:              Option<String>,
    #[serde(default)]
    pub ssh_endpoint:    Option<String>,
    #[serde(default)]
    pub network:         Option<SandboxNetwork>,
    #[serde(default)]
    pub ttl_seconds:     Option<u64>,
    #[serde(default)]
    pub created_at:      Option<String>,
    #[serde(default)]
    pub updated_at:      Option<String>,
    #[serde(default)]
    pub stopped_at:      Option<String>,
    #[serde(default)]
    pub data_expired_at: Option<String>,
    #[serde(default)]
    pub stop:            Option<StopOperation>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxNetwork {
    #[serde(default)]
    pub mode:   String,
    #[serde(default)]
    pub allow:  Vec<String>,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopOperation {
    #[serde(default)]
    pub id:     Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub error:  Option<String>,
}

#[derive(Deserialize)]
struct SandboxEnvelope {
    sandbox: BoatSandbox,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SandboxListEnvelope {
    #[serde(default)]
    sandboxes: Vec<BoatSandbox>,
    #[serde(default)]
    page_info: Option<PageInfo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    #[serde(default)]
    next_cursor: Option<String>,
    #[serde(default)]
    has_more:    bool,
}

/// `POST /sandboxes/{id}/stop` and `/resume`.
#[derive(Clone, Debug, Deserialize)]
pub struct SandboxAction {
    #[serde(default)]
    pub status:    String,
    #[serde(default)]
    pub sandbox:   Option<BoatSandbox>,
    #[serde(default)]
    pub operation: Option<StopOperation>,
}

/// `DELETE /sandboxes/{id}` and `GET /deletion-operations/{id}`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletionOperation {
    pub id:     String,
    #[serde(default)]
    pub status: String,
}

#[derive(Deserialize)]
struct DeletionEnvelope {
    operation: DeletionOperation,
}

/// `POST /sandboxes/{id}/sshkey`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshKeyResponse {
    #[serde(default)]
    pub machine_ip:   Option<String>,
    #[serde(default)]
    pub ssh_user:     Option<String>,
    #[serde(default)]
    pub ssh_endpoint: Option<String>,
    #[serde(default)]
    pub host_key:     Option<String>,
}

/// `POST /sandboxes/{id}/host`.
#[derive(Clone, Deserialize)]
pub struct HostPortResponse {
    #[serde(default)]
    pub url: Option<String>,
}

impl fmt::Debug for HostPortResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostPortResponse")
            .field("url", &self.url.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// `POST /sandboxes/{id}/desktop?vnc=1`.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopResponse {
    #[serde(default)]
    pub desktop_url:  Option<String>,
    #[serde(default)]
    pub provisioning: bool,
}

impl fmt::Debug for DesktopResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DesktopResponse")
            .field(
                "desktop_url",
                &self.desktop_url.as_ref().map(|_| "<redacted>"),
            )
            .field("provisioning", &self.provisioning)
            .finish()
    }
}

// --- Account ------------------------------------------------------------

/// `GET /limits`, reduced to what the driver and Fabro read.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    #[serde(default)]
    pub can_start:            bool,
    #[serde(default)]
    pub start_blocked_reason: Option<String>,
    #[serde(default)]
    pub active_sandboxes:     Option<u64>,
    #[serde(default)]
    pub max_active_sandboxes: Option<u64>,
    #[serde(default)]
    pub sandbox_plan_key:     Option<String>,
    #[serde(default)]
    pub sandbox_plan_dollars: Option<f64>,
    #[serde(default)]
    pub team_id:              Option<String>,
    #[serde(default)]
    pub unlimited:            bool,
    #[serde(default)]
    pub start_limits:         Option<StartLimits>,
    #[serde(default)]
    pub wallet:               Option<Wallet>,
    #[serde(default)]
    pub plan_included:        Option<PlanIncluded>,
    #[serde(default)]
    pub overage_prices:       Option<OveragePrices>,
    #[serde(default)]
    pub next_start_dollars:   Option<f64>,
    #[serde(default)]
    pub machine_types:        Vec<MachineTypeAvailability>,
    #[serde(default)]
    pub features:             Vec<PlanFeature>,
    #[serde(default)]
    pub gift_limit:           Option<GiftLimit>,
}

impl Limits {
    /// The longest auto-stop the account accepts: a gifted account's
    /// `maxTtlSeconds`, two hours on a trial, else 30 days.
    pub fn max_ttl_seconds(&self) -> u64 {
        const TRIAL: u64 = 2 * 60 * 60;
        const PAID: u64 = 30 * 24 * 60 * 60;
        if let Some(cap) = self
            .gift_limit
            .as_ref()
            .and_then(|gift| gift.max_ttl_seconds)
        {
            return cap;
        }
        if self.sandbox_plan_key.as_deref() == Some("trial") {
            TRIAL
        } else {
            PAID
        }
    }

    pub fn machine_type(&self, name: &str) -> Option<&MachineTypeAvailability> {
        self.machine_types
            .iter()
            .find(|machine| machine.machine_type == name)
    }

    pub fn feature(&self, key: &str) -> Option<&PlanFeature> {
        self.features.iter().find(|feature| feature.key == key)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartLimits {
    #[serde(default)]
    pub per_minute: Option<u64>,
    #[serde(default)]
    pub per_hour:   Option<u64>,
    #[serde(default)]
    pub per_day:    Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Wallet {
    #[serde(default)]
    pub balance_dollars: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanIncluded {
    #[serde(default)]
    pub vm_hours:           Option<f64>,
    #[serde(default)]
    pub vm_hours_remaining: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OveragePrices {
    #[serde(default)]
    pub vm_hour_dollars: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MachineTypeAvailability {
    #[serde(rename = "type")]
    pub machine_type: String,
    #[serde(default)]
    pub available:    bool,
    #[serde(default)]
    pub reason:       Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanFeature {
    pub key:              String,
    #[serde(default)]
    pub label:            Option<String>,
    #[serde(default)]
    pub min_plan_dollars: Option<u64>,
    #[serde(default)]
    pub available:        bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GiftLimit {
    #[serde(default)]
    pub max_ttl_seconds: Option<u64>,
}

/// `GET /me`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Me {
    #[serde(default)]
    pub user: MeUser,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct MeUser {
    #[serde(default)]
    pub login: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
}

// --- Usage --------------------------------------------------------------

/// `GET /sandboxes/{id}/usage`: the billable machine time of one sandbox in
/// a window, with the peaks Fabro asks for. Boat answers for a deleted
/// sandbox for 30 days, with `deletedAt` set.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxUsageReport {
    pub sandbox_id:         String,
    #[serde(default)]
    pub sandbox_type:       Option<String>,
    #[serde(default)]
    pub billing_multiplier: Option<f64>,
    /// Billable machine-seconds, the size multiplier applied.
    #[serde(default)]
    pub seconds:            u64,
    /// `seconds` at list price.
    #[serde(default)]
    pub dollars:            f64,
    #[serde(default)]
    pub running:            bool,
    #[serde(default)]
    pub deleted_at:         Option<String>,
    #[serde(default)]
    pub peak_memory_bytes:  Option<u64>,
    #[serde(default)]
    pub peak_cpu:           Option<f32>,
    #[serde(default)]
    pub oom_kills:          Option<u32>,
}

/// How far back `GET /sandboxes/{id}/metrics` reaches.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    strum::Display,
    strum::EnumString,
    strum::IntoStaticStr,
)]
pub enum MetricsRange {
    #[serde(rename = "1h")]
    #[strum(serialize = "1h")]
    Hour,
    #[serde(rename = "24h")]
    #[strum(serialize = "24h")]
    Day,
    #[serde(rename = "1w")]
    #[strum(serialize = "1w")]
    Week,
}

/// `GET /sandboxes/{id}/metrics`: a sandbox's load over time, oldest point
/// first, at most 180 points.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxMetrics {
    #[serde(default)]
    pub series:  Vec<MetricPoint>,
    #[serde(default)]
    pub current: Option<MetricPoint>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricPoint {
    /// Milliseconds since the Unix epoch.
    pub ts:            i64,
    #[serde(default)]
    pub cpu_pct:       Option<f64>,
    #[serde(default)]
    pub mem_pct:       Option<f64>,
    #[serde(default)]
    pub disk_pct:      Option<f64>,
    #[serde(default)]
    pub mem_used_mb:   Option<f64>,
    #[serde(default)]
    pub mem_total_mb:  Option<f64>,
    #[serde(default)]
    pub disk_used_gb:  Option<f64>,
    #[serde(default)]
    pub disk_total_gb: Option<f64>,
}

/// `GET /usage?groupBy=label:<key>`: one wallet's machine time summed for
/// each value of one label, deleted sandboxes included.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageByLabel {
    #[serde(default)]
    pub groups:   Vec<UsageGroup>,
    #[serde(default)]
    pub total:    Option<UsageGroup>,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageGroup {
    /// The label's value; `None` for sandboxes without it.
    #[serde(default)]
    pub value:     Option<String>,
    #[serde(default)]
    pub sandboxes: u64,
    #[serde(default)]
    pub seconds:   u64,
    #[serde(default)]
    pub dollars:   f64,
}

/// The longest window `GET /usage` answers for. Boat counts it on its own
/// clock, up to the moment the request arrives.
pub const USAGE_WINDOW_LIMIT: Duration = Duration::from_secs(31 * 24 * 60 * 60);

/// The longest window to ask `usage_by_label` for: an hour short of
/// [`USAGE_WINDOW_LIMIT`]. A window that starts exactly at the limit on this
/// machine's clock is already past it on Boat's when the request arrives, and
/// Boat refuses it (`400 invalid_window`); the hour also covers the two
/// clocks disagreeing.
pub const LONGEST_USAGE_WINDOW: Duration =
    Duration::from_secs(USAGE_WINDOW_LIMIT.as_secs() - 60 * 60);

/// A time as the usage endpoints take it: Unix epoch seconds.
fn epoch_seconds(time: SystemTime) -> String {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
        .to_string()
}

// --- The client ---------------------------------------------------------

/// The Boat HTTP client. Cheap to clone.
#[derive(Clone)]
pub struct BoatClient {
    http:   reqwest::Client,
    config: BoatConfig,
}

impl fmt::Debug for BoatClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BoatClient")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl BoatClient {
    /// A client with its own HTTP connection pool.
    pub fn new(config: BoatConfig) -> Result<Self, BoatError> {
        #[expect(
            clippy::disallowed_methods,
            reason = "this crate stays free of fabro-* crates so it can move upstream; hosts \
                      that want their own HTTP client pass it to with_http"
        )]
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|error| BoatError::Transport {
                context: "building the Boat HTTP client".to_owned(),
                message: error.to_string(),
            })?;
        Ok(Self { http, config })
    }

    /// A client over a caller's HTTP client (proxy settings, test clients).
    pub fn with_http(http: reqwest::Client, config: BoatConfig) -> Self {
        Self { http, config }
    }

    pub fn config(&self) -> &BoatConfig {
        &self.config
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let url = format!("{}{path}", self.config.api_url);
        let mut builder = self
            .http
            .request(method, url)
            .bearer_auth(self.config.api_key())
            .timeout(REQUEST_TIMEOUT);
        if let Some(org) = &self.config.org {
            builder = builder.header("X-Boat-Org", org);
        }
        builder
    }

    async fn send<T: DeserializeOwned>(
        &self,
        context: &str,
        builder: RequestBuilder,
    ) -> Result<T, BoatError> {
        let response = builder.send().await.map_err(|error| BoatError::Transport {
            context: context.to_owned(),
            // reqwest's message can carry the URL; the URL carries no secret
            // (the key travels in a header).
            message: error.without_url().to_string(),
        })?;
        let status = response.status();
        let headers = response.headers().clone();
        let body = response
            .bytes()
            .await
            .map_err(|error| BoatError::Transport {
                context: context.to_owned(),
                message: error.without_url().to_string(),
            })?;
        if !status.is_success() {
            return Err(api_error(status, &headers, &body));
        }
        serde_json::from_slice(&body).map_err(|error| BoatError::Transport {
            context: context.to_owned(),
            message: format!("unexpected response: {error}"),
        })
    }

    /// Sends a request that starts a machine (create, resume), waiting out
    /// start windows that clear with time.
    async fn send_start<T: DeserializeOwned>(
        &self,
        context: &str,
        make: impl Fn() -> RequestBuilder,
    ) -> Result<T, BoatError> {
        let mut attempt = 0;
        loop {
            match self.send(context, make()).await {
                Err(error) if error.start_is_retryable() && attempt < MAX_START_RETRIES => {
                    let wait = error.retry_after().unwrap_or(Duration::from_secs(5));
                    if wait > MAX_RETRY_WAIT {
                        return Err(error);
                    }
                    attempt += 1;
                    tracing::info!(
                        provider_kind = "boat",
                        code = error.code().unwrap_or_default(),
                        wait_secs = wait.as_secs(),
                        attempt,
                        "Boat refused a start for now; waiting before trying again"
                    );
                    time::sleep(wait).await;
                }
                // The start may have been accepted with its answer lost:
                // sending it again under the same idempotency key returns
                // the machine it made rather than a second one.
                Err(error) if error.answer_may_be_lost() && attempt < MAX_START_RETRIES => {
                    attempt += 1;
                    tracing::info!(
                        provider_kind = "boat",
                        error = %error,
                        attempt,
                        "a Boat start got no usable answer; sending it again"
                    );
                    time::sleep(LOST_ANSWER_WAIT).await;
                }
                other => return other,
            }
        }
    }

    /// `POST /sandboxes`. The idempotency key makes a retried create after a
    /// lost response return the same sandbox.
    pub async fn create(
        &self,
        request: &CreateSandboxRequest,
        idempotency_key: &str,
    ) -> Result<BoatSandbox, BoatError> {
        let envelope: SandboxEnvelope = self
            .send_start("creating a Boat sandbox", || {
                self.request(Method::POST, "/sandboxes")
                    .header("Idempotency-Key", idempotency_key)
                    .json(request)
            })
            .await?;
        Ok(envelope.sandbox)
    }

    pub async fn get(&self, id: &str) -> Result<BoatSandbox, BoatError> {
        let envelope: SandboxEnvelope = self
            .send(
                "reading a Boat sandbox",
                self.request(Method::GET, &format!("/sandboxes/{}", path_segment(id))),
            )
            .await?;
        Ok(envelope.sandbox)
    }

    /// `GET /sandboxes?label=k=v...`, every page.
    pub async fn list(
        &self,
        labels: &BTreeMap<String, String>,
    ) -> Result<Vec<BoatSandbox>, BoatError> {
        let mut sandboxes = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut query: Vec<(&str, String)> = labels
                .iter()
                .map(|(key, value)| ("label", format!("{key}={value}")))
                .collect();
            query.push(("limit", "200".to_owned()));
            if let Some(cursor) = &cursor {
                query.push(("cursor", cursor.clone()));
            }
            let page: SandboxListEnvelope = self
                .send(
                    "listing Boat sandboxes",
                    self.request(Method::GET, "/sandboxes").query(&query),
                )
                .await?;
            sandboxes.extend(page.sandboxes);
            match page.page_info {
                Some(PageInfo {
                    next_cursor: Some(next),
                    has_more: true,
                }) => cursor = Some(next),
                _ => break,
            }
        }
        Ok(sandboxes)
    }

    pub async fn stop(&self, id: &str) -> Result<SandboxAction, BoatError> {
        self.send(
            "stopping a Boat sandbox",
            self.request(
                Method::POST,
                &format!("/sandboxes/{}/stop", path_segment(id)),
            )
            .json(&serde_json::json!({})),
        )
        .await
    }

    pub async fn resume(
        &self,
        id: &str,
        request: &ResumeRequest,
    ) -> Result<SandboxAction, BoatError> {
        self.send_start("resuming a Boat sandbox", || {
            self.request(
                Method::POST,
                &format!("/sandboxes/{}/resume", path_segment(id)),
            )
            .json(request)
        })
        .await
    }

    /// `DELETE /sandboxes/{id}` with the confirmation header Boat requires.
    pub async fn delete(&self, id: &str) -> Result<DeletionOperation, BoatError> {
        let envelope: DeletionEnvelope = self
            .send(
                "deleting a Boat sandbox",
                self.request(Method::DELETE, &format!("/sandboxes/{}", path_segment(id)))
                    .header("X-Ascii-Confirm-Delete", id),
            )
            .await?;
        Ok(envelope.operation)
    }

    pub async fn deletion_operation(&self, id: &str) -> Result<DeletionOperation, BoatError> {
        let envelope: DeletionEnvelope = self
            .send(
                "reading a Boat deletion",
                self.request(
                    Method::GET,
                    &format!("/deletion-operations/{}", path_segment(id)),
                ),
            )
            .await?;
        Ok(envelope.operation)
    }

    pub async fn update(
        &self,
        id: &str,
        request: &UpdateSandboxRequest,
    ) -> Result<BoatSandbox, BoatError> {
        let envelope: SandboxEnvelope = self
            .send(
                "updating a Boat sandbox",
                self.request(Method::PATCH, &format!("/sandboxes/{}", path_segment(id)))
                    .json(request),
            )
            .await?;
        Ok(envelope.sandbox)
    }

    pub async fn set_network(
        &self,
        id: &str,
        request: &NetworkPolicyRequest,
    ) -> Result<(), BoatError> {
        let _: serde_json::Value = self
            .send(
                "setting a Boat sandbox's network policy",
                self.request(
                    Method::PUT,
                    &format!("/sandboxes/{}/network", path_segment(id)),
                )
                .json(request),
            )
            .await?;
        Ok(())
    }

    /// Authorizes `public_key` (OpenSSH format) for user `user`.
    pub async fn ssh_key(&self, id: &str, public_key: &str) -> Result<SshKeyResponse, BoatError> {
        self.send(
            "registering an SSH key with a Boat sandbox",
            self.request(
                Method::POST,
                &format!("/sandboxes/{}/sshkey", path_segment(id)),
            )
            .json(&serde_json::json!({ "key": public_key })),
        )
        .await
    }

    pub async fn host_port(&self, id: &str, port: u16) -> Result<HostPortResponse, BoatError> {
        self.send(
            "hosting a Boat sandbox port",
            self.request(
                Method::POST,
                &format!("/sandboxes/{}/host", path_segment(id)),
            )
            .json(&serde_json::json!({ "port": port, "localhost": true })),
        )
        .await
    }

    pub async fn desktop_vnc(&self, id: &str) -> Result<DesktopResponse, BoatError> {
        self.send(
            "opening a Boat sandbox desktop",
            self.request(
                Method::POST,
                &format!("/sandboxes/{}/desktop", path_segment(id)),
            )
            .query(&[("vnc", "1")])
            .json(&serde_json::json!({})),
        )
        .await
    }

    /// `GET /limits?include=features`.
    pub async fn limits(&self) -> Result<Limits, BoatError> {
        self.send(
            "reading the Boat account's limits",
            self.request(Method::GET, "/limits")
                .query(&[("include", "features")]),
        )
        .await
    }

    pub async fn me(&self) -> Result<Me, BoatError> {
        self.send("reading the Boat account", self.request(Method::GET, "/me"))
            .await
    }

    /// `GET /sandboxes/{id}/usage` with the peaks and the delete time, from
    /// `since` (the sandbox's creation when `None`) to now.
    pub async fn usage(
        &self,
        id: &str,
        since: Option<SystemTime>,
    ) -> Result<SandboxUsageReport, BoatError> {
        let mut query = vec![(
            "include",
            "peakMemoryBytes,peakCpu,oomKills,deletedAt".to_owned(),
        )];
        if let Some(since) = since {
            query.push(("since", epoch_seconds(since)));
        }
        self.send(
            "reading a Boat sandbox's usage",
            self.request(
                Method::GET,
                &format!("/sandboxes/{}/usage", path_segment(id)),
            )
            .query(&query),
        )
        .await
    }

    /// `GET /sandboxes/{id}/metrics`. A sandbox with monitoring off answers
    /// `409 monitoring_off`.
    pub async fn metrics(
        &self,
        id: &str,
        range: MetricsRange,
    ) -> Result<SandboxMetrics, BoatError> {
        let range: &'static str = range.into();
        self.send(
            "reading a Boat sandbox's metrics",
            self.request(
                Method::GET,
                &format!("/sandboxes/{}/metrics", path_segment(id)),
            )
            .query(&[("range", range)]),
        )
        .await
    }

    /// `GET /usage?groupBy=label:<key>` from `since` (the start of the month
    /// when `None`) to now. Boat refuses a window longer than
    /// [`USAGE_WINDOW_LIMIT`]: start it no earlier than
    /// [`LONGEST_USAGE_WINDOW`] ago.
    pub async fn usage_by_label(
        &self,
        key: &str,
        since: Option<SystemTime>,
    ) -> Result<UsageByLabel, BoatError> {
        let mut query = vec![("groupBy", format!("label:{key}"))];
        if let Some(since) = since {
            query.push(("since", epoch_seconds(since)));
        }
        self.send(
            "reading the Boat account's usage",
            self.request(Method::GET, "/usage").query(&query),
        )
        .await
    }
}

/// Boat ids are `bx_` plus base-32 characters; anything else is escaped so it
/// cannot change the request path.
fn path_segment(value: &str) -> String {
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.') {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

fn api_error(status: StatusCode, headers: &HeaderMap, body: &[u8]) -> BoatError {
    let envelope: Option<ErrorEnvelope> = serde_json::from_slice(body).ok();
    let header_retry = headers
        .get(RETRY_AFTER)
        .and_then(|value: &HeaderValue| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs);
    let (code, message, cause, body_retry) = match envelope {
        Some(envelope) => {
            let detail_cause = envelope
                .error
                .as_ref()
                .and_then(|detail| detail.details.as_ref())
                .and_then(|details| details.get("cause"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            let code = envelope
                .code
                .or_else(|| envelope.error.as_ref().and_then(|e| e.code.clone()))
                .unwrap_or_else(|| status.as_u16().to_string());
            let message = envelope
                .message
                .or_else(|| envelope.error.as_ref().and_then(|e| e.message.clone()))
                .unwrap_or_else(|| status.to_string());
            let body_retry = envelope
                .retry_after_secs
                .filter(|secs| secs.is_finite() && *secs >= 0.0)
                .map(Duration::from_secs_f64);
            (code, message, envelope.cause.or(detail_cause), body_retry)
        }
        None => (
            status.as_u16().to_string(),
            status.canonical_reason().unwrap_or("error").to_owned(),
            None,
            None,
        ),
    };
    BoatError::Api {
        status: status.as_u16(),
        code,
        message,
        retry_after: header_retry.or(body_retry),
        cause,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate_limited(cause: &str) -> BoatError {
        BoatError::Api {
            status:      429,
            code:        "rate_limited".to_owned(),
            message:     "start limit".to_owned(),
            retry_after: Some(Duration::from_secs(3)),
            cause:       Some(cause.to_owned()),
        }
    }

    #[test]
    fn only_start_windows_that_clear_with_time_are_retried() {
        assert!(rate_limited("plan").start_is_retryable());
        assert!(!rate_limited("ceiling").start_is_retryable());
        for code in [
            "limit_reached",
            "member_limit_reached",
            "trial_compute_limit_reached",
        ] {
            let error = BoatError::Api {
                status:      429,
                code:        code.to_owned(),
                message:     String::new(),
                retry_after: Some(Duration::from_secs(1)),
                cause:       None,
            };
            assert!(!error.start_is_retryable(), "{code}");
        }
        let plan = BoatError::Api {
            status:      403,
            code:        "plan_required".to_owned(),
            message:     String::new(),
            retry_after: None,
            cause:       None,
        };
        assert!(!plan.start_is_retryable());
    }

    #[test]
    fn error_envelopes_parse_code_message_and_retry_after() {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, HeaderValue::from_static("7"));
        let body = br#"{"ok":false,"type":"sandbox.error","status":429,"code":"rate_limited",
            "message":"Start limit reached","requestId":"req_1","cause":"plan",
            "error":{"code":"rate_limited","message":"Start limit reached","status":429}}"#;
        let error = api_error(StatusCode::TOO_MANY_REQUESTS, &headers, body);
        let BoatError::Api {
            status,
            code,
            message,
            retry_after,
            cause,
        } = error
        else {
            panic!("api error");
        };
        assert_eq!(status, 429);
        assert_eq!(code, "rate_limited");
        assert_eq!(message, "Start limit reached");
        assert_eq!(retry_after, Some(Duration::from_secs(7)));
        assert_eq!(cause.as_deref(), Some("plan"));
    }

    #[test]
    fn path_segments_cannot_escape_the_path() {
        assert_eq!(path_segment("bx_23456789"), "bx_23456789");
        assert_eq!(path_segment("../x?y"), "..%2Fx%3Fy");
    }

    #[test]
    fn ttl_cap_follows_trial_gift_and_paid_plans() {
        let mut limits = Limits {
            sandbox_plan_key: Some("trial".to_owned()),
            ..Limits::default()
        };
        assert_eq!(limits.max_ttl_seconds(), 7200);
        limits.sandbox_plan_key = Some("box_20".to_owned());
        assert_eq!(limits.max_ttl_seconds(), 30 * 24 * 3600);
        limits.gift_limit = Some(GiftLimit {
            max_ttl_seconds: Some(900),
        });
        assert_eq!(limits.max_ttl_seconds(), 900);
    }

    #[test]
    fn create_requests_never_carry_a_null_ttl_or_an_open_network() {
        let request = CreateSandboxRequest {
            machine_type: Some("default".to_owned()),
            ttl_seconds: 3600,
            no_env: true,
            ..CreateSandboxRequest::default()
        };
        let json = serde_json::to_value(&request).expect("json");
        assert_eq!(json["ttlSeconds"], 3600);
        assert_eq!(json["noEnv"], true);
        assert!(json.get("network").is_none());
        assert!(json.get("env").is_none());
        assert!(json.get("environment").is_none());
    }
}
