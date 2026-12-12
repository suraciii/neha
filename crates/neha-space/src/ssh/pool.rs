//! The Space's SSH connections, one per Computer.
//!
//! A connection is dialed on demand, authenticated once, and reused for the
//! channels actions open. Two actions of one Computer connect at most once
//! concurrently: the first dial holds a per-Computer gate and the others find
//! the finished connection behind it. An idle connection is closed after five
//! minutes, and the sweeper holds only a [`Weak`] pool so it stops once the
//! Space drops the pool.
//!
//! Every connection also belongs to a *generation* of its Computer's settings
//! and credential: [`SshPool::evict`] starts a new one, and a dial that began
//! under the previous generation never publishes or caches its connection.
//! That is what keeps a stale settings snapshot from reaching a host with a
//! credential that now belongs to another host.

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
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::StatusCode;
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::secrets::{Secrets, SshSecret};

use super::handler::{ConnectError, PinnedHostKeyHandler, ServerKey};
use super::{SshError, SshProbeInput, SshStatus, SshTarget, validate_probe_settings};

/// How long one address may take to accept a connection and finish its handshake.
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long one connection may live.
///
/// russh 0.66.1 only checks the pinned host key during the first key exchange;
/// a rekey of an established session goes through `kex_done` alone. Keeping
/// every connection we open younger than the library's one-hour rekey limit
/// (`russh::Limits::default().rekey_time_limit`) means no connection we made
/// reaches that path: an expired connection is closed and the next action
/// dials again, pinning the fingerprint once more. A rekey started by the
/// server stays inside the encrypted session and remains a documented
/// limitation.
pub(super) const MAX_CONNECTION_AGE: Duration = Duration::from_secs(50 * 60);
/// How often the sweeper looks for an idle connection.
const SWEEP_INTERVAL: Duration = Duration::from_secs(30);
/// How long a connection may be unused before it is closed.
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// How many channels one Computer runs at once.
pub(super) const MAX_CHANNELS: usize = 4;
/// The sentence an action gets when its Computer changed while it was being
/// reached: the settings snapshot and the stored credential no longer agree.
pub(super) const CHANGED_WHILE_REACHING: &str = "the SSH Computer's settings or credential changed while it was being reached; try the action again";
/// The sentence an action gets when its Computer changed after its run began.
///
/// This is the runtime's own generation barrier: a Run keeps the settings it
/// started with, and once the owner moves the Computer to a new generation
/// nothing more runs there under the old snapshot.
pub(super) const CHANGED_AFTER_START: &str = "the SSH Computer's settings or credential changed after this Run began, so nothing more runs there in this Run; start a new request";

/// The Space's SSH connections.
pub(crate) struct SshPool {
    secrets: Arc<Secrets>,
    allow_private: bool,
    config: Arc<russh::client::Config>,
    /// How long one address and its handshake may take.
    dial_timeout: Duration,
    /// How long a probe's steps after the handshake may take together.
    setup_timeout: Duration,
    connections: Mutex<HashMap<Id, Arc<Connection>>>,
    /// One gate per Computer, so concurrent first uses dial once.
    gates: Mutex<HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
    /// The current generation of each Computer's settings and credential.
    generations: Mutex<HashMap<Id, u64>>,
    statuses: Mutex<HashMap<Id, SshStatus>>,
}

/// One authenticated connection and what limits its use.
pub(super) struct Connection {
    handle: tokio::sync::Mutex<Handle<PinnedHostKeyHandler>>,
    /// The connection settings this connection was made with.
    digest: String,
    /// The Computer generation this connection was made for.
    generation: u64,
    /// When this connection finished signing in.
    created: Instant,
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
            .map_err(|error| {
                SshError::Lost(format!(
                    "cannot open an SSH session: {}",
                    connection_failure_text(&error)
                ))
            })
    }

    /// Closes the connection without waiting for the server to answer.
    async fn disconnect(&self) {
        // Wake every action still waiting for a channel slot: this connection
        // will not open another one.
        self.slots.close();
        let handle = self.handle.lock().await;
        let _ = handle.disconnect(Disconnect::ByApplication, "", "").await;
    }

    /// Whether the session behind this connection has ended.
    ///
    /// The handle is only locked long enough to ask; an action that holds the
    /// lock is using a session that was open when it took the handle.
    fn is_closed(&self) -> bool {
        match self.handle.try_lock() {
            Ok(handle) => handle.is_closed(),
            Err(_) => false,
        }
    }

    /// Whether this connection has reached [`MAX_CONNECTION_AGE`].
    fn is_expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.created) >= MAX_CONNECTION_AGE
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
        Self::with_timeouts(secrets, allow_private, DIAL_TIMEOUT, DIAL_TIMEOUT)
    }

    /// Builds a pool with the given limits; tests shorten them instead of
    /// waiting out the real ones.
    #[cfg(test)]
    pub(super) fn with_timeouts_for_test(
        secrets: Arc<Secrets>,
        allow_private: bool,
        dial_timeout: Duration,
        setup_timeout: Duration,
    ) -> Arc<Self> {
        Self::with_timeouts(secrets, allow_private, dial_timeout, setup_timeout)
    }

    fn with_timeouts(
        secrets: Arc<Secrets>,
        allow_private: bool,
        dial_timeout: Duration,
        setup_timeout: Duration,
    ) -> Arc<Self> {
        let config = Arc::new(russh::client::Config {
            keepalive_interval: Some(Duration::from_secs(30)),
            keepalive_max: 3,
            ..russh::client::Config::default()
        });
        let pool = Arc::new(Self {
            secrets,
            allow_private,
            config,
            dial_timeout,
            setup_timeout,
            connections: Mutex::new(HashMap::new()),
            gates: Mutex::new(HashMap::new()),
            generations: Mutex::new(HashMap::new()),
            statuses: Mutex::new(HashMap::new()),
        });
        Self::spawn_sweeper(&pool);

        pool
    }

    /// Returns the generation of one Computer's settings and credential.
    ///
    /// A runtime records this when it starts so it can notice, before every
    /// action, that the owner changed the Computer or its credential.
    pub(crate) fn generation(&self, computer: Id) -> u64 {
        self.generations
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&computer)
            .copied()
            .unwrap_or(0)
    }

    /// Starts a new generation for one Computer.
    fn next_generation(&self, computer: Id) -> u64 {
        let mut generations = self
            .generations
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let generation = generations
            .get(&computer)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        generations.insert(computer, generation);

        generation
    }

    /// Forgets one Computer's connection and returns its status to Ready.
    ///
    /// The generation moves first, so a dial that is still in flight never
    /// publishes the connection it made for the old settings.
    pub(crate) fn evict(&self, computer: Id) {
        self.next_generation(computer);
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
            self.dial_timeout,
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
        // A host that answers the handshake can still stall signing in or the
        // SFTP check; the whole remainder shares one deadline so a probe
        // always answers.
        let deadline = tokio::time::Instant::now() + self.setup_timeout;
        let Some(auth) = input.auth else {
            let methods =
                match tokio::time::timeout_at(deadline, handle.authenticate_none(input.username))
                    .await
                {
                    Err(_) => {
                        disconnect(handle);
                        let result = SshProbeResult {
                            reachable: true,
                            host_key_fingerprint: fingerprint,
                            key_type,
                            methods: Vec::new(),
                            auth_ok: false,
                            sftp_ok: false,
                            default_cwd: None,
                            error: Some(self.stalled("signing in")),
                        };
                        self.record_probe_status(computer, false, &result);
                        return Ok(result);
                    }
                    Ok(Ok(AuthResult::Failure {
                        remaining_methods, ..
                    })) => method_names(&remaining_methods),
                    Ok(Ok(AuthResult::Success)) => Vec::new(),
                    Ok(Err(error)) => {
                        disconnect(handle);
                        let result = unreachable(format!(
                            "cannot test SSH authentication: {}",
                            connection_failure_text(&error)
                        ));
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
        match tokio::time::timeout_at(deadline, authenticate(&mut handle, input.username, auth))
            .await
        {
            Err(_) => {
                disconnect(handle);
                let result = SshProbeResult {
                    reachable: true,
                    host_key_fingerprint: fingerprint,
                    key_type,
                    methods: Vec::new(),
                    auth_ok: false,
                    sftp_ok: false,
                    default_cwd: None,
                    error: Some(self.stalled("signing in")),
                };
                self.record_probe_status(computer, true, &result);
                return Ok(result);
            }
            Ok(Err(failure)) => {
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
            Ok(Ok(())) => {}
        }
        let sftp = match tokio::time::timeout_at(deadline, sftp_default_directory(&handle)).await {
            Err(_) => Err(self.stalled("the SFTP check")),
            Ok(result) => result,
        };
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

    /// The sentence a probe answers when a host stalls one of its steps.
    fn stalled(&self, step: &str) -> String {
        format!(
            "the host did not finish {step} within {}s",
            self.setup_timeout.as_secs_f64()
        )
    }

    /// Takes one action's hold on a connected Computer.
    ///
    /// `generation` is the Computer generation the caller's snapshot belongs
    /// to. A generation that moved before this call (or while it waited for a
    /// channel slot) is refused, so a runtime that forgot its own check still
    /// never acts under stale settings.
    ///
    /// # Errors
    ///
    /// Returns why the connection could not be made.
    pub(super) async fn acquire(
        &self,
        target: &SshTarget,
        generation: u64,
    ) -> Result<SshLease, SshError> {
        let connection = self.connection(target, generation).await?;
        // Wait for a free slot before counting this action: a wait cancelled
        // by a stopped Run must leave no count behind, or the sweeper would
        // never close the connection again. The permit and the count both
        // live in the lease, which is the guard that releases them.
        let permit = match Arc::clone(&connection.slots).acquire_owned().await {
            Ok(permit) => permit,
            Err(_) => return Err(SshError::Lost("the SSH connection was closed".to_owned())),
        };
        // The Computer may have moved to a new generation while this action
        // waited. The connection it found belongs to the old settings, so the
        // hold is refused instead of acting on them.
        if self.generation(target.computer) != generation {
            return Err(SshError::Refused(CHANGED_WHILE_REACHING.to_owned()));
        }
        connection.in_use.fetch_add(1, Ordering::SeqCst);
        connection.touch();

        Ok(SshLease {
            connection,
            _permit: permit,
        })
    }

    /// Returns the cached connection, or dials, authenticates, and caches one.
    ///
    /// The generation is checked under the Computer's gate before anything is
    /// dialed or a credential is read, so a stale snapshot never reaches a
    /// host.
    async fn connection(
        &self,
        target: &SshTarget,
        generation: u64,
    ) -> Result<Arc<Connection>, SshError> {
        let gate = self.gate(target.computer);
        let _held = gate.lock().await;
        if self.generation(target.computer) != generation {
            return Err(SshError::Refused(CHANGED_WHILE_REACHING.to_owned()));
        }
        let digest = config_digest(&target.config);
        if let Some(connection) = self.cached(target.computer, &digest, generation) {
            return Ok(connection);
        }
        let handle = match self.dial(target, generation).await {
            Ok(handle) => handle,
            Err(error) => {
                self.set_status(
                    target.computer,
                    SshStatus::Unreachable(error.message().to_owned()),
                );
                return Err(error);
            }
        };
        // The settings may have changed while this dial was in flight. An
        // action must never publish or cache a connection made for them.
        if self.generation(target.computer) != generation {
            disconnect(handle);
            return Err(SshError::Refused(CHANGED_WHILE_REACHING.to_owned()));
        }
        let now = Instant::now();
        let connection = Arc::new(Connection {
            handle: tokio::sync::Mutex::new(handle),
            digest,
            generation,
            created: now,
            last_used: Mutex::new(now),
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

    /// Returns the cached connection when it still matches this Computer.
    ///
    /// A connection made for other settings, another generation, or a session
    /// that has ended is removed and closed; a closed handle would otherwise
    /// be reused by every later action and never be reaped.
    fn cached(&self, computer: Id, digest: &str, generation: u64) -> Option<Arc<Connection>> {
        let now = Instant::now();
        let stale = {
            let mut connections = self
                .connections
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            match connections.get(&computer) {
                Some(connection)
                    if connection.digest == digest
                        && connection.generation == generation
                        && !connection.is_closed()
                        && !connection.is_expired(now) =>
                {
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
    async fn dial(
        &self,
        target: &SshTarget,
        generation: u64,
    ) -> Result<Handle<PinnedHostKeyHandler>, SshError> {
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
            self.dial_timeout,
            || PinnedHostKeyHandler::pinned(fingerprint.clone()).sharing(Arc::clone(&observed)),
        )
        .await
        .map_err(|error| SshError::Refused(error.message()))?;
        // The credential read above belongs to the generation this dial began
        // in. If the owner changed the Computer while the handshake ran, the
        // two no longer describe the same host, so no credential is sent.
        if self.generation(target.computer) != generation {
            disconnect(handle);
            return Err(SshError::Refused(CHANGED_WHILE_REACHING.to_owned()));
        }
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

    /// Closes every connection that is unused past the idle limit or older
    /// than [`MAX_CONNECTION_AGE`].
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
                        && (now.duration_since(connection.last_used()) >= IDLE_TIMEOUT
                            || connection.is_expired(now))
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
                "closed an idle or expired SSH connection"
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

    /// Moves the Computer to a new generation without closing its connection.
    ///
    /// This is the interleaving [`Self::evict`] can produce for a moment: the
    /// generation moved, the cache entry has not been removed yet. A test uses
    /// it to prove `cached` refuses a connection from the old generation.
    #[cfg(test)]
    pub(super) fn bump_generation_for_test(&self, computer: Id) {
        self.next_generation(computer);
    }

    /// How many actions hold this Computer's connection (tests only).
    #[cfg(test)]
    pub(super) fn in_use_for_test(&self, computer: Id) -> Option<usize> {
        self.connections
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&computer)
            .map(|connection| connection.in_use.load(Ordering::SeqCst))
    }

    /// Whether the cached connection reports its session closed (tests only).
    ///
    /// The client's session task ends shortly after the server disconnects, so
    /// a test waits on this instead of assuming the order of those two tasks.
    #[cfg(test)]
    pub(super) fn cached_connection_closed_for_test(&self, computer: Id) -> bool {
        self.connections
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&computer)
            .is_none_or(|connection| connection.is_closed())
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
    dial_timeout: Duration,
    handler: impl Fn() -> PinnedHostKeyHandler,
) -> Result<Handle<PinnedHostKeyHandler>, DialError> {
    let mut last_error = None;
    for address in addresses {
        let stream = match tokio::time::timeout(dial_timeout, TcpStream::connect(address)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => {
                // A local connect error carries only this machine's text.
                last_error = Some(format!("cannot reach {host}: {error}"));
                continue;
            }
            Err(_) => {
                last_error = Some(format!(
                    "{host} did not answer within {}s",
                    dial_timeout.as_secs()
                ));
                continue;
            }
        };
        let connected = tokio::time::timeout(
            dial_timeout,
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
                // A handshake error can name algorithms the host chose, so the
                // sentence is ours alone.
                last_error = Some(format!(
                    "cannot reach {host}: {}",
                    connection_failure_text(&error)
                ));
            }
            Err(_) => {
                last_error = Some(format!(
                    "{host} did not finish the SSH handshake within {}s",
                    dial_timeout.as_secs()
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
                            message: format!(
                                "cannot negotiate SSH authentication: {}",
                                connection_failure_text(&error)
                            ),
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
            message: format!("cannot sign in: {}", connection_failure_text(&error)),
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
    let channel = handle.channel_open_session().await.map_err(|error| {
        format!(
            "cannot open an SFTP session: {}",
            connection_failure_text(&error)
        )
    })?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|error| {
            format!(
                "cannot request the SFTP subsystem: {}",
                connection_failure_text(&error)
            )
        })?;
    let sftp = SftpSession::new(channel.into_stream())
        .await
        .map_err(|error| {
            format!(
                "the SFTP subsystem is not available: {}",
                sftp_error_text(&error)
            )
        })?;
    let directory = sftp.canonicalize(".").await.map_err(|error| {
        format!(
            "the SFTP session cannot name its directory: {}",
            sftp_error_text(&error)
        )
    })?;
    sftp.close().await.ok();

    Ok(Some(directory))
}

/// Names a connection failure without repeating anything the host wrote.
///
/// The host controls parts of an error's [`russh::Error`] (algorithm lists,
/// failure descriptions), so every sentence here is ours.
pub(super) fn connection_failure_text(error: &russh::Error) -> String {
    match error {
        russh::Error::ChannelOpenFailure(failure) => channel_open_failure_text(failure.code()),
        russh::Error::RequestDenied => "the host refused the request".to_owned(),
        russh::Error::Disconnect | russh::Error::HUP => "the SSH connection was lost".to_owned(),
        russh::Error::ConnectionTimeout
        | russh::Error::KeepaliveTimeout
        | russh::Error::InactivityTimeout => "the SSH connection stopped answering".to_owned(),
        _ => "the SSH connection failed".to_owned(),
    }
}

/// Names a refused session channel by its protocol code.
fn channel_open_failure_text(code: u32) -> String {
    match code {
        1 => "the host administratively prohibited the session channel".to_owned(),
        2 => "the host could not connect the session channel".to_owned(),
        3 => "the host does not know this channel type".to_owned(),
        4 => "the host has no resources for another session channel".to_owned(),
        code => format!("the host refused the session channel (code {code})"),
    }
}

/// Names an SFTP failure without repeating the host's `error_message`.
pub(super) fn sftp_error_text(error: &SftpError) -> String {
    match error {
        SftpError::Status(status) => sftp_status_text(status.status_code).to_owned(),
        SftpError::Timeout => "the request timed out".to_owned(),
        SftpError::Limited(_) => "the host's SFTP limits were exceeded".to_owned(),
        SftpError::IO(_) | SftpError::UnexpectedPacket | SftpError::UnexpectedBehavior(_) => {
            "the SFTP connection was lost".to_owned()
        }
    }
}

/// The fixed English phrase for one SFTP status code.
fn sftp_status_text(code: StatusCode) -> &'static str {
    match code {
        StatusCode::Ok => "success",
        StatusCode::Eof => "the file ended",
        StatusCode::NoSuchFile => "no such file",
        StatusCode::PermissionDenied => "permission denied",
        StatusCode::Failure => "failure",
        StatusCode::BadMessage => "the host could not read the request",
        StatusCode::NoConnection | StatusCode::ConnectionLost => "the SFTP connection was lost",
        StatusCode::OpUnsupported => "the host does not support this operation",
    }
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
