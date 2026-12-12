//! The Space's SSH connections, one per Computer.
//!
//! A connection is dialed on demand, authenticated once, and reused for the
//! channels actions open. Two actions of one Computer connect at most once
//! concurrently: the first dial holds a per-Computer gate and the others find
//! the finished connection behind it. An idle connection is closed after five
//! minutes, and the sweeper holds only a [`Weak`] pool so it stops once the
//! Space drops the pool.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use base64::Engine as _;
use neha::id::Id;
use neha_space_api::responses::SshProbeResult;
use russh::Disconnect;
use russh::client::AuthResult;
use russh::client::{Handle, Msg};
use russh_sftp::client::SftpSession;
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::secrets::{Secrets, SshSecret};

use super::handler::{ConnectError, PinnedHostKeyHandler, ServerKey};
use super::{SshError, SshProbeInput, SshStatus, SshTarget, validate_probe_settings};

/// How long one address may take to accept a connection and finish its handshake.
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
/// How often the sweeper looks for an idle connection.
const SWEEP_INTERVAL: Duration = Duration::from_secs(30);
/// How long a connection may be unused before it is closed.
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// How many channels one Computer runs at once.
const MAX_CHANNELS: usize = 4;

/// The Space's SSH connections.
pub(crate) struct SshPool {
    secrets: Arc<Secrets>,
    allow_private: bool,
    config: Arc<russh::client::Config>,
    connections: Mutex<HashMap<Id, Arc<Connection>>>,
    /// One gate per Computer, so concurrent first uses dial once.
    gates: Mutex<HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
    statuses: Mutex<HashMap<Id, SshStatus>>,
}

/// One authenticated connection and what limits its use.
pub(super) struct Connection {
    handle: tokio::sync::Mutex<Handle<PinnedHostKeyHandler>>,
    /// The connection settings this connection was made with.
    digest: String,
    last_used: Mutex<Instant>,
    /// How many actions hold this connection right now.
    in_use: AtomicUsize,
    slots: Arc<Semaphore>,
}

/// One action's hold on a connection.
pub(super) struct SshLease {
    connection: Arc<Connection>,
    _permit: OwnedSemaphorePermit,
}

impl SshLease {
    /// The connection the action runs on.
    pub(super) fn connection(&self) -> &Connection {
        &self.connection
    }
}

impl Drop for SshLease {
    fn drop(&mut self) {
        self.connection.in_use.fetch_sub(1, Ordering::SeqCst);
        self.connection.touch();
    }
}

impl Connection {
    /// Opens one session channel on this connection.
    pub(super) async fn open_session(&self) -> Result<russh::Channel<Msg>, SshError> {
        self.handle
            .lock()
            .await
            .channel_open_session()
            .await
            .map_err(|error| SshError::Lost(format!("cannot open an SSH session: {error}")))
    }

    /// Closes the connection without waiting for the server to answer.
    async fn disconnect(&self) {
        let handle = self.handle.lock().await;
        let _ = handle.disconnect(Disconnect::ByApplication, "", "").await;
    }

    fn touch(&self) {
        if let Ok(mut last_used) = self.last_used.lock() {
            *last_used = Instant::now();
        }
    }

    fn last_used(&self) -> Instant {
        self.last_used
            .lock()
            .map(|last_used| *last_used)
            .unwrap_or_else(|error| *error.into_inner())
    }
}

impl SshPool {
    /// Builds an empty pool and starts its idle sweeper.
    pub(crate) fn new(secrets: Arc<Secrets>, allow_private: bool) -> Arc<Self> {
        let config = Arc::new(russh::client::Config {
            keepalive_interval: Some(Duration::from_secs(30)),
            keepalive_max: 3,
            ..russh::client::Config::default()
        });
        let pool = Arc::new(Self {
            secrets,
            allow_private,
            config,
            connections: Mutex::new(HashMap::new()),
            gates: Mutex::new(HashMap::new()),
            statuses: Mutex::new(HashMap::new()),
        });
        Self::spawn_sweeper(&pool);

        pool
    }

    /// Forgets one Computer's connection and returns its status to Ready.
    pub(crate) fn evict(&self, computer: Id) {
        let connection = self
            .connections
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&computer);
        self.statuses
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&computer);
        if let Some(connection) = connection {
            spawn_disconnect(connection);
        }
    }

    /// Returns the Computer's last connection state in this process.
    pub(crate) fn status(&self, computer: Id) -> SshStatus {
        self.statuses
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&computer)
            .cloned()
            .unwrap_or(SshStatus::Ready)
    }

    /// Dials a host once, without keeping the connection.
    ///
    /// A refusal before any result (bad input, the address policy, a host key
    /// that does not match its pin, or a credential that cannot be read) is an
    /// error; an unreachable host or a refused sign-in is the result to show.
    ///
    /// # Errors
    ///
    /// Returns the sentence a command answers as invalid input.
    pub(crate) async fn probe(
        &self,
        computer: Option<Id>,
        input: SshProbeInput<'_>,
    ) -> Result<SshProbeResult, String> {
        validate_probe_settings(input.host, input.port, input.username)?;
        if let Some(fingerprint) = input.host_key_fingerprint {
            super::validate_fingerprint(fingerprint)?;
        }
        // Credentials are only offered to a host whose key the caller has
        // already confirmed, so this check runs before any lookup.
        let pin = match (input.auth, input.host_key_fingerprint) {
            (Some(_), None) => {
                return Err(
                    "confirm the host key fingerprint before testing credentials".to_owned(),
                );
            }
            (_, pin) => pin,
        };
        let addresses = match crate::net::resolve_outbound_tcp(
            input.host,
            input.port,
            self.allow_private,
        )
        .await
        {
            Ok(addresses) => addresses,
            Err(error) if error.is_refusal() => return Err(error.to_string()),
            Err(error) => {
                let result = unreachable(error.to_string());
                self.record_probe_status(computer, false, &result);
                return Ok(result);
            }
        };
        let observed = Arc::new(Mutex::new(None));
        let mut handle = match dial(
            Arc::clone(&self.config),
            addresses,
            input.host,
            || match pin {
                Some(pin) => PinnedHostKeyHandler::pinned(pin).sharing(Arc::clone(&observed)),
                None => PinnedHostKeyHandler::observe_only().sharing(Arc::clone(&observed)),
            },
        )
        .await
        {
            Ok(handle) => handle,
            Err(DialError::HostKey(message)) => {
                let key = observed_key(&observed);
                let result = SshProbeResult {
                    reachable: true,
                    host_key_fingerprint: key.as_ref().map(|key| key.fingerprint.clone()),
                    key_type: key.map(|key| key.key_type),
                    methods: Vec::new(),
                    auth_ok: false,
                    sftp_ok: false,
                    default_cwd: None,
                    error: Some(message),
                };
                self.record_probe_status(computer, input.auth.is_some(), &result);
                return Ok(result);
            }
            Err(DialError::Transport(message)) => {
                let result = unreachable(message);
                self.record_probe_status(computer, input.auth.is_some(), &result);
                return Ok(result);
            }
        };
        let key = observed_key(&observed);
        let fingerprint = key.as_ref().map(|key| key.fingerprint.clone());
        let key_type = key.map(|key| key.key_type);
        let Some(auth) = input.auth else {
            let methods = match handle.authenticate_none(input.username).await {
                Ok(AuthResult::Failure {
                    remaining_methods, ..
                }) => method_names(&remaining_methods),
                Ok(AuthResult::Success) => Vec::new(),
                Err(error) => {
                    disconnect(handle);
                    let result = unreachable(format!("cannot test SSH authentication: {error}"));
                    self.record_probe_status(computer, false, &result);
                    return Ok(result);
                }
            };
            disconnect(handle);
            let result = SshProbeResult {
                reachable: true,
                host_key_fingerprint: fingerprint,
                key_type,
                methods,
                auth_ok: false,
                sftp_ok: false,
                default_cwd: None,
                error: None,
            };
            self.record_probe_status(computer, false, &result);
            return Ok(result);
        };
        if let Err(failure) = authenticate(&mut handle, input.username, auth).await {
            disconnect(handle);
            let result = SshProbeResult {
                reachable: true,
                host_key_fingerprint: fingerprint,
                key_type,
                methods: failure.remaining,
                auth_ok: false,
                sftp_ok: false,
                default_cwd: None,
                error: Some(failure.message),
            };
            self.record_probe_status(computer, true, &result);
            return Ok(result);
        }
        let sftp = sftp_default_directory(&handle).await;
        disconnect(handle);
        let result = match sftp {
            Ok(default_cwd) => SshProbeResult {
                reachable: true,
                host_key_fingerprint: fingerprint,
                key_type,
                methods: Vec::new(),
                auth_ok: true,
                sftp_ok: true,
                default_cwd,
                error: None,
            },
            Err(error) => SshProbeResult {
                reachable: true,
                host_key_fingerprint: fingerprint,
                key_type,
                methods: Vec::new(),
                auth_ok: true,
                sftp_ok: false,
                default_cwd: None,
                error: Some(error),
            },
        };
        self.record_probe_status(computer, true, &result);

        Ok(result)
    }

    /// Takes one action's hold on a connected Computer.
    ///
    /// # Errors
    ///
    /// Returns why the connection could not be made.
    pub(super) async fn acquire(&self, target: &SshTarget) -> Result<SshLease, SshError> {
        let connection = self.connection(target).await?;
        connection.in_use.fetch_add(1, Ordering::SeqCst);
        let permit = match Arc::clone(&connection.slots).acquire_owned().await {
            Ok(permit) => permit,
            Err(_) => {
                connection.in_use.fetch_sub(1, Ordering::SeqCst);
                return Err(SshError::Lost("the SSH connection was closed".to_owned()));
            }
        };
        connection.touch();

        Ok(SshLease {
            connection,
            _permit: permit,
        })
    }

    /// Returns the cached connection, or dials, authenticates, and caches one.
    async fn connection(&self, target: &SshTarget) -> Result<Arc<Connection>, SshError> {
        let gate = self.gate(target.computer);
        let _held = gate.lock().await;
        let digest = config_digest(&target.config);
        if let Some(connection) = self.cached(target.computer, &digest) {
            return Ok(connection);
        }
        let handle = match self.dial(target).await {
            Ok(handle) => handle,
            Err(error) => {
                self.set_status(
                    target.computer,
                    SshStatus::Unreachable(error.message().to_owned()),
                );
                return Err(error);
            }
        };
        let connection = Arc::new(Connection {
            handle: tokio::sync::Mutex::new(handle),
            digest,
            last_used: Mutex::new(Instant::now()),
            in_use: AtomicUsize::new(0),
            slots: Arc::new(Semaphore::new(MAX_CHANNELS)),
        });
        let replaced = self
            .connections
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(target.computer, Arc::clone(&connection));
        if let Some(replaced) = replaced {
            spawn_disconnect(replaced);
        }
        self.set_status(target.computer, SshStatus::Connected);
        tracing::debug!(
            target: "neha::ssh",
            computer = %target.computer,
            "connected to an SSH Computer"
        );

        Ok(connection)
    }

    /// Returns this Computer's gate, creating it once.
    fn gate(&self, computer: Id) -> Arc<tokio::sync::Mutex<()>> {
        let mut gates = self.gates.lock().unwrap_or_else(|error| error.into_inner());
        Arc::clone(
            gates
                .entry(computer)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// Returns the cached connection when its settings still match.
    fn cached(&self, computer: Id, digest: &str) -> Option<Arc<Connection>> {
        let stale = {
            let mut connections = self
                .connections
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            match connections.get(&computer) {
                Some(connection) if connection.digest == digest => {
                    connection.touch();
                    return Some(Arc::clone(connection));
                }
                Some(_) => connections.remove(&computer),
                None => None,
            }
        };
        if let Some(stale) = stale {
            spawn_disconnect(stale);
        }

        None
    }

    /// Dials, authenticates, and never caches: the caller decides what to keep.
    async fn dial(&self, target: &SshTarget) -> Result<Handle<PinnedHostKeyHandler>, SshError> {
        let addresses = crate::net::resolve_outbound_tcp(
            &target.config.host,
            target.config.port,
            self.allow_private,
        )
        .await
        .map_err(|error| SshError::Refused(error.to_string()))?;
        let secret = self
            .secrets
            .ssh_credential(target.computer)
            .await
            .map_err(|error| SshError::Refused(format!("cannot read the SSH credential: {error}")))?
            .ok_or_else(|| {
                SshError::Refused("this SSH Computer has no stored credential".to_owned())
            })?;
        let observed = Arc::new(Mutex::new(None));
        let fingerprint = target.config.host_key_fingerprint.clone();
        let mut handle = dial(
            Arc::clone(&self.config),
            addresses,
            &target.config.host,
            || PinnedHostKeyHandler::pinned(fingerprint.clone()).sharing(Arc::clone(&observed)),
        )
        .await
        .map_err(|error| SshError::Refused(error.message()))?;
        authenticate(&mut handle, &target.config.username, &secret)
            .await
            .map_err(|failure| SshError::Refused(failure.message))?;

        Ok(handle)
    }

    /// Records the result of a probe of an existing Computer.
    fn record_probe_status(
        &self,
        computer: Option<Id>,
        auth_attempted: bool,
        result: &SshProbeResult,
    ) {
        let Some(computer) = computer else {
            return;
        };
        let usable =
            result.reachable && (!auth_attempted || result.auth_ok) && result.error.is_none();
        let status = if usable {
            // A probe never keeps its connection, but the pool may already
            // hold one for this Computer from an earlier action.
            let connected = self
                .connections
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .contains_key(&computer);
            if connected {
                SshStatus::Connected
            } else {
                SshStatus::Ready
            }
        } else {
            SshStatus::Unreachable(
                result
                    .error
                    .clone()
                    .unwrap_or_else(|| "the SSH Computer could not be reached".to_owned()),
            )
        };
        self.set_status(computer, status);
    }

    fn set_status(&self, computer: Id, status: SshStatus) {
        if let Ok(mut statuses) = self.statuses.lock() {
            statuses.insert(computer, status);
        }
    }

    /// Closes every connection that has been unused past the idle limit.
    pub(super) fn reap_idle(&self, now: Instant) {
        let expired: Vec<(Id, Arc<Connection>)> = {
            let mut connections = self
                .connections
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let computers: Vec<Id> = connections
                .iter()
                .filter(|(_, connection)| {
                    connection.in_use.load(Ordering::SeqCst) == 0
                        && now.duration_since(connection.last_used()) >= IDLE_TIMEOUT
                })
                .map(|(computer, _)| *computer)
                .collect();
            computers
                .into_iter()
                .filter_map(|computer| {
                    connections
                        .remove(&computer)
                        .map(|connection| (computer, connection))
                })
                .collect()
        };
        for (computer, connection) in expired {
            spawn_disconnect(connection);
            let replaced = self
                .connections
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .contains_key(&computer);
            if !replaced {
                self.statuses
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&computer);
            }
            tracing::debug!(
                target: "neha::ssh",
                computer = %computer,
                "closed an idle SSH connection"
            );
        }
    }

    /// Starts the sweeper; it stops when the pool is dropped.
    fn spawn_sweeper(pool: &Arc<Self>) {
        // A caller outside a runtime (a hand-built fixture) still gets a pool;
        // it simply keeps its connections until the pool itself is dropped.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let weak: Weak<Self> = Arc::downgrade(pool);
        runtime.spawn(async move {
            let mut ticker = tokio::time::interval(SWEEP_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let Some(pool) = weak.upgrade() else {
                    return;
                };
                pool.reap_idle(Instant::now());
            }
        });
    }
}

/// Why a dial produced no handle.
#[derive(Debug)]
enum DialError {
    /// The server key was not the pinned one.
    HostKey(String),
    /// No address answered with a usable SSH session.
    Transport(String),
}

impl DialError {
    fn message(&self) -> String {
        match self {
            Self::HostKey(message) | Self::Transport(message) => message.clone(),
        }
    }
}

/// Connects to the first address that yields an SSH handle.
async fn dial(
    config: Arc<russh::client::Config>,
    addresses: Vec<SocketAddr>,
    host: &str,
    handler: impl Fn() -> PinnedHostKeyHandler,
) -> Result<Handle<PinnedHostKeyHandler>, DialError> {
    let mut last_error = None;
    for address in addresses {
        let stream = match tokio::time::timeout(DIAL_TIMEOUT, TcpStream::connect(address)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => {
                last_error = Some(format!("cannot reach {host}: {error}"));
                continue;
            }
            Err(_) => {
                last_error = Some(format!(
                    "{host} did not answer within {}s",
                    DIAL_TIMEOUT.as_secs()
                ));
                continue;
            }
        };
        let connected = tokio::time::timeout(
            DIAL_TIMEOUT,
            russh::client::connect_stream(Arc::clone(&config), stream, handler()),
        )
        .await;
        match connected {
            Ok(Ok(handle)) => return Ok(handle),
            Ok(Err(ConnectError::HostKeyMismatch { expected, actual })) => {
                return Err(DialError::HostKey(format!(
                    "the host key does not match the pinned fingerprint: expected {expected}, got {actual}"
                )));
            }
            Ok(Err(ConnectError::Transport(error))) => {
                last_error = Some(format!("cannot reach {host}: {error}"));
            }
            Err(_) => {
                last_error = Some(format!(
                    "{host} did not finish the SSH handshake within {}s",
                    DIAL_TIMEOUT.as_secs()
                ));
            }
        }
    }

    Err(DialError::Transport(
        last_error.unwrap_or_else(|| format!("cannot reach {host}")),
    ))
}

/// Signs one connected handle in.
async fn authenticate(
    handle: &mut Handle<PinnedHostKeyHandler>,
    username: &str,
    secret: &SshSecret,
) -> Result<(), AuthFailure> {
    let result = match secret {
        SshSecret::PrivateKey {
            private_key,
            passphrase,
        } => {
            let Ok(key) = russh::keys::decode_secret_key(private_key, passphrase.as_deref()) else {
                return Err(AuthFailure {
                    message: "the stored private key cannot be read".to_owned(),
                    remaining: Vec::new(),
                });
            };
            let key = Arc::new(key);
            let hash = if key.algorithm().is_rsa() {
                match handle.best_supported_rsa_hash().await {
                    Ok(hash) => hash.flatten(),
                    Err(error) => {
                        return Err(AuthFailure {
                            message: format!("cannot negotiate SSH authentication: {error}"),
                            remaining: Vec::new(),
                        });
                    }
                }
            } else {
                None
            };
            handle
                .authenticate_publickey(
                    username,
                    russh::keys::PrivateKeyWithHashAlg::new(key, hash),
                )
                .await
        }
        SshSecret::Password { password } => handle.authenticate_password(username, password).await,
    };
    match result {
        Ok(AuthResult::Success) => Ok(()),
        Ok(AuthResult::Failure {
            remaining_methods, ..
        }) => Err(AuthFailure {
            message: format!("authentication failed for user {username}"),
            remaining: method_names(&remaining_methods),
        }),
        Err(error) => Err(AuthFailure {
            message: format!("authentication failed for user {username}: {error}"),
            remaining: Vec::new(),
        }),
    }
}

/// Why a credential did not sign in.
struct AuthFailure {
    message: String,
    /// The methods the server still offers.
    remaining: Vec<String>,
}

/// Opens the SFTP subsystem and asks for its default directory.
async fn sftp_default_directory(
    handle: &Handle<PinnedHostKeyHandler>,
) -> Result<Option<String>, String> {
    let channel = handle
        .channel_open_session()
        .await
        .map_err(|error| format!("cannot open an SFTP session: {error}"))?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|error| format!("cannot request the SFTP subsystem: {error}"))?;
    let sftp = SftpSession::new(channel.into_stream())
        .await
        .map_err(|error| format!("the SFTP subsystem is not available: {error}"))?;
    let directory = sftp
        .canonicalize(".")
        .await
        .map_err(|error| format!("the SFTP session cannot name its directory: {error}"))?;
    sftp.close().await.ok();

    Ok(Some(directory))
}

/// Sends a disconnect without waiting for the server.
fn disconnect(handle: Handle<PinnedHostKeyHandler>) {
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(async move {
            let _ = handle.disconnect(Disconnect::ByApplication, "", "").await;
        });
    }
}

/// Closes a cache entry in the background.
fn spawn_disconnect(connection: Arc<Connection>) {
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(async move {
            connection.disconnect().await;
        });
    }
}

/// Reads the server key one handler recorded.
fn observed_key(slot: &Arc<Mutex<Option<ServerKey>>>) -> Option<ServerKey> {
    slot.lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
}

/// Names the authentication methods a server offers.
fn method_names(methods: &russh::MethodSet) -> Vec<String> {
    methods
        .iter()
        .map(|method| <&str>::from(method).to_owned())
        .collect()
}

/// Builds the result of a host that never answered.
fn unreachable(error: String) -> SshProbeResult {
    SshProbeResult {
        reachable: false,
        host_key_fingerprint: None,
        key_type: None,
        methods: Vec::new(),
        auth_ok: false,
        sftp_ok: false,
        default_cwd: None,
        error: Some(error),
    }
}

/// Fingerprints the settings a cached connection was made with.
fn config_digest(config: &neha::record::SshComputerConfig) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"neha/ssh/connection/v1\0");
    hasher.update(config.host.as_bytes());
    hasher.update([0]);
    hasher.update(config.port.to_be_bytes());
    hasher.update([0]);
    hasher.update(config.username.as_bytes());
    hasher.update([0]);
    hasher.update(config.host_key_fingerprint.as_bytes());
    hasher.update([0]);
    hasher.update(match config.auth_kind {
        neha::record::SshAuthKind::PrivateKey => b"private_key".as_slice(),
        neha::record::SshAuthKind::Password => b"password".as_slice(),
    });

    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hasher.finalize())
}
