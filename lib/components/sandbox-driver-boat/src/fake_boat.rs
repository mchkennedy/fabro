//! An in-process fake of Boat, for tests: the HTTP API the driver uses,
//! built from the shapes in Boat's OpenAPI document, and an SSH server per
//! "machine" that runs commands and serves SFTP on this computer.
//!
//! Each sandbox gets its own temporary `$HOME`. Commands run through local
//! `bash` with that `HOME`; SFTP works on the local filesystem. Every start
//! (create and resume) brings up a new SSH listener, and a resume can hand
//! out a new host key, as Boat's machines do.
//!
//! Only compiled with the `test-support` feature. The API key it accepts is
//! obviously fake.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{PrivateKey, PublicKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, ChannelMsg};
use russh_sftp::extensions::POSIX_RENAME;
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Packet, SftpHandle, SftpString,
    Status, StatusCode as SftpStatus, Version,
};
use russh_sftp::server as sftp_server;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::fs;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::client::{BoatClient, BoatConfig, USAGE_WINDOW_LIMIT};
use crate::provider::BoatProvider;
use crate::sandbox::Timing;

/// The only key the fake accepts. Not a real Boat key.
pub const FAKE_API_KEY: &str = "boat_fake_0000000000000000_not_a_real_key";

/// What a second `POST /sshkey` does with the first key. Boat's docs
/// suggest keys accumulate; the driver must work either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeyMode {
    #[default]
    Append,
    Replace,
}

/// How the fake behaves.
#[derive(Clone, Debug)]
pub struct FakeOptions {
    pub key_mode: KeyMode,
    /// A resume brings up the machine with a new host key (Boat's
    /// documented behaviour). Off keeps the key across resumes.
    pub rotate_host_key_on_resume: bool,
    /// The account has network controls; without them `PUT /network` and a
    /// create that names a network answer `403 plan_required`.
    pub network_controls: bool,
    /// The body of `GET /limits`.
    pub limits: Value,
    /// The body of `GET /me`.
    pub me: Value,
    /// `POST /host` answers Boat's shape (`https://...?_token=...`) instead
    /// of a URL on this computer.
    pub token_in_preview_urls: bool,
}

impl Default for FakeOptions {
    fn default() -> Self {
        Self {
            key_mode: KeyMode::Append,
            rotate_host_key_on_resume: true,
            network_controls: true,
            limits: json!({
                "canStart": true,
                "activeSandboxes": 0,
                "maxActiveSandboxes": 20,
                "sandboxPlanKey": "pro",
                "unlimited": false,
                "wallet": {"balanceDollars": 50.0},
                "overagePrices": {"vmHourDollars": 0.036},
                "machineTypes": [
                    {"type": "small", "available": true},
                    {"type": "default", "available": true},
                    {"type": "large", "available": true},
                    {"type": "xlarge", "available": false, "reason": "plan_required"}
                ],
                "features": [
                    {"key": "networkControls", "label": "Network controls", "available": true}
                ]
            }),
            me: json!({"user": {"login": "fake-user"}}),
            token_in_preview_urls: false,
        }
    }
}

/// One request the fake answered.
#[derive(Clone, Debug)]
pub struct RecordedRequest {
    pub method:          String,
    pub path:            String,
    pub query:           String,
    pub idempotency_key: Option<String>,
    pub confirm_delete:  Option<String>,
    pub body:            Value,
}

/// A scripted failure: the next `times` requests whose method matches and
/// whose path ends with `path_suffix` get this error.
#[derive(Clone, Debug)]
pub struct InjectedFailure {
    pub method:      String,
    pub path_suffix: String,
    pub status:      u16,
    pub code:        String,
    pub message:     String,
    pub retry_after: Option<u64>,
    pub details:     Value,
    pub times:       usize,
}

impl InjectedFailure {
    pub fn new(method: &str, path_suffix: &str, status: u16, code: &str) -> Self {
        Self {
            method: method.to_owned(),
            path_suffix: path_suffix.to_owned(),
            status,
            code: code.to_owned(),
            message: format!("injected {code}"),
            retry_after: None,
            details: Value::Null,
            times: 1,
        }
    }

    #[must_use]
    pub fn retry_after(mut self, seconds: u64) -> Self {
        self.retry_after = Some(seconds);
        self
    }

    #[must_use]
    pub fn details(mut self, details: Value) -> Self {
        self.details = details;
        self
    }

    #[must_use]
    pub fn times(mut self, times: usize) -> Self {
        self.times = times;
        self
    }
}

/// The running fake.
pub struct FakeBoat {
    inner:  Arc<Inner>,
    addr:   SocketAddr,
    server: JoinHandle<()>,
}

impl Drop for FakeBoat {
    fn drop(&mut self) {
        self.server.abort();
        let mut state = self.inner.lock();
        for sandbox in state.sandboxes.values_mut() {
            sandbox.stop_machine();
        }
    }
}

struct Inner {
    options: FakeOptions,
    state:   Mutex<FakeState>,
}

impl Inner {
    fn lock(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
struct FakeState {
    next_id:     usize,
    sandboxes:   BTreeMap<String, FakeSandbox>,
    idempotency: HashMap<String, String>,
    deletions:   HashMap<String, usize>,
    requests:    Vec<RecordedRequest>,
    failures:    Vec<InjectedFailure>,
    desktop:     HashMap<String, usize>,
    /// Saved snapshots by name: the files a machine created `from` one
    /// starts with in its home, by path relative to the home.
    snapshots:   HashMap<String, Vec<(PathBuf, Vec<u8>)>>,
}

struct FakeSandbox {
    id:           String,
    name:         Option<String>,
    state:        String,
    labels:       BTreeMap<String, String>,
    machine_type: String,
    ttl_seconds:  u64,
    network:      Option<(String, Vec<String>)>,
    home:         TempDir,
    host_key:     PrivateKey,
    host_seed:    u8,
    authorized:   Arc<Mutex<Vec<PublicKey>>>,
    machine:      Option<Machine>,
    connections:  Arc<AtomicUsize>,
    deleted:      bool,
    /// Billable machine-seconds, multiplier applied, as a test sets them.
    billed:       u64,
}

impl FakeSandbox {
    fn multiplier(&self) -> f64 {
        match self.machine_type.as_str() {
            "small" => 0.5,
            "large" => 2.0,
            "xlarge" => 50.0 / 9.0,
            _ => 1.0,
        }
    }

    fn running(&self) -> bool {
        matches!(self.state.as_str(), "ready" | "idle" | "running")
    }

    fn usage_json(&self) -> Value {
        json!({
            "ok": true,
            "type": "sandbox.usage",
            "sandboxId": self.id,
            "sandboxType": self.machine_type,
            "billingMultiplier": self.multiplier(),
            "seconds": self.billed,
            "dollars": dollars(self.billed),
            "secondsPerDollar": SECONDS_PER_DOLLAR,
            "running": self.running() && !self.deleted,
            "deletedAt": self.deleted.then_some("2026-12-22T00:00:00.000Z"),
            "peakMemoryBytes": 1_073_741_824_u64,
            "peakCpu": 42.5,
            "oomKills": 0,
        })
    }

    fn json(&self) -> Value {
        let (vcpu, memory) = match self.machine_type.as_str() {
            "small" => (2, 4),
            "large" => (8, 16),
            "xlarge" => (16, 32),
            _ => (4, 8),
        };
        let mut sandbox = json!({
            "id": self.id,
            "name": self.name,
            "state": self.state,
            "labels": self.labels,
            "type": self.machine_type,
            "vcpu": vcpu,
            "memoryGB": memory,
            "ttlSeconds": self.ttl_seconds,
            "ip": "127.0.0.1",
        });
        if let Some((mode, allow)) = &self.network {
            sandbox["network"] = json!({"mode": mode, "allow": allow, "status": "applied"});
        }
        sandbox
    }

    fn start_machine(&mut self) {
        if self.machine.is_none() {
            self.machine = Some(Machine::start(
                self.home.path().to_path_buf(),
                Arc::clone(&self.authorized),
                self.host_key.clone(),
                Arc::clone(&self.connections),
            ));
        }
    }

    fn stop_machine(&mut self) {
        if let Some(machine) = self.machine.take() {
            machine.stop.cancel();
        }
    }

    /// One step of a pending transition, taken when the sandbox is read.
    fn advance(&mut self) {
        match self.state.as_str() {
            "provisioning" => {
                "ready".clone_into(&mut self.state);
                self.start_machine();
            }
            "archiving" => {
                self.stop_machine();
                "archived".clone_into(&mut self.state);
            }
            _ => {}
        }
    }
}

fn host_key(seed: u8, sandbox: usize) -> PrivateKey {
    let mut bytes = [seed; 32];
    bytes[..8].copy_from_slice(&(sandbox as u64).to_le_bytes());
    PrivateKey::from(Ed25519Keypair::from_seed(&bytes))
}

fn openssh(key: &PublicKey) -> String {
    key.to_openssh().unwrap_or_default()
}

impl FakeBoat {
    pub async fn start() -> Self {
        Self::start_with(FakeOptions::default()).await
    }

    pub async fn start_with(options: FakeOptions) -> Self {
        let inner = Arc::new(Inner {
            options,
            state: Mutex::new(FakeState::default()),
        });
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("binding the fake Boat API");
        let addr = listener.local_addr().expect("fake Boat API address");
        let router = Router::new()
            .fallback(handle)
            .with_state(Arc::clone(&inner));
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self {
            inner,
            addr,
            server,
        }
    }

    /// The API base URL, like `https://boat.dev/api/v1`.
    pub fn api_url(&self) -> String {
        format!("http://{}/api/v1", self.addr)
    }

    pub fn config(&self) -> BoatConfig {
        BoatConfig::new(FAKE_API_KEY).api_url(self.api_url())
    }

    /// A client for the fake, over an HTTP client that skips proxy
    /// discovery.
    pub fn client(&self) -> BoatClient {
        client_for(self.config())
    }

    /// A client that presents a key the fake refuses.
    pub fn client_with_key(&self, key: &str) -> BoatClient {
        client_for(BoatConfig::new(key).api_url(self.api_url()))
    }

    /// A provider for the fake with short waits.
    pub fn provider(&self) -> BoatProvider {
        BoatProvider::with_client(self.client()).with_timing(Timing::fast())
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.inner.lock().requests.clone()
    }

    pub fn requests_to(&self, method: &str, path_suffix: &str) -> Vec<RecordedRequest> {
        self.requests()
            .into_iter()
            .filter(|request| request.method == method && request.path.ends_with(path_suffix))
            .collect()
    }

    pub fn inject(&self, failure: InjectedFailure) {
        self.inner.lock().failures.push(failure);
    }

    /// Sandboxes that exist and are not deleted.
    pub fn sandbox_ids(&self) -> Vec<String> {
        self.inner
            .lock()
            .sandboxes
            .values()
            .filter(|sandbox| !sandbox.deleted)
            .map(|sandbox| sandbox.id.clone())
            .collect()
    }

    pub fn state_of(&self, id: &str) -> Option<String> {
        self.inner
            .lock()
            .sandboxes
            .get(id)
            .map(|sandbox| sandbox.state.clone())
    }

    /// The machine's current host key, in OpenSSH format.
    pub fn host_key(&self, id: &str) -> Option<String> {
        self.inner
            .lock()
            .sandboxes
            .get(id)
            .map(|sandbox| openssh(sandbox.host_key.public_key()))
    }

    pub fn authorized_key_count(&self, id: &str) -> usize {
        self.inner.lock().sandboxes.get(id).map_or(0, |sandbox| {
            sandbox
                .authorized
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .len()
        })
    }

    /// SSH connections the sandbox's machines have accepted, over all
    /// starts.
    pub fn ssh_connections(&self, id: &str) -> usize {
        self.inner
            .lock()
            .sandboxes
            .get(id)
            .map_or(0, |sandbox| sandbox.connections.load(Ordering::SeqCst))
    }

    /// Saves a snapshot named `name` holding `files` (paths relative to
    /// the home): a sandbox created `from` it starts with them, as a Boat
    /// machine from a saved snapshot starts with its disk. A create from an
    /// unknown snapshot answers `404`.
    pub fn save_snapshot(&self, name: &str, files: &[(&str, &[u8])]) {
        self.inner.lock().snapshots.insert(
            name.to_owned(),
            files
                .iter()
                .map(|(path, bytes)| (PathBuf::from(path), bytes.to_vec()))
                .collect(),
        );
    }

    /// The sandbox's `$HOME` on this computer.
    pub fn home(&self, id: &str) -> Option<PathBuf> {
        self.inner
            .lock()
            .sandboxes
            .get(id)
            .map(|sandbox| sandbox.home.path().to_path_buf())
    }

    /// Stops the machine and marks the sandbox archived, as Boat's own TTL
    /// does.
    /// Set the billable machine-seconds a sandbox has used, as Boat's
    /// meter would report them.
    pub fn set_billed_seconds(&self, id: &str, seconds: u64) {
        if let Some(sandbox) = self.inner.lock().sandboxes.get_mut(id) {
            sandbox.billed = seconds;
        }
    }

    pub fn expire(&self, id: &str) {
        if let Some(sandbox) = self.inner.lock().sandboxes.get_mut(id) {
            sandbox.stop_machine();
            "archived".clone_into(&mut sandbox.state);
        }
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "test-support client for a localhost fake; it must skip proxy discovery"
)]
fn client_for(config: BoatConfig) -> BoatClient {
    let http = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("building the fake Boat HTTP client");
    BoatClient::with_http(http, config)
}

// --- HTTP ---------------------------------------------------------------

fn error(
    status: u16,
    code: &str,
    message: &str,
    retry_after: Option<u64>,
    details: Value,
) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut error = json!({"code": code, "message": message, "status": status.as_u16()});
    if !details.is_null() {
        error["details"] = details;
    }
    let body = json!({
        "ok": false,
        "type": "error",
        "status": status.as_u16(),
        "code": code,
        "message": message,
        "requestId": "req_fake",
        "error": error,
    });
    let mut response = (status, axum::Json(body)).into_response();
    if let Some(seconds) = retry_after {
        if let Ok(value) = seconds.to_string().parse() {
            response.headers_mut().insert("retry-after", value);
        }
    }
    response
}

fn ok(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn not_found() -> Response {
    error(
        404,
        "sandbox_not_found",
        "sandbox not found",
        None,
        Value::Null,
    )
}

async fn handle(
    State(inner): State<Arc<Inner>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let body: Value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    };
    let path = uri.path().to_owned();
    let query = uri.query().unwrap_or_default().to_owned();
    let recorded = RecordedRequest {
        method:          method.to_string(),
        path:            path.clone(),
        query:           query.clone(),
        idempotency_key: header("idempotency-key"),
        confirm_delete:  header("x-ascii-confirm-delete"),
        body:            body.clone(),
    };
    if header("authorization").as_deref() != Some(&format!("Bearer {FAKE_API_KEY}")) {
        inner.lock().requests.push(recorded);
        return error(401, "unauthorized", "invalid API key", None, Value::Null);
    }
    let mut state = inner.lock();
    state.requests.push(recorded.clone());
    if let Some(index) = state.failures.iter().position(|failure| {
        failure.method == recorded.method && path.ends_with(&failure.path_suffix)
    }) {
        let failure = state.failures[index].clone();
        if failure.times <= 1 {
            state.failures.remove(index);
        } else {
            state.failures[index].times -= 1;
        }
        return error(
            failure.status,
            &failure.code,
            &failure.message,
            failure.retry_after,
            failure.details,
        );
    }
    let Some(route) = path.strip_prefix("/api/v1") else {
        return error(404, "not_found", "no such route", None, Value::Null);
    };
    let segments: Vec<&str> = route.trim_matches('/').split('/').collect();
    match (method.as_str(), segments.as_slice()) {
        ("POST", ["sandboxes"]) => {
            create(&inner.options, &mut state, recorded.idempotency_key, &body)
        }
        ("GET", ["sandboxes"]) => list(&mut state, &query),
        ("GET", ["sandboxes", id]) => with_sandbox(&mut state, id, |sandbox| {
            sandbox.advance();
            ok(
                StatusCode::OK,
                json!({"ok": true, "type": "sandbox", "sandbox": sandbox.json()}),
            )
        }),
        ("PATCH", ["sandboxes", id]) => with_sandbox(&mut state, id, |sandbox| {
            if let Some(ttl) = body.get("ttlSeconds").and_then(Value::as_u64) {
                let extend_only = body.get("extendOnly").and_then(Value::as_bool) == Some(true);
                if !extend_only || ttl > sandbox.ttl_seconds {
                    sandbox.ttl_seconds = ttl;
                }
            }
            if let Some(labels) = body.get("labels") {
                sandbox.labels = serde_json::from_value(labels.clone()).unwrap_or_default();
            }
            ok(
                StatusCode::OK,
                json!({"ok": true, "type": "sandbox", "sandbox": sandbox.json()}),
            )
        }),
        ("DELETE", ["sandboxes", id]) => {
            if recorded.confirm_delete.as_deref() != Some(*id) {
                return error(
                    400,
                    "confirm_delete_required",
                    "send X-Ascii-Confirm-Delete with the sandbox id",
                    None,
                    Value::Null,
                );
            }
            let found = with_sandbox(&mut state, id, |sandbox| {
                sandbox.stop_machine();
                sandbox.deleted = true;
                ok(StatusCode::OK, Value::Null)
            });
            if found.status() != StatusCode::OK {
                return found;
            }
            let operation = format!("bdop_fake{}", state.deletions.len() + 1);
            state.deletions.insert(operation.clone(), 0);
            ok(
                StatusCode::ACCEPTED,
                json!({"ok": true, "type": "deletion", "operation": {
                    "id": operation, "status": "pending", "stage": "queued"
                }}),
            )
        }
        ("GET", ["deletion-operations", id]) => match state.deletions.get_mut(*id) {
            Some(reads) => {
                *reads += 1;
                let status = if *reads >= 2 {
                    "completed"
                } else {
                    "processing"
                };
                ok(
                    StatusCode::OK,
                    json!({"ok": true, "type": "deletion", "operation": {"id": id, "status": status}}),
                )
            }
            None => error(404, "not_found", "no such deletion", None, Value::Null),
        },
        ("POST", ["sandboxes", id, "stop"]) => with_sandbox(&mut state, id, |sandbox| {
            let status = if sandbox.state.as_str() == "archived" {
                "completed"
            } else {
                "archiving".clone_into(&mut sandbox.state);
                "pending"
            };
            ok(
                StatusCode::ACCEPTED,
                json!({"ok": true, "status": "accepted", "sandbox": sandbox.json(),
                       "operation": {"status": status}}),
            )
        }),
        ("POST", ["sandboxes", id, "resume"]) => {
            let rotate = inner.options.rotate_host_key_on_resume;
            let next = state.next_id;
            with_sandbox(&mut state, id, |sandbox| match sandbox.state.as_str() {
                "archiving" => error(
                    409,
                    "sandbox_stopping",
                    "the sandbox is stopping",
                    None,
                    Value::Null,
                ),
                "archived" => {
                    if rotate {
                        sandbox.host_seed = sandbox.host_seed.wrapping_add(1);
                        sandbox.host_key = host_key(sandbox.host_seed, next);
                    }
                    if let Some(ttl) = body.get("ttlSeconds").and_then(Value::as_u64) {
                        sandbox.ttl_seconds = ttl;
                    }
                    "provisioning".clone_into(&mut sandbox.state);
                    ok(
                        StatusCode::ACCEPTED,
                        json!({"ok": true, "status": "accepted", "sandbox": sandbox.json()}),
                    )
                }
                _ => ok(
                    StatusCode::OK,
                    json!({"ok": true, "status": "running", "sandbox": sandbox.json()}),
                ),
            })
        }
        ("POST", ["sandboxes", id, "sshkey"]) => {
            let mode = inner.options.key_mode;
            with_sandbox(&mut state, id, |sandbox| {
                if !matches!(sandbox.state.as_str(), "ready" | "idle" | "running") {
                    return error(
                        409,
                        "sandbox_not_running",
                        "the sandbox is not running",
                        None,
                        Value::Null,
                    );
                }
                let Some(key) = body
                    .get("key")
                    .and_then(Value::as_str)
                    .and_then(|key| PublicKey::from_openssh(key).ok())
                else {
                    return error(
                        400,
                        "invalid_ssh_key",
                        "not an OpenSSH public key",
                        None,
                        Value::Null,
                    );
                };
                {
                    let mut authorized = sandbox
                        .authorized
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    match mode {
                        KeyMode::Replace => *authorized = vec![key],
                        KeyMode::Append => {
                            if !authorized
                                .iter()
                                .any(|known| known.key_data() == key.key_data())
                            {
                                authorized.push(key);
                            }
                        }
                    }
                }
                let port = sandbox.machine.as_ref().map_or(0, |machine| machine.port);
                ok(
                    StatusCode::OK,
                    json!({
                        "machineIp": "127.0.0.1",
                        "sshUser": "user",
                        "sshEndpoint": format!("127.0.0.1:{port}"),
                        "hostKey": openssh(sandbox.host_key.public_key()),
                    }),
                )
            })
        }
        // Boat answers an `https://` URL carrying `_token`. The machine here
        // is this computer, so the fake answers the port itself, which the
        // conformance battery can reach; `token_in_preview_urls` makes it
        // answer Boat's shape instead.
        ("POST", ["sandboxes", id, "host"]) => {
            let token = inner.options.token_in_preview_urls;
            with_sandbox(&mut state, id, |_| {
                let port = body.get("port").and_then(Value::as_u64).unwrap_or(0);
                let url = if token {
                    format!("https://p{port}-fake.boat.invalid/?_token=fake-token")
                } else {
                    format!("http://127.0.0.1:{port}/")
                };
                ok(StatusCode::OK, json!({"url": url}))
            })
        }
        ("POST", ["sandboxes", id, "desktop"]) => {
            let calls = {
                let calls = state.desktop.entry((*id).to_owned()).or_insert(0);
                *calls += 1;
                *calls
            };
            with_sandbox(&mut state, id, |_| {
                if calls == 1 {
                    ok(StatusCode::ACCEPTED, json!({"provisioning": true}))
                } else {
                    ok(
                        StatusCode::OK,
                        json!({"desktopUrl": "https://desktop.fake.invalid/vnc?_token=fake-token"}),
                    )
                }
            })
        }
        ("PUT", ["sandboxes", id, "network"]) => {
            if !inner.options.network_controls {
                return plan_required();
            }
            with_sandbox(&mut state, id, |sandbox| {
                let mode = body
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("environment");
                let allow: Vec<String> = body
                    .get("allow")
                    .cloned()
                    .and_then(|allow| serde_json::from_value(allow).ok())
                    .unwrap_or_default();
                sandbox.network = Some((mode.to_owned(), allow));
                ok(
                    StatusCode::OK,
                    json!({"ok": true, "network": {"mode": mode}}),
                )
            })
        }
        // Boat answers for a deleted sandbox's usage and metrics too.
        ("GET", ["sandboxes", id, "usage"]) => match state.sandboxes.get(*id) {
            Some(sandbox) => ok(StatusCode::OK, sandbox.usage_json()),
            None => not_found(),
        },
        ("GET", ["sandboxes", id, "metrics"]) => match state.sandboxes.get(*id) {
            Some(sandbox) => {
                let point = |ts: i64, cpu: f64| {
                    json!({"ts": ts, "cpuPct": cpu, "memPct": 31.2, "diskPct": 18.4,
                           "memUsedMB": 2496, "memTotalMB": 7940,
                           "diskUsedGB": 9.2, "diskTotalGB": 50})
                };
                let series = if sandbox.deleted {
                    Vec::new()
                } else {
                    vec![
                        point(1_796_558_370_000, 10.0),
                        point(1_796_558_400_000, 12.5),
                    ]
                };
                ok(
                    StatusCode::OK,
                    json!({"ok": true, "type": "sandbox.metrics", "series": series,
                           "current": series.last().cloned()}),
                )
            }
            None => not_found(),
        },
        ("GET", ["usage"]) => usage_by_label(&state, &query),
        ("GET", ["limits"]) => ok(StatusCode::OK, inner.options.limits.clone()),
        ("GET", ["me"]) => ok(StatusCode::OK, inner.options.me.clone()),
        _ => error(404, "not_found", "no such route", None, Value::Null),
    }
}

const SECONDS_PER_DOLLAR: u64 = 100_000;

#[expect(
    clippy::cast_precision_loss,
    reason = "a fake's seconds are far below f64's exact range"
)]
fn dollars(seconds: u64) -> f64 {
    seconds as f64 / SECONDS_PER_DOLLAR as f64
}

/// `GET /usage?groupBy=label:<key>` over every sandbox the fake made,
/// deleted ones included, highest cost first.
fn usage_by_label(state: &FakeState, query: &str) -> Response {
    let key = query.split('&').find_map(|pair| {
        pair.strip_prefix("groupBy=label%3A")
            .or_else(|| pair.strip_prefix("groupBy=label:"))
    });
    let Some(key) = key else {
        return error(
            400,
            "invalid_group_by",
            "groupBy must be label:<key>",
            None,
            Value::Null,
        );
    };
    // Boat counts the window up to its own "now" and refuses one that is
    // longer than the limit, however little.
    let since = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("since="))
        .and_then(|since| since.parse::<u64>().ok());
    if let Some(since) = since {
        let window = SystemTime::now()
            .duration_since(UNIX_EPOCH + Duration::from_secs(since))
            .unwrap_or_default();
        if window > USAGE_WINDOW_LIMIT {
            return error(
                400,
                "invalid_window",
                "The window is 31 days at most. Send several requests for a longer time.",
                None,
                Value::Null,
            );
        }
    }
    let mut groups: BTreeMap<Option<String>, (u64, u64)> = BTreeMap::new();
    for sandbox in state.sandboxes.values() {
        let group = groups.entry(sandbox.labels.get(key).cloned()).or_default();
        group.0 += 1;
        group.1 += sandbox.billed;
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_key(|group| std::cmp::Reverse(group.1.1));
    let total = groups
        .iter()
        .fold((0, 0), |acc, (_, (n, s))| (acc.0 + n, acc.1 + s));
    let groups: Vec<Value> = groups
        .into_iter()
        .map(|(value, (sandboxes, seconds))| {
            json!({"value": value, "sandboxes": sandboxes, "seconds": seconds,
                   "dollars": dollars(seconds)})
        })
        .collect();
    ok(
        StatusCode::OK,
        json!({"ok": true, "type": "usage.by_label", "groupBy": format!("label:{key}"),
               "secondsPerDollar": SECONDS_PER_DOLLAR, "groups": groups,
               "total": {"sandboxes": total.0, "seconds": total.1, "dollars": dollars(total.1)},
               "hasMore": false}),
    )
}

fn plan_required() -> Response {
    error(
        403,
        "plan_required",
        "network controls need a higher plan",
        None,
        json!({"perk": "networkControls"}),
    )
}

fn with_sandbox(
    state: &mut FakeState,
    id: &str,
    action: impl FnOnce(&mut FakeSandbox) -> Response,
) -> Response {
    match state.sandboxes.get_mut(id) {
        Some(sandbox) if !sandbox.deleted => action(sandbox),
        _ => not_found(),
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "the fake seeds a new home from a saved snapshot synchronously, under its state lock"
)]
fn create(
    options: &FakeOptions,
    state: &mut FakeState,
    idempotency_key: Option<String>,
    body: &Value,
) -> Response {
    if let Some(existing) = idempotency_key
        .as_ref()
        .and_then(|key| state.idempotency.get(key))
        .and_then(|id| state.sandboxes.get(id))
    {
        return ok(
            StatusCode::ACCEPTED,
            json!({"ok": true, "type": "sandbox", "sandbox": existing.json()}),
        );
    }
    if body.get("network").is_some() && !options.network_controls {
        return plan_required();
    }
    let seed = match body.get("from").and_then(Value::as_str) {
        None => Vec::new(),
        Some(name) => match state.snapshots.get(name) {
            Some(files) => files.clone(),
            None => {
                return error(
                    404,
                    "snapshot_not_found",
                    "no saved snapshot with that name",
                    None,
                    Value::Null,
                );
            }
        },
    };
    let ttl = match body.get("ttlSeconds") {
        Some(Value::Number(ttl)) => ttl.as_u64().unwrap_or(0),
        Some(Value::Null) => 0,
        _ => 3600,
    };
    if !(1..=2_592_000).contains(&ttl) {
        return error(
            400,
            "invalid_ttl",
            "ttlSeconds must be 1..2592000",
            None,
            Value::Null,
        );
    }
    state.next_id += 1;
    let number = state.next_id;
    let id = format!("bx_fake{number:06}");
    let home = tempfile::Builder::new()
        .prefix("fake-boat-home-")
        .tempdir()
        .expect("making a fake Boat home");
    for (path, bytes) in seed {
        let path = home.path().join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("seeding a fake Boat home");
        }
        std::fs::write(path, bytes).expect("seeding a fake Boat home");
    }
    let network = body.get("network").map(|network| {
        (
            network
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("environment")
                .to_owned(),
            network
                .get("allow")
                .cloned()
                .and_then(|allow| serde_json::from_value(allow).ok())
                .unwrap_or_default(),
        )
    });
    let sandbox = FakeSandbox {
        id: id.clone(),
        name: body.get("name").and_then(Value::as_str).map(str::to_owned),
        state: "provisioning".to_owned(),
        labels: body
            .get("labels")
            .cloned()
            .and_then(|labels| serde_json::from_value(labels).ok())
            .unwrap_or_default(),
        machine_type: body
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_owned(),
        ttl_seconds: ttl,
        network,
        home,
        host_key: host_key(1, number),
        host_seed: 1,
        authorized: Arc::new(Mutex::new(Vec::new())),
        machine: None,
        connections: Arc::new(AtomicUsize::new(0)),
        deleted: false,
        billed: 0,
    };
    let json = sandbox.json();
    state.sandboxes.insert(id.clone(), sandbox);
    if let Some(key) = idempotency_key {
        state.idempotency.insert(key, id);
    }
    ok(
        StatusCode::ACCEPTED,
        json!({"ok": true, "type": "sandbox", "sandbox": json}),
    )
}

fn list(state: &mut FakeState, query: &str) -> Response {
    let mut filters = Vec::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key == "label" {
            let value = percent_decode(value);
            if let Some((label, wanted)) = value.split_once('=') {
                filters.push((label.to_owned(), wanted.to_owned()));
            }
        }
    }
    let sandboxes: Vec<Value> = state
        .sandboxes
        .values_mut()
        .filter(|sandbox| !sandbox.deleted)
        .filter(|sandbox| {
            filters
                .iter()
                .all(|(key, value)| sandbox.labels.get(key) == Some(value))
        })
        .map(|sandbox| sandbox.json())
        .collect();
    ok(
        StatusCode::OK,
        json!({"sandboxes": sandboxes, "pageInfo": {"nextCursor": null, "hasMore": false}}),
    )
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    index += 3;
                } else {
                    out.push(b'%');
                    index += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// --- The machine: SSH ---------------------------------------------------

struct Machine {
    port: u16,
    stop: CancellationToken,
}

impl Machine {
    #[expect(
        clippy::disallowed_types,
        reason = "the fake binds synchronously under its state lock, then hands the socket to Tokio"
    )]
    fn start(
        home: PathBuf,
        authorized: Arc<Mutex<Vec<PublicKey>>>,
        host_key: PrivateKey,
        connections: Arc<AtomicUsize>,
    ) -> Self {
        let listener =
            std::net::TcpListener::bind(("127.0.0.1", 0)).expect("binding a fake Boat machine");
        listener
            .set_nonblocking(true)
            .expect("making the fake machine's socket non-blocking");
        let port = listener.local_addr().expect("fake machine address").port();
        let listener = TcpListener::from_std(listener).expect("handing the socket to Tokio");
        let stop = CancellationToken::new();
        let config = Arc::new(server::Config {
            keys: vec![host_key],
            auth_rejection_time: Duration::from_millis(5),
            auth_rejection_time_initial: Some(Duration::ZERO),
            inactivity_timeout: None,
            ..Default::default()
        });
        let token = stop.clone();
        tokio::spawn(async move {
            loop {
                let socket = tokio::select! {
                    () = token.cancelled() => break,
                    accepted = listener.accept() => match accepted {
                        Ok((socket, _)) => socket,
                        Err(_) => continue,
                    },
                };
                connections.fetch_add(1, Ordering::SeqCst);
                let handler = MachineSession {
                    home:       home.clone(),
                    authorized: Arc::clone(&authorized),
                    channels:   HashMap::new(),
                    stop:       token.clone(),
                };
                let config = Arc::clone(&config);
                let token = token.clone();
                tokio::spawn(async move {
                    let Ok(session) = server::run_stream(config, socket, handler).await else {
                        return;
                    };
                    let handle = session.handle();
                    tokio::select! {
                        () = token.cancelled() => {
                            let _ = handle
                                .disconnect(
                                    russh::Disconnect::ByApplication,
                                    "machine stopped".to_owned(),
                                    String::new(),
                                )
                                .await;
                        }
                        _ = session => {}
                    }
                });
            }
        });
        Self { port, stop }
    }
}

struct MachineSession {
    home:       PathBuf,
    authorized: Arc<Mutex<Vec<PublicKey>>>,
    channels:   HashMap<ChannelId, Channel<Msg>>,
    stop:       CancellationToken,
}

impl MachineSession {
    fn run(
        &mut self,
        channel: ChannelId,
        command: Option<String>,
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        let Some(channel) = self.channels.remove(&channel) else {
            return session.channel_failure(channel);
        };
        session.channel_success(channel.id())?;
        tokio::spawn(run_command(
            channel,
            command,
            self.home.clone(),
            self.stop.clone(),
        ));
        Ok(())
    }
}

impl server::Handler for MachineSession {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let known = self
            .authorized
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|authorized| authorized.key_data() == key.public_key.key_data());
        Ok(if known && user == "user" {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).into_owned();
        self.run(channel, Some(command), session)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.run(channel, None, session)
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match (name, self.channels.remove(&channel)) {
            ("sftp", Some(open)) => {
                session.channel_success(channel)?;
                sftp_server::run(open.into_stream(), LocalSftp::default()).await;
                Ok(())
            }
            _ => session.channel_failure(channel),
        }
    }
}

/// Runs one command as sshd would: `bash -c` with the sandbox's `HOME`,
/// stdin from the channel, stdout and stderr (extended data 1) back, then
/// the exit status, EOF and close.
async fn run_command(
    channel: Channel<Msg>,
    command: Option<String>,
    home: PathBuf,
    stop: CancellationToken,
) {
    let mut process = Command::new("bash");
    if let Some(command) = &command {
        process.arg("-c").arg(command);
    }
    process
        .current_dir(&home)
        .env("HOME", &home)
        .env("USER", "user")
        .env("LOGNAME", "user")
        .env("SHELL", "/bin/bash")
        .env_remove("BASH_ENV")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let (mut read, write) = channel.split();
    let write = Arc::new(write);
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = write
                .extended_data_bytes(1, format!("fake machine: {error}\n").into_bytes())
                .await;
            let _ = write.exit_status(127).await;
            let _ = write.eof().await;
            let _ = write.close().await;
            return;
        }
    };
    let mut stdin = child.stdin.take();
    let input = tokio::spawn(async move {
        while let Some(message) = read.wait().await {
            match message {
                ChannelMsg::Data { data } => {
                    if let Some(pipe) = stdin.as_mut() {
                        if pipe.write_all(&data).await.is_err() {
                            stdin = None;
                        }
                    }
                }
                ChannelMsg::Eof => stdin = None,
                ChannelMsg::Close => break,
                _ => {}
            }
        }
    });
    let pump = |mut pipe: Box<dyn AsyncRead + Unpin + Send>, ext: Option<u32>| {
        let write = Arc::clone(&write);
        tokio::spawn(async move {
            let mut buffer = vec![0_u8; 32 * 1024];
            loop {
                match pipe.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        let chunk = buffer[..read].to_vec();
                        let sent = match ext {
                            Some(ext) => write.extended_data_bytes(ext, chunk).await,
                            None => write.data_bytes(chunk).await,
                        };
                        if sent.is_err() {
                            break;
                        }
                    }
                }
            }
        })
    };
    let stdout = child.stdout.take().map(|pipe| pump(Box::new(pipe), None));
    let stderr = child
        .stderr
        .take()
        .map(|pipe| pump(Box::new(pipe), Some(1)));
    let status = tokio::select! {
        status = child.wait() => status.ok(),
        () = stop.cancelled() => {
            let _ = child.kill().await;
            None
        }
    };
    for pump in [stdout, stderr].into_iter().flatten() {
        let _ = pump.await;
    }
    let code = status.map_or(255, |status| {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(9))
    });
    let _ = write.exit_status(u32::try_from(code).unwrap_or(255)).await;
    let _ = write.eof().await;
    let _ = write.close().await;
    input.abort();
}

// --- The machine: SFTP over the local filesystem ------------------------

enum OpenHandle {
    File(fs::File),
    Dir(Option<Vec<File>>),
}

#[derive(Default)]
struct LocalSftp {
    handles: HashMap<String, OpenHandle>,
    next:    usize,
}

fn status_of(error: &std::io::Error) -> SftpStatus {
    match error.kind() {
        std::io::ErrorKind::NotFound => SftpStatus::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => SftpStatus::PermissionDenied,
        _ => SftpStatus::Failure,
    }
}

fn ok_status(id: u32) -> Status {
    Status {
        id,
        status_code: SftpStatus::Ok,
        error_message: "Ok".to_owned(),
        language_tag: "en-US".to_owned(),
    }
}

fn local(path: &SftpString) -> PathBuf {
    PathBuf::from(path.clone())
}

async fn apply_attributes(path: &Path, attrs: &FileAttributes) -> Result<(), SftpStatus> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(mode) = attrs.permissions {
        fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o7777))
            .await
            .map_err(|error| status_of(&error))?;
    }
    if let Some(size) = attrs.size {
        let file = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .await
            .map_err(|error| status_of(&error))?;
        file.set_len(size)
            .await
            .map_err(|error| status_of(&error))?;
    }
    Ok(())
}

fn read_string(data: &[u8], offset: &mut usize) -> Option<String> {
    let length = u32::from_be_bytes(data.get(*offset..*offset + 4)?.try_into().ok()?) as usize;
    *offset += 4;
    let value = data.get(*offset..*offset + length)?;
    *offset += length;
    Some(String::from_utf8_lossy(value).into_owned())
}

impl LocalSftp {
    fn insert(&mut self, handle: OpenHandle) -> String {
        self.next += 1;
        let key = format!("h{}", self.next);
        self.handles.insert(key.clone(), handle);
        key
    }

    fn key(handle: &SftpHandle) -> String {
        String::from_utf8_lossy(handle.as_bytes()).into_owned()
    }
}

impl sftp_server::Handler for LocalSftp {
    type Error = SftpStatus;

    fn unimplemented(&self) -> Self::Error {
        SftpStatus::OpUnsupported
    }

    async fn init(
        &mut self,
        _version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        let mut version = Version::new();
        version
            .extensions
            .insert(POSIX_RENAME.to_owned(), "1".to_owned());
        Ok(version)
    }

    async fn open(
        &mut self,
        id: u32,
        filename: SftpString,
        pflags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = std::fs::OpenOptions::from(pflags);
        if let Some(mode) = attrs.permissions {
            options.mode(mode & 0o7777);
        }
        let path = local(&filename);
        let file = fs::OpenOptions::from(options)
            .open(&path)
            .await
            .map_err(|error| status_of(&error))?;
        let key = self.insert(OpenHandle::File(file));
        Ok(Handle {
            id,
            handle: key.into(),
        })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        self.handles.remove(&Self::key(&handle));
        Ok(ok_status(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let Some(OpenHandle::File(file)) = self.handles.get_mut(&Self::key(&handle)) else {
            return Err(SftpStatus::Failure);
        };
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|error| status_of(&error))?;
        let mut data = vec![0_u8; len as usize];
        let read = file
            .read(&mut data)
            .await
            .map_err(|error| status_of(&error))?;
        if read == 0 {
            return Err(SftpStatus::Eof);
        }
        data.truncate(read);
        Ok(Data { id, data })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let Some(OpenHandle::File(file)) = self.handles.get_mut(&Self::key(&handle)) else {
            return Err(SftpStatus::Failure);
        };
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|error| status_of(&error))?;
        file.write_all(&data)
            .await
            .map_err(|error| status_of(&error))?;
        file.flush().await.map_err(|error| status_of(&error))?;
        Ok(ok_status(id))
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let metadata = fs::symlink_metadata(local(&path))
            .await
            .map_err(|error| status_of(&error))?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&metadata),
        })
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let metadata = fs::metadata(local(&path))
            .await
            .map_err(|error| status_of(&error))?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&metadata),
        })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let Some(OpenHandle::File(file)) = self.handles.get(&Self::key(&handle)) else {
            return Err(SftpStatus::Failure);
        };
        let metadata = file.metadata().await.map_err(|error| status_of(&error))?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&metadata),
        })
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        apply_attributes(&local(&path), &attrs).await?;
        Ok(ok_status(id))
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        handle: SftpHandle,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        use std::os::unix::fs::PermissionsExt;
        let Some(OpenHandle::File(file)) = self.handles.get(&Self::key(&handle)) else {
            return Err(SftpStatus::Failure);
        };
        if let Some(mode) = attrs.permissions {
            file.set_permissions(std::fs::Permissions::from_mode(mode & 0o7777))
                .await
                .map_err(|error| status_of(&error))?;
        }
        if let Some(size) = attrs.size {
            file.set_len(size)
                .await
                .map_err(|error| status_of(&error))?;
        }
        Ok(ok_status(id))
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        let mut entries = fs::read_dir(local(&path))
            .await
            .map_err(|error| status_of(&error))?;
        let mut files = vec![
            File::new(".", FileAttributes::empty()),
            File::new("..", FileAttributes::empty()),
        ];
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|error| status_of(&error))?
        {
            let Ok(metadata) = fs::symlink_metadata(entry.path()).await else {
                continue;
            };
            files.push(File::new(
                entry.file_name().to_string_lossy().into_owned(),
                FileAttributes::from(&metadata),
            ));
        }
        let key = self.insert(OpenHandle::Dir(Some(files)));
        Ok(Handle {
            id,
            handle: key.into(),
        })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        let Some(OpenHandle::Dir(files)) = self.handles.get_mut(&Self::key(&handle)) else {
            return Err(SftpStatus::Failure);
        };
        match files.take() {
            Some(files) => Ok(Name { id, files }),
            None => Err(SftpStatus::Eof),
        }
    }

    async fn remove(&mut self, id: u32, filename: SftpString) -> Result<Status, Self::Error> {
        fs::remove_file(local(&filename))
            .await
            .map_err(|error| status_of(&error))?;
        Ok(ok_status(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let path = local(&path);
        fs::create_dir(&path)
            .await
            .map_err(|error| status_of(&error))?;
        if attrs.permissions.is_some() {
            apply_attributes(&path, &attrs).await?;
        }
        Ok(ok_status(id))
    }

    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        fs::remove_dir(local(&path))
            .await
            .map_err(|error| status_of(&error))?;
        Ok(ok_status(id))
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let path = local(&path);
        let resolved = fs::canonicalize(&path).await.unwrap_or(path);
        Ok(Name {
            id,
            files: vec![File::dummy(resolved.to_string_lossy().into_owned())],
        })
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: SftpString,
        newpath: SftpString,
    ) -> Result<Status, Self::Error> {
        let to = local(&newpath);
        // SFTP v3 rename refuses to replace; posix-rename replaces.
        if fs::symlink_metadata(&to).await.is_ok() {
            return Err(SftpStatus::Failure);
        }
        fs::rename(local(&oldpath), to)
            .await
            .map_err(|error| status_of(&error))?;
        Ok(ok_status(id))
    }

    async fn readlink(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let target = fs::read_link(local(&path))
            .await
            .map_err(|error| status_of(&error))?;
        Ok(Name {
            id,
            files: vec![File::dummy(target.to_string_lossy().into_owned())],
        })
    }

    async fn symlink(
        &mut self,
        id: u32,
        linkpath: SftpString,
        targetpath: SftpString,
    ) -> Result<Status, Self::Error> {
        fs::symlink(local(&targetpath), local(&linkpath))
            .await
            .map_err(|error| status_of(&error))?;
        Ok(ok_status(id))
    }

    async fn extended(
        &mut self,
        id: u32,
        request: String,
        data: Vec<u8>,
    ) -> Result<Packet, Self::Error> {
        if request != POSIX_RENAME {
            return Err(SftpStatus::OpUnsupported);
        }
        let mut offset = 0;
        let (Some(from), Some(to)) = (
            read_string(&data, &mut offset),
            read_string(&data, &mut offset),
        ) else {
            return Err(SftpStatus::BadMessage);
        };
        fs::rename(from, to)
            .await
            .map_err(|error| status_of(&error))?;
        Ok(Packet::Status(ok_status(id)))
    }
}
