//! The SSH transport: every command, terminal and file operation on a Boat
//! sandbox runs over SSH.
//!
//! - **The key.** Every process that reaches a sandbox (the worker running a
//!   run, the server opening its Sandbox tab) derives the *same* Ed25519 key:
//!   HKDF-SHA256 over the Boat API key, with the sandbox id as context. Boat
//!   does not document whether registering a second key replaces the first, so
//!   a key that is identical in every process works either way, and nothing is
//!   stored.
//! - **The host key** comes from Boat's API response and is pinned; it is never
//!   trusted on first use. A resume may move the sandbox to a new machine with
//!   a new host key, so after a start, a host-key mismatch or an authentication
//!   failure, the driver registers again and pins whatever comes back.
//! - **Connections.** `sshd` allows ten sessions per connection by default; the
//!   pool opens at most [`MAX_CHANNELS_PER_CONNECTION`] channels on each
//!   connection and opens another connection when every one is full.
//!   Keep-alives hold idle connections (an ACP agent waiting for a prompt)
//!   open.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hkdf::Hkdf;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{Channel, client};
use sandbox_driver::{Error, Result, TransportError};
use sha2::Sha256;
use tokio::sync::Mutex as AsyncMutex;
use tokio::time;

use crate::client::{BoatClient, SshKeyResponse};
use crate::error::boat_error;

/// Channels opened on one connection before the pool opens another.
pub(crate) const MAX_CHANNELS_PER_CONNECTION: usize = 8;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a connection is retried while a machine finishes starting
/// (Boat documents `sandbox_restoring` and `sandbox_securing` in the first
/// seconds of a start).
const CONNECT_RETRY_BUDGET: Duration = Duration::from_secs(90);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
const KEEPALIVE_MAX: usize = 4;
const HKDF_SALT: &[u8] = b"sandbox-driver-boat ssh key v1";
const DEFAULT_SSH_USER: &str = "user";

/// Derives the sandbox's SSH key from the Boat API key. Deterministic: the
/// same API key and sandbox id always give the same key.
pub(crate) fn derive_key(api_key: &str, sandbox_id: &str) -> PrivateKey {
    let hkdf = Hkdf::<Sha256>::new(Some(HKDF_SALT), api_key.as_bytes());
    let mut seed = [0u8; 32];
    hkdf.expand(sandbox_id.as_bytes(), &mut seed)
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    let keypair = Ed25519Keypair::from_seed(&seed);
    seed.fill(0);
    PrivateKey::from(keypair)
}

/// Where to reach a sandbox's SSH server, and the host key to expect there.
#[derive(Clone)]
pub(crate) struct Endpoint {
    pub(crate) host:     String,
    pub(crate) port:     u16,
    pub(crate) user:     String,
    pub(crate) host_key: PublicKey,
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Endpoint")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

impl Endpoint {
    /// Reads the `sshkey` answer: connect to `sshEndpoint` when it is set,
    /// else to `machineIp` on port 22.
    pub(crate) fn from_response(response: &SshKeyResponse) -> Result<Self> {
        let host_key = response
            .host_key
            .as_deref()
            .ok_or_else(|| transport("Boat's SSH key answer carried no host key"))?;
        let host_key = PublicKey::from_openssh(host_key.trim()).map_err(|error| {
            transport(format!("Boat's SSH host key could not be read: {error}"))
        })?;
        let (host, port) =
            if let Some(endpoint) = response.ssh_endpoint.as_deref().filter(|e| !e.is_empty()) {
                parse_host_port(endpoint)?
            } else {
                let ip = response
                    .machine_ip
                    .as_deref()
                    .filter(|ip| !ip.is_empty())
                    .ok_or_else(|| {
                        transport("Boat's SSH key answer named neither sshEndpoint nor machineIp")
                    })?;
                (ip.trim_matches(['[', ']']).to_owned(), 22)
            };
        Ok(Self {
            host,
            port,
            user: response
                .ssh_user
                .clone()
                .filter(|user| !user.is_empty())
                .unwrap_or_else(|| DEFAULT_SSH_USER.to_owned()),
            host_key,
        })
    }
}

fn parse_host_port(endpoint: &str) -> Result<(String, u16)> {
    let (host, port) = endpoint
        .rsplit_once(':')
        .ok_or_else(|| transport(format!("sshEndpoint {endpoint:?} is not host:port")))?;
    let port = port
        .parse()
        .map_err(|_| transport(format!("sshEndpoint {endpoint:?} has no valid port")))?;
    Ok((host.trim_matches(['[', ']']).to_owned(), port))
}

pub(crate) fn transport(context: impl Into<String>) -> Error {
    Error::Transport(TransportError::new(context))
}

pub(crate) fn ssh_error(context: impl Into<String>, error: russh::Error) -> Error {
    Error::Transport(TransportError::with_source(context, error))
}

/// The client handler: accepts only the host key Boat's API returned.
struct PinnedHost {
    expected: PublicKey,
    mismatch: Arc<AtomicBool>,
}

impl client::Handler for PinnedHost {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        let matches = match server_public_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                key.key_data() == self.expected.key_data()
            }
            PublicKeyOrCertificate::Certificate(_) => false,
        };
        if !matches {
            self.mismatch.store(true, Ordering::SeqCst);
        }
        Ok(matches)
    }
}

struct Connection {
    handle:  client::Handle<PinnedHost>,
    in_use:  AtomicUsize,
    retired: AtomicBool,
}

impl Connection {
    fn usable(&self) -> bool {
        !self.retired.load(Ordering::SeqCst) && !self.handle.is_closed()
    }
}

/// Keeps a connection's channel count until the channel is done.
pub(crate) struct ChannelLease {
    connection: Arc<Connection>,
}

impl Drop for ChannelLease {
    fn drop(&mut self) {
        self.connection.in_use.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A session channel with the lease that counts it against its connection.
pub(crate) struct LeasedChannel {
    pub(crate) channel: Channel<client::Msg>,
    pub(crate) lease:   ChannelLease,
}

/// One sandbox's SSH connections.
pub(crate) struct SshPool {
    client:      BoatClient,
    sandbox_id:  String,
    key:         Arc<PrivateKey>,
    endpoint:    AsyncMutex<Option<Endpoint>>,
    connections: Mutex<Vec<Arc<Connection>>>,
    connecting:  AsyncMutex<()>,
}

impl fmt::Debug for SshPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshPool")
            .field("sandbox_id", &self.sandbox_id)
            .finish_non_exhaustive()
    }
}

impl SshPool {
    pub(crate) fn new(client: BoatClient, sandbox_id: &str) -> Self {
        let key = derive_key(client.config().api_key(), sandbox_id);
        Self {
            client,
            sandbox_id: sandbox_id.to_owned(),
            key: Arc::new(key),
            endpoint: AsyncMutex::new(None),
            connections: Mutex::new(Vec::new()),
            connecting: AsyncMutex::new(()),
        }
    }

    /// The public half of the derived key, in OpenSSH format.
    pub(crate) fn public_key_openssh(&self) -> Result<String> {
        self.key
            .public_key()
            .to_openssh()
            .map_err(|error| transport(format!("encoding the SSH public key: {error}")))
    }

    /// Forgets the endpoint and every connection: the next channel registers
    /// the key again and pins the host key Boat returns then. Called after a
    /// start or a stop, when the machine may have changed.
    pub(crate) async fn reset(&self) {
        *self.endpoint.lock().await = None;
        let connections = std::mem::take(
            &mut *self
                .connections
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for connection in connections {
            connection.retired.store(true, Ordering::SeqCst);
        }
    }

    /// Registers the derived key and pins the host key from the answer.
    pub(crate) async fn register(&self) -> Result<Endpoint> {
        let public_key = self.public_key_openssh()?;
        let response = self
            .client
            .ssh_key(&self.sandbox_id, &public_key)
            .await
            .map_err(|error| boat_error(&error))?;
        let endpoint = Endpoint::from_response(&response)?;
        tracing::debug!(
            provider_kind = "boat",
            sandbox_id = %self.sandbox_id,
            host = %endpoint.host,
            port = endpoint.port,
            "registered the SSH key with the Boat sandbox"
        );
        *self.endpoint.lock().await = Some(endpoint.clone());
        Ok(endpoint)
    }

    async fn endpoint(&self) -> Result<Endpoint> {
        if let Some(endpoint) = self.endpoint.lock().await.clone() {
            return Ok(endpoint);
        }
        self.register().await
    }

    /// Opens a session channel, on a pooled connection with room or on a new
    /// one.
    pub(crate) async fn channel(&self) -> Result<LeasedChannel> {
        let mut last_error = None;
        for _ in 0..3 {
            let connection = self.connection().await?;
            connection.in_use.fetch_add(1, Ordering::SeqCst);
            let lease = ChannelLease {
                connection: Arc::clone(&connection),
            };
            let opened = time::timeout(CONNECT_TIMEOUT, connection.handle.channel_open_session())
                .await
                .unwrap_or(Err(russh::Error::ConnectionTimeout));
            match opened {
                Ok(channel) => return Ok(LeasedChannel { channel, lease }),
                Err(error) => {
                    tracing::debug!(
                        provider_kind = "boat",
                        sandbox_id = %self.sandbox_id,
                        error = %error,
                        "opening an SSH channel failed; retiring the connection"
                    );
                    connection.retired.store(true, Ordering::SeqCst);
                    last_error = Some(ssh_error("opening an SSH channel", error));
                }
            }
        }
        Err(last_error.unwrap_or_else(|| transport("opening an SSH channel failed")))
    }

    fn pooled(&self) -> Option<Arc<Connection>> {
        let mut connections = self
            .connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        connections.retain(|connection| connection.usable());
        connections
            .iter()
            .filter(|connection| {
                connection.in_use.load(Ordering::SeqCst) < MAX_CHANNELS_PER_CONNECTION
            })
            .min_by_key(|connection| connection.in_use.load(Ordering::SeqCst))
            .cloned()
    }

    async fn connection(&self) -> Result<Arc<Connection>> {
        if let Some(connection) = self.pooled() {
            return Ok(connection);
        }
        let _connecting = self.connecting.lock().await;
        if let Some(connection) = self.pooled() {
            return Ok(connection);
        }
        let connection = Arc::new(self.connect().await?);
        self.connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::clone(&connection));
        Ok(connection)
    }

    /// Connects and authenticates, registering again once when the host key
    /// or the key's authorization no longer matches, and retrying while the
    /// machine is still coming up.
    async fn connect(&self) -> Result<Connection> {
        let started = time::Instant::now();
        let mut registered_again = false;
        let mut delay = Duration::from_millis(500);
        loop {
            let endpoint = self.endpoint().await?;
            match self.connect_once(&endpoint).await {
                Ok(connection) => return Ok(connection),
                Err(ConnectFailure::Stale(reason)) if !registered_again => {
                    tracing::info!(
                        provider_kind = "boat",
                        sandbox_id = %self.sandbox_id,
                        reason,
                        "registering the SSH key with the Boat sandbox again"
                    );
                    registered_again = true;
                    self.register().await?;
                }
                Err(ConnectFailure::Stale(reason)) => {
                    return Err(transport(format!(
                        "SSH to Boat sandbox {} failed after registering its key again: {reason}",
                        self.sandbox_id
                    )));
                }
                Err(ConnectFailure::Unreachable(error)) => {
                    if started.elapsed() + delay > CONNECT_RETRY_BUDGET {
                        return Err(Error::Transport(TransportError::with_source(
                            format!(
                                "could not reach Boat sandbox {} over SSH at {}:{}; Fabro needs \
                                 outbound SSH to Boat's machines on that port",
                                self.sandbox_id, endpoint.host, endpoint.port
                            ),
                            error,
                        )));
                    }
                    time::sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_secs(5));
                    // A resumed sandbox runs on a new machine: ask Boat where
                    // it is now. A sandbox still starting refuses; the next
                    // round tries again.
                    if let Err(error) = self.register().await {
                        tracing::debug!(
                            provider_kind = "boat",
                            sandbox_id = %self.sandbox_id,
                            error = %error,
                            "the Boat sandbox did not take the SSH key yet"
                        );
                    }
                }
            }
        }
    }

    async fn connect_once(
        &self,
        endpoint: &Endpoint,
    ) -> std::result::Result<Connection, ConnectFailure> {
        let config = Arc::new(client::Config {
            keepalive_interval: Some(KEEPALIVE_INTERVAL),
            keepalive_max: KEEPALIVE_MAX,
            inactivity_timeout: None,
            nodelay: true,
            ..client::Config::default()
        });
        let mismatch = Arc::new(AtomicBool::new(false));
        let handler = PinnedHost {
            expected: endpoint.host_key.clone(),
            mismatch: Arc::clone(&mismatch),
        };
        let connect = client::connect(config, (endpoint.host.as_str(), endpoint.port), handler);
        let mut handle = match time::timeout(CONNECT_TIMEOUT, connect).await {
            Err(_) => {
                return Err(ConnectFailure::Unreachable(russh::Error::ConnectionTimeout));
            }
            Ok(Err(error)) => {
                if mismatch.load(Ordering::SeqCst) {
                    return Err(ConnectFailure::Stale("the host key changed".to_owned()));
                }
                return Err(ConnectFailure::Unreachable(error));
            }
            Ok(Ok(handle)) => handle,
        };
        let key = PrivateKeyWithHashAlg::new(Arc::clone(&self.key), None);
        match handle
            .authenticate_publickey(endpoint.user.clone(), key)
            .await
        {
            Ok(result) if result.success() => Ok(Connection {
                handle,
                in_use: AtomicUsize::new(0),
                retired: AtomicBool::new(false),
            }),
            Ok(_) => Err(ConnectFailure::Stale(
                "the sandbox did not accept the registered key".to_owned(),
            )),
            Err(error) => Err(ConnectFailure::Unreachable(error)),
        }
    }
}

enum ConnectFailure {
    /// The machine answered but no longer matches what was registered: a new
    /// host key, or the key is not authorized there.
    Stale(String),
    /// No SSH session could be established (yet).
    Unreachable(russh::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_keys_are_stable_per_api_key_and_sandbox() {
        let first = derive_key("boat_fake_key_for_tests", "bx_23456789");
        let again = derive_key("boat_fake_key_for_tests", "bx_23456789");
        let other_sandbox = derive_key("boat_fake_key_for_tests", "bx_3456789a");
        let other_key = derive_key("boat_another_fake_key", "bx_23456789");
        assert_eq!(first.public_key(), again.public_key());
        assert_ne!(first.public_key(), other_sandbox.public_key());
        assert_ne!(first.public_key(), other_key.public_key());
    }

    #[test]
    fn endpoints_prefer_ssh_endpoint_then_machine_ip() {
        let host_key = derive_key("boat_fake", "bx_host")
            .public_key()
            .to_openssh()
            .expect("openssh");
        let mut response = SshKeyResponse {
            machine_ip:   Some("203.0.113.10".to_owned()),
            ssh_user:     Some("user".to_owned()),
            ssh_endpoint: Some("198.51.100.7:22001".to_owned()),
            host_key:     Some(host_key),
        };
        let endpoint = Endpoint::from_response(&response).expect("endpoint");
        assert_eq!(
            (endpoint.host.as_str(), endpoint.port),
            ("198.51.100.7", 22001)
        );
        response.ssh_endpoint = None;
        let endpoint = Endpoint::from_response(&response).expect("endpoint");
        assert_eq!(
            (endpoint.host.as_str(), endpoint.port),
            ("203.0.113.10", 22)
        );
        response.machine_ip = Some("2001:db8::1".to_owned());
        let endpoint = Endpoint::from_response(&response).expect("endpoint");
        assert_eq!(endpoint.host, "2001:db8::1");
        response.host_key = None;
        assert!(Endpoint::from_response(&response).is_err());
    }
}
