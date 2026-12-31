//! The Space's SSH connections, one per Computer.
//!
//! A connection is dialed on demand, authenticated once, and reused for the
//! channels actions open. Two actions of one Computer connect at most once
//! concurrently: the first dial holds a per-Computer gate and the others find
//! the finished connection behind it. An idle connection is closed after five
//! minutes, and the sweeper holds only a [`Weak`] pool so it stops once the
//! Space drops the pool. A connection that stalls or times out is removed from
//! the cache before it is closed, so the next action dials a fresh one, and
//! the client's inactivity deadline closes a session whose host stopped
//! answering.
//!
//! Every connection also belongs to a *generation* of its Computer's settings
//! and credential: [`SshPool::evict`] starts a new one, and a dial that began
//! under the previous generation never publishes or caches its connection.
//! That is what keeps a stale settings snapshot from reaching a host with a
//! credential that now belongs to another host.
//!
//! A snapshot of the settings, the credential, and the generation is taken
//! behind a per-Computer *change barrier*: a change holds the barrier's write
//! side from before its eviction until its append lands, and a reader holds
//! the read side while it collects the settings and the credential and then
//! reads the generation. The pair a reader returns therefore belongs to one
//! generation, never half of the one before a change and half of the one after.

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use base64::Engine as _;
use neha::computer::{ActionResult, ActionStatus, ToolOutput};
use neha::id::Id;
use neha::ssh::SshProbeResult;
use neha_net::net::{OutboundAllowEntry, resolve_outbound_tcp};
use russh::Disconnect;
use russh::client::AuthResult;
use russh::client::{Handle, Msg};
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::StatusCode;
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::SshSecret;

use super::handler::{ConnectError, PinnedHostKeyHandler, ServerKey};
use super::{
    SshCredentialStore, SshEgress, SshError, SshProbeInput, SshStatus, SshTarget,
    validate_probe_settings,
};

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
/// How long a connection may go without receiving anything before russh
/// closes it.
///
/// The client sends a keepalive every 30 seconds and gives up after three
/// unanswered ones; this deadline covers them and bounds a connection whose
/// send buffer is full because the host stopped reading, instead of letting
/// the session wait indefinitely.
const INACTIVITY_TIMEOUT: Duration = Duration::from_secs(120);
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
/// The sentence an action gets when no address of its host answered.
///
/// An action's error reaches the Model and a Group's readers, including Users
/// who do not own the Computer, so it never names the host, the account, or a
/// fingerprint. The owner-only status keeps the detailed reason.
const UNREACHABLE: &str = "cannot reach the SSH Computer's host";
/// The sentence an action gets when a host presents another key than its pin.
const HOST_KEY_MISMATCH: &str = "the SSH Computer's host key does not match its saved fingerprint";
/// The sentence an action gets when the host refused the sign-in.
const SIGN_IN_REFUSED: &str = "the SSH Computer refused the sign-in";
/// The sentence a Deployment that delegates tenant egress to a proxy answers.
const PROXY_DELEGATED: &str = "this deployment routes tenant egress through an HTTP proxy, which an SSH connection cannot use; remove NEHA_OUTBOUND_PROXY or reach the host with a Local Computer";

/// The Space's SSH connections.
pub struct SshPool {
    #[cfg(test)]
    pub(super) publish_pauses: neha_record::pause::PauseMap<Id>,
    secrets: Arc<dyn SshCredentialStore>,
    /// The Deployment's tenant egress policy: whether a private address is
    /// reachable, and which private addresses the Operator named.
    allow_private: bool,
    allowlist: Arc<[OutboundAllowEntry]>,
    /// Whether the Deployment sends tenant egress through an HTTP proxy.
    ///
    /// An SSH connection is raw TCP, so it cannot honour a delegated proxy
    /// filter; a public-only Deployment refuses SSH rather than dialing around
    /// the proxy it was told to rely on.
    proxy_delegated: bool,
    config: Arc<russh::client::Config>,
    /// How long one address and its handshake may take.
    dial_timeout: Duration,
    /// How long a probe's steps after the handshake may take together.
    setup_timeout: Duration,
    /// How long a timed-out remote command gets between `TERM` and `KILL`.
    interrupt_grace: Duration,
    /// How long one channel cleanup step after a timeout may take.
    cleanup_timeout: Duration,
    /// Every Computer's cached connection, settings generation, and last
    /// status, under one lock.
    ///
    /// A connection is published, its generation re-checked, and its status
    /// written in one critical section; a change moves the generation and
    /// removes the connection and status in another. Neither can interleave
    /// with the other, so an eviction can never resurrect the connection it
    /// just abandoned.
    state: Mutex<PoolState>,
    /// One gate per Computer, so concurrent first uses dial once.
    gates: Mutex<HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
    /// One settings-change barrier per Computer.
    ///
    /// A change holds the write side from before its eviction until after its
    /// append; a reader holds the read side while it collects the settings and
    /// the credential, and then reads the generation. That is what makes the
    /// three one snapshot: a change either lands entirely before the read or
    /// waits for it to finish.
    ///
    /// The lock order is always this barrier and then the state lock; no path
    /// holds the state lock and then waits on a barrier (a read guard cannot
    /// cross an `.await`, and a caller takes the barrier before it reads state
    /// again).
    barriers: Mutex<HashMap<Id, Arc<tokio::sync::RwLock<()>>>>,
}

/// The parts of the pool that change together, under one lock.
#[derive(Default)]
struct PoolState {
    /// The cached connection of each Computer.
    connections: HashMap<Id, Arc<Connection>>,
    /// The current generation of each Computer's settings and credential.
    generations: HashMap<Id, u64>,
    /// The last connection state observed in this process.
    statuses: HashMap<Id, SshStatus>,
}

/// One authenticated connection and what limits its use.
pub(super) struct Connection {
    /// The Computer this connection was made for.
    computer: Id,
    /// The russh session handle.
    ///
    /// Every method this crate calls on it (`channel_open_session`,
    /// `disconnect`, `is_closed`) takes `&self`, so sharing the handle across
    /// actions needs no lock: a stalled channel open no longer holds a lock
    /// that would block `disconnect` or make `is_closed` report a guess.
    handle: Handle<PinnedHostKeyHandler>,
    /// The connection settings this connection was made with.
    digest: String,
    /// The Computer generation this connection was made for.
    generation: u64,
    /// When this connection finished signing in.
    created: Instant,
    last_used: Mutex<Instant>,
    /// How many actions hold this connection right now.
    in_use: AtomicUsize,
    /// How many detached timeout cleanups are still sending `TERM`/`KILL` on
    /// this connection before its transport may disconnect.
    cleanup_tasks: AtomicUsize,
    /// Whether this connection must disconnect its transport once the last
    /// detached timeout cleanup finishes.
    disconnect_pending: AtomicBool,
    slots: Arc<Semaphore>,
}

/// One action's hold on a connection.
pub(super) struct SshLease {
    /// The pool that caches this connection; the lease removes its entry
    /// without waiting for another action using the connection.
    pool: Weak<SshPool>,
    /// The Computer the connection belongs to.
    computer: Id,
    connection: Arc<Connection>,
    _permit: OwnedSemaphorePermit,
}

impl SshLease {
    /// The connection the action runs on.
    pub(super) fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Returns an owned handle that can evict this connection after the
    /// lease itself has been dropped (for example by a detached cleanup task).
    pub(super) fn evictor(&self) -> SshEvictor {
        SshEvictor {
            pool: self.pool.clone(),
            computer: self.computer,
            connection: Arc::clone(&self.connection),
        }
    }

    /// Evicts the connection from the pool and closes it in the background.
    ///
    /// A session that never answered a step or ran past its deadline may
    /// never answer again, so it must not stay cached for the next action.
    /// The cached entry is removed synchronously under the state lock,
    /// without waiting for any action using the connection: a stalled action
    /// would otherwise leave the closed connection cached and make every
    /// later action reuse it and fail as lost. The Computer's
    /// generation stays where it is because a stalled connection is not a
    /// settings change.
    pub(super) fn disconnect(&self) {
        self.evictor().disconnect();
    }

    /// The connection this lease holds (tests only).
    #[cfg(test)]
    pub(super) fn connection_arc_for_test(&self) -> Arc<Connection> {
        Arc::clone(&self.connection)
    }
}

/// Owned eviction handle used by detached cleanup tasks.
///
/// It keeps only the pool weak reference, the Computer id, and the concrete
/// connection, so cleanup can finish before disconnecting without borrowing
/// the action's lease.
#[derive(Clone)]
pub(super) struct SshEvictor {
    pool: Weak<SshPool>,
    computer: Id,
    connection: Arc<Connection>,
}

/// Guard held by one detached timeout cleanup task so the connection's
/// transport disconnects only after the last concurrent cleanup finishes.
pub(super) struct DeferredDisconnect {
    connection: Arc<Connection>,
}

impl Drop for DeferredDisconnect {
    fn drop(&mut self) {
        if self.connection.cleanup_tasks.fetch_sub(1, Ordering::SeqCst) == 1
            && self
                .connection
                .disconnect_pending
                .swap(false, Ordering::SeqCst)
        {
            spawn_disconnect(Arc::clone(&self.connection));
        }
    }
}

impl SshEvictor {
    /// Removes this connection from the pool cache and then closes its channel
    /// slots without disconnecting the SSH transport yet.
    ///
    /// Removing the cache entry *before* closing `slots` ensures a concurrent
    /// `SshPool::cached` check can never observe closed slots on a detached
    /// connection and prematurely call `spawn_disconnect` before detached
    /// `TERM`/`KILL` cleanup finishes. Returns whether this caller took
    /// ownership of disconnecting the transport (either because it removed the
    /// cached entry or because the pool is already gone).
    pub(super) fn evict_from_pool(&self) -> bool {
        let owned = match self.pool.upgrade() {
            Some(pool) => {
                let mut state = pool.lock_state();
                if !state
                    .connections
                    .get(&self.computer)
                    .is_some_and(|connection| Arc::ptr_eq(connection, &self.connection))
                {
                    false
                } else {
                    // A cached connection is never reported Unreachable, so its
                    // status returns to Ready with its entry.
                    state.statuses.remove(&self.computer);
                    state.connections.remove(&self.computer);
                    true
                }
            }
            // The pool is gone, so closing this last reference is all that
            // remains. An entry removed earlier was already closed by whoever
            // removed it.
            None => true,
        };
        // Wake every action waiting for a channel slot: this connection will
        // not open another one. Closing the slots does not wait for any action.
        self.connection.slots.close();
        owned
    }

    /// Evicts this connection synchronously from the pool and returns a guard
    /// that disconnects the underlying SSH transport once every concurrent
    /// detached timeout cleanup on the connection has finished.
    pub(super) fn begin_deferred_disconnect(&self) -> DeferredDisconnect {
        self.connection.cleanup_tasks.fetch_add(1, Ordering::SeqCst);
        if self.evict_from_pool() {
            self.connection
                .disconnect_pending
                .store(true, Ordering::SeqCst);
        }
        DeferredDisconnect {
            connection: Arc::clone(&self.connection),
        }
    }

    pub(super) fn disconnect(&self) {
        if !self.evict_from_pool() {
            return;
        }
        if self.connection.cleanup_tasks.load(Ordering::SeqCst) == 0 {
            spawn_disconnect(Arc::clone(&self.connection));
            return;
        }
        self.connection
            .disconnect_pending
            .store(true, Ordering::SeqCst);
        // Re-check after setting the flag so a concurrent cleanup that just
        // decremented `cleanup_tasks` to zero cannot miss the pending disconnect.
        if self.connection.cleanup_tasks.load(Ordering::SeqCst) == 0
            && self
                .connection
                .disconnect_pending
                .swap(false, Ordering::SeqCst)
        {
            spawn_disconnect(Arc::clone(&self.connection));
        }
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
        self.handle.channel_open_session().await.map_err(|error| {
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
        let _ = self
            .handle
            .disconnect(Disconnect::ByApplication, "", "")
            .await;
        tracing::debug!(
            target: "neha::ssh",
            computer = %self.computer,
            "closed an SSH connection"
        );
    }

    /// Whether the session behind this connection has ended.
    pub(super) fn is_closed(&self) -> bool {
        self.handle.is_closed()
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
    pub fn new(secrets: Arc<dyn SshCredentialStore>, policy: SshEgress) -> Arc<Self> {
        Self::with_timeouts(
            secrets,
            policy,
            DIAL_TIMEOUT,
            DIAL_TIMEOUT,
            super::exec::DEFAULT_INTERRUPT_GRACE,
            super::exec::DEFAULT_CLEANUP_TIMEOUT,
        )
    }

    /// Builds a pool with the given limits; tests shorten them instead of
    /// waiting out the real ones.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn with_timeouts_for_test(
        secrets: Arc<dyn SshCredentialStore>,
        policy: SshEgress,
        dial_timeout: Duration,
        setup_timeout: Duration,
    ) -> Arc<Self> {
        Self::with_timeouts(
            secrets,
            policy,
            dial_timeout,
            setup_timeout,
            super::exec::DEFAULT_INTERRUPT_GRACE,
            super::exec::DEFAULT_CLEANUP_TIMEOUT,
        )
    }

    /// Builds a pool with explicit dial, setup, interrupt-grace, and cleanup
    /// limits for unit tests.
    #[cfg(test)]
    pub(crate) fn with_all_timeouts_for_test(
        secrets: Arc<dyn SshCredentialStore>,
        policy: SshEgress,
        dial_timeout: Duration,
        setup_timeout: Duration,
        interrupt_grace: Duration,
        cleanup_timeout: Duration,
    ) -> Arc<Self> {
        Self::with_timeouts(
            secrets,
            policy,
            dial_timeout,
            setup_timeout,
            interrupt_grace,
            cleanup_timeout,
        )
    }

    fn with_timeouts(
        secrets: Arc<dyn SshCredentialStore>,
        policy: SshEgress,
        dial_timeout: Duration,
        setup_timeout: Duration,
        interrupt_grace: Duration,
        cleanup_timeout: Duration,
    ) -> Arc<Self> {
        let config = Arc::new(russh::client::Config {
            inactivity_timeout: Some(INACTIVITY_TIMEOUT),
            keepalive_interval: Some(Duration::from_secs(30)),
            keepalive_max: 3,
            ..russh::client::Config::default()
        });
        let pool = Arc::new(Self {
            #[cfg(test)]
            publish_pauses: Default::default(),
            secrets,
            allow_private: policy.allow_private,
            allowlist: policy.allowlist,
            proxy_delegated: policy.proxy_delegated,
            config,
            dial_timeout,
            setup_timeout,
            interrupt_grace,
            cleanup_timeout,
            state: Mutex::new(PoolState::default()),
            gates: Mutex::new(HashMap::new()),
            barriers: Mutex::new(HashMap::new()),
        });
        Self::spawn_sweeper(&pool);

        pool
    }

    /// Locks the pool's state, recovering from a poisoned lock.
    fn lock_state(&self) -> std::sync::MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Returns the generation of one Computer's settings and credential.
    ///
    /// A runtime records this when it starts so it can notice, before every
    /// action, that the owner changed the Computer or its credential.
    pub fn generation(&self, computer: Id) -> u64 {
        self.lock_state()
            .generations
            .get(&computer)
            .copied()
            .unwrap_or(0)
    }

    /// Returns this Computer's change barrier, creating it once.
    fn barrier(&self, computer: Id) -> Arc<tokio::sync::RwLock<()>> {
        let mut barriers = self
            .barriers
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        Arc::clone(
            barriers
                .entry(computer)
                .or_insert_with(|| Arc::new(tokio::sync::RwLock::new(()))),
        )
    }

    /// Holds one Computer's change barrier for a settings or credential change.
    ///
    /// A caller takes this before it evicts the connection, and keeps the
    /// guard until its append has landed (successfully or not). A reader that
    /// asks for a snapshot meanwhile waits, so it never observes the evicted
    /// settings paired with the next generation, nor old settings paired with
    /// a credential that is already being replaced.
    pub async fn changing(&self, computer: Id) -> tokio::sync::OwnedRwLockWriteGuard<()> {
        self.barrier(computer).write_owned().await
    }

    /// Reads one Computer's settings and generation as one consistent snapshot.
    ///
    /// `read` runs while the change barrier's read side is held: it clones the
    /// settings from the state and reads the stored credential, and it must
    /// not keep the state's read lock across an `.await` (clone, drop the
    /// guard, then await). The generation is read while the barrier is still
    /// held, so a change cannot land between the settings and the generation
    /// either.
    ///
    /// # Errors
    ///
    /// Returns the sentence `read` produced when it found no snapshot.
    pub async fn consistent<R, Fut>(
        &self,
        computer: Id,
        read: impl FnOnce() -> Fut,
    ) -> Result<(R, u64), String>
    where
        Fut: Future<Output = Result<R, String>>,
    {
        let barrier = self.barrier(computer);
        let _read = barrier.read_owned().await;
        let value = read().await?;
        let generation = self.generation(computer);

        Ok((value, generation))
    }

    /// Forgets one Computer's connection and returns its status to Ready.
    ///
    /// The generation, the cached connection, and the status move in one
    /// critical section, so a dial that is still in flight never publishes the
    /// connection it made for the old settings, and a publish can never put
    /// the connection back after this removed it.
    ///
    /// A settings change also holds [`Self::changing`] across this call, so a
    /// snapshot read never sees the eviction without the append that follows.
    pub fn evict(&self, computer: Id) {
        let connection = {
            let mut state = self.lock_state();
            let generation = state
                .generations
                .get(&computer)
                .copied()
                .unwrap_or(0)
                .wrapping_add(1);
            state.generations.insert(computer, generation);
            let connection = state.connections.remove(&computer);
            state.statuses.remove(&computer);
            connection
        };
        if let Some(connection) = connection {
            spawn_disconnect(connection);
        }
    }

    /// Returns the sentence that refuses a dial when the Deployment delegates
    /// tenant egress to a proxy it could not honour.
    ///
    /// The proxy is the authority for every tenant outbound connection, so the
    /// setting alone decides this: an endpoint policy that happens to allow a
    /// private address is not permission to bypass the proxy that filters it.
    ///
    /// A command that would record a Computer asks this before it resolves the
    /// host, so a Deployment that can never dial an SSH host says so in one
    /// step.
    pub fn dial_refusal(&self) -> Option<&'static str> {
        self.proxy_delegated.then_some(PROXY_DELEGATED)
    }

    /// Returns the Computer's last connection state in this process.
    pub fn status(&self, computer: Id) -> SshStatus {
        self.lock_state()
            .statuses
            .get(&computer)
            .cloned()
            .unwrap_or(SshStatus::Ready)
    }

    /// Runs one command on a Computer over this pool and returns its bounded
    /// output.
    ///
    /// This is the narrow public seam for a Space action that runs a fixed
    /// command on an SSH Computer outside a Run (upgrading it to a Local
    /// Computer): it takes the same consistent snapshot, pooled connection,
    /// output bounds, and timeout cleanup as a Run's shell action. A
    /// read-only Computer refuses every command here with the sentence
    /// [`read_only_refusal`](super::read_only_refusal) gives for the upgrade.
    ///
    /// `generation` must come from the same [`Self::consistent`] snapshot as
    /// `target`; a generation that moved before this call is refused without
    /// dialing. The time limit covers waiting for a channel slot, opening the
    /// channel, and the command itself.
    pub async fn exec_once(
        self: &Arc<Self>,
        target: &SshTarget,
        generation: u64,
        command: String,
        stdin: Vec<u8>,
        timeout: Duration,
    ) -> ActionResult {
        if target.config.read_only {
            return ActionResult::failed(
                super::read_only_refusal("ssh_upgrade").unwrap_or("this SSH Computer is read-only"),
            );
        }
        let deadline = tokio::time::Instant::now() + timeout;
        match tokio::time::timeout_at(deadline, self.acquire(target, generation)).await {
            Ok(Ok(lease)) => {
                super::exec::run(
                    &lease,
                    command,
                    stdin,
                    timeout,
                    deadline,
                    self.exec_timeouts(),
                )
                .await
            }
            Ok(Err(error)) => ActionResult::failed(error.message().to_owned()),
            Err(_) => {
                let message = format!(
                    "the command did not start within {}s",
                    timeout.as_secs_f64()
                );
                ActionResult {
                    status: ActionStatus::TimedOut,
                    output: ToolOutput::full(message.clone()),
                    error: Some(message),
                    usage: Box::new(neha::usage::Usage::default()),
                }
            }
        }
    }

    /// Dials a host once, without keeping the connection.
    ///
    /// A refusal before any result (bad input, the address policy, a host key
    /// that does not match its pin, or a credential that cannot be read) is an
    /// error; an unreachable host or a refused sign-in is the result to show.
    ///
    /// `expected_generation` is the generation of the snapshot the caller's
    /// settings and credential came from; a probe of a saved Computer passes
    /// it, so a result that arrives after the owner changed the Computer does
    /// not overwrite the newer status. A probe of a host that is not a saved
    /// Computer passes `None`.
    ///
    /// # Errors
    ///
    /// Returns the sentence a command answers as invalid input.
    pub async fn probe(
        &self,
        computer: Option<Id>,
        expected_generation: Option<u64>,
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
        if let Some(refusal) = self.dial_refusal() {
            return Err(refusal.to_owned());
        }
        let addresses =
            match resolve_outbound_tcp(input.host, input.port, self.allow_private, &self.allowlist)
                .await
            {
                Ok(addresses) => addresses,
                Err(error) if error.is_refusal() => return Err(error.to_string()),
                Err(error) => {
                    let result = unreachable(error.to_string());
                    self.record_probe_status(computer, expected_generation, false, &result);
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
                self.record_probe_status(
                    computer,
                    expected_generation,
                    input.auth.is_some(),
                    &result,
                );
                return Ok(result);
            }
            Err(DialError::Transport(message)) => {
                let result = unreachable(message);
                self.record_probe_status(
                    computer,
                    expected_generation,
                    input.auth.is_some(),
                    &result,
                );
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
                        self.record_probe_status(computer, expected_generation, false, &result);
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
                        self.record_probe_status(computer, expected_generation, false, &result);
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
            self.record_probe_status(computer, expected_generation, false, &result);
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
                self.record_probe_status(computer, expected_generation, true, &result);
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
                self.record_probe_status(computer, expected_generation, true, &result);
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
        self.record_probe_status(computer, expected_generation, true, &result);

        Ok(result)
    }

    /// The sentence a probe answers when a host stalls one of its steps.
    pub(super) fn stalled(&self, step: &str) -> String {
        format!(
            "the host did not finish {step} within {}s",
            self.setup_timeout.as_secs_f64()
        )
    }

    /// How long one step after the handshake may take.
    pub(super) fn setup_timeout(&self) -> Duration {
        self.setup_timeout
    }

    /// Timeout bounds for interrupting and cleaning up an exec channel.
    pub(super) fn exec_timeouts(&self) -> super::exec::ExecTimeouts {
        super::exec::ExecTimeouts {
            interrupt_grace: self.interrupt_grace,
            cleanup_timeout: self.cleanup_timeout,
        }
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
        self: &Arc<Self>,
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
            pool: Arc::downgrade(self),
            computer: target.computer,
            connection,
            _permit: permit,
        })
    }

    /// Returns the cached connection, or dials, authenticates, and caches one.
    ///
    /// The generation is checked under the Computer's gate before anything is
    /// dialed or a credential is read, so a stale snapshot never reaches a
    /// host. A dial that completes may still have made its connection for
    /// settings the owner has since replaced, so the generation is checked
    /// once more, and the connection is inserted and its status written under
    /// the same state lock: an eviction can happen entirely before that
    /// critical section (and the connection is dropped) or entirely after it
    /// (and the connection is removed again), never between its two steps.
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
                // A stale dial must not overwrite the status of the settings
                // that replaced it.
                let SetupFailure { coarse, detail } = error;
                self.set_status_if_current(
                    target.computer,
                    generation,
                    SshStatus::Unreachable(detail),
                );
                return Err(SshError::Refused(coarse));
            }
        };
        // A test pauses here, after the dial signed in and before its result
        // is published, so a change can be interleaved with the publish.
        #[cfg(test)]
        self.publish_pauses.hit(&target.computer).await;
        let now = Instant::now();
        let mut handle = Some(handle);
        let published = {
            let mut state = self.lock_state();
            if state
                .generations
                .get(&target.computer)
                .copied()
                .unwrap_or(0)
                != generation
            {
                None
            } else {
                let connection = Arc::new(Connection {
                    computer: target.computer,
                    handle: handle.take().expect("a dialed handle"),
                    digest,
                    generation,
                    created: now,
                    last_used: Mutex::new(now),
                    in_use: AtomicUsize::new(0),
                    cleanup_tasks: AtomicUsize::new(0),
                    disconnect_pending: AtomicBool::new(false),
                    slots: Arc::new(Semaphore::new(MAX_CHANNELS)),
                });
                let replaced = state
                    .connections
                    .insert(target.computer, Arc::clone(&connection));
                state.statuses.insert(target.computer, SshStatus::Connected);
                Some((connection, replaced))
            }
        };
        let Some((connection, replaced)) = published else {
            // The settings may have changed while this dial was in flight. An
            // action must never publish or cache a connection made for them.
            disconnect(handle.take().expect("a dialed handle"));
            return Err(SshError::Refused(CHANGED_WHILE_REACHING.to_owned()));
        };
        if let Some(replaced) = replaced {
            spawn_disconnect(replaced);
        }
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
            let mut state = self.lock_state();
            match state.connections.get(&computer) {
                Some(connection)
                    if connection.digest == digest
                        && connection.generation == generation
                        && !connection.is_closed()
                        && !connection.slots.is_closed()
                        && !connection.is_expired(now) =>
                {
                    connection.touch();
                    return Some(Arc::clone(connection));
                }
                Some(_) => state.connections.remove(&computer),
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
    ) -> Result<Handle<PinnedHostKeyHandler>, SetupFailure> {
        if let Some(refusal) = self.dial_refusal() {
            return Err(SetupFailure::plain(refusal));
        }
        let addresses = resolve_outbound_tcp(
            &target.config.host,
            target.config.port,
            self.allow_private,
            &self.allowlist,
        )
        .await
        .map_err(|error| {
            // A policy refusal is already safe to show: it names the rule, not
            // the host. A name that does not resolve keeps its name in the
            // status only.
            if error.is_refusal() {
                SetupFailure::plain(error.to_string())
            } else {
                SetupFailure::split(UNREACHABLE, error.to_string())
            }
        })?;
        let secret = self
            .secrets
            .ssh_credential(target.computer)
            .await
            .map_err(|error| {
                SetupFailure::plain(format!("cannot read the SSH credential: {error}"))
            })?
            .ok_or_else(|| SetupFailure::plain("this SSH Computer has no stored credential"))?;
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
        .map_err(|error| match error {
            DialError::HostKey(detail) => SetupFailure::split(HOST_KEY_MISMATCH, detail),
            DialError::Transport(detail) => SetupFailure::split(UNREACHABLE, detail),
        })?;
        // The credential read above belongs to the generation this dial began
        // in. If the owner changed the Computer while the handshake ran, the
        // two no longer describe the same host, so no credential is sent.
        if self.generation(target.computer) != generation {
            disconnect(handle);
            return Err(SetupFailure::plain(CHANGED_WHILE_REACHING));
        }
        // A host that answers the handshake can still stall signing in,
        // including the RSA hash negotiation `authenticate` starts with. The
        // same deadline the probe uses keeps a malicious host from holding an
        // action open forever.
        let deadline = tokio::time::Instant::now() + self.setup_timeout;
        match tokio::time::timeout_at(
            deadline,
            authenticate(&mut handle, &target.config.username, &secret),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(failure)) => {
                disconnect(handle);
                return Err(SetupFailure::split(SIGN_IN_REFUSED, failure.message));
            }
            Err(_) => {
                disconnect(handle);
                return Err(SetupFailure::plain(self.stalled("signing in")));
            }
        }

        Ok(handle)
    }

    /// Records the result of a probe of an existing Computer.
    ///
    /// The generation is checked and the status written in one critical
    /// section: a result that arrives after the owner changed the Computer
    /// describes the settings before that change, so it must not overwrite the
    /// status the change produced.
    fn record_probe_status(
        &self,
        computer: Option<Id>,
        expected_generation: Option<u64>,
        auth_attempted: bool,
        result: &SshProbeResult,
    ) {
        let Some(computer) = computer else {
            return;
        };
        let mut state = self.lock_state();
        if let Some(expected) = expected_generation
            && state.generations.get(&computer).copied().unwrap_or(0) != expected
        {
            return;
        }
        let usable =
            result.reachable && (!auth_attempted || result.auth_ok) && result.error.is_none();
        let status = if usable {
            // A probe never keeps its connection, but the pool may already
            // hold one for this Computer from an earlier action.
            if state.connections.contains_key(&computer) {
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
        state.statuses.insert(computer, status);
    }

    /// Writes one status if the Computer still has the given generation.
    fn set_status_if_current(&self, computer: Id, generation: u64, status: SshStatus) {
        let mut state = self.lock_state();
        if state.generations.get(&computer).copied().unwrap_or(0) == generation {
            state.statuses.insert(computer, status);
        }
    }

    /// Closes every connection that is unused past the idle limit or older
    /// than [`MAX_CONNECTION_AGE`].
    pub(super) fn reap_idle(&self, now: Instant) {
        let expired: Vec<(Id, Arc<Connection>)> = {
            let mut state = self.lock_state();
            let computers: Vec<Id> = state
                .connections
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
                    let connection = state.connections.remove(&computer)?;
                    // The status of a reaped connection goes with it, under
                    // the same lock: a publish that follows belongs to a new
                    // connection and writes its own status.
                    state.statuses.remove(&computer);
                    Some((computer, connection))
                })
                .collect()
        };
        for (computer, connection) in expired {
            spawn_disconnect(connection);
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
    /// [`Self::evict`] moves the generation and removes the cache entry in one
    /// critical section; this helper reproduces the two halves out of order to
    /// prove `cached` still refuses a connection from the old generation.
    #[cfg(test)]
    pub(super) fn bump_generation_for_test(&self, computer: Id) {
        let mut state = self.lock_state();
        let generation = state
            .generations
            .get(&computer)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        state.generations.insert(computer, generation);
    }

    /// How many actions hold this Computer's connection (tests only).
    #[cfg(test)]
    pub(super) fn in_use_for_test(&self, computer: Id) -> Option<usize> {
        self.lock_state()
            .connections
            .get(&computer)
            .map(|connection| connection.in_use.load(Ordering::SeqCst))
    }

    /// Whether this Computer currently has a cached connection (tests only).
    #[cfg(test)]
    pub(super) fn has_cached_connection_for_test(&self, computer: Id) -> bool {
        self.lock_state().connections.contains_key(&computer)
    }

    /// Closes the cached connection's slots without removing its entry.
    ///
    /// Reproduces a connection whose slots closed before its cache entry was
    /// removed, which the next acquire must replace rather than reuse.
    #[cfg(test)]
    pub(super) fn close_cached_slots_for_test(&self, computer: Id) {
        if let Some(connection) = self.lock_state().connections.get(&computer) {
            connection.slots.close();
        }
    }

    /// The russh client configuration this pool dials with (tests only).
    #[cfg(test)]
    pub(super) fn client_config_for_test(&self) -> &russh::client::Config {
        &self.config
    }

    /// Whether the cached connection reports its session closed (tests only).
    ///
    /// The client's session task ends shortly after the server disconnects, so
    /// a test waits on this instead of assuming the order of those two tasks.
    #[cfg(test)]
    pub(super) fn cached_connection_closed_for_test(&self, computer: Id) -> bool {
        self.lock_state()
            .connections
            .get(&computer)
            .is_none_or(|connection| connection.is_closed())
    }
}

#[cfg(test)]
impl Connection {
    /// How many actions hold this connection right now (tests only).
    pub(super) fn in_use_for_test(&self) -> usize {
        self.in_use.load(Ordering::SeqCst)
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

/// Why a connection attempt produced no handle, in the two voices it needs.
///
/// The coarse sentence reaches an action, its Model, and a Run's record, where
/// Users who do not own the Computer may read a shared Bot's output. The
/// detailed sentence reaches only the owner-facing [`SshStatus`] and a probe
/// result; the non-owner Computer view redacts those before they leave the
/// state projection.
#[derive(Debug)]
struct SetupFailure {
    /// The sentence an action may show: no host, account, or fingerprint.
    coarse: String,
    /// The sentence the owner-facing status keeps.
    detail: String,
}

impl SetupFailure {
    /// A failure whose one sentence is safe for every reader.
    fn plain(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            coarse: message.clone(),
            detail: message,
        }
    }

    /// A failure an action names coarsely and a status names exactly.
    fn split(coarse: &str, detail: impl Into<String>) -> Self {
        Self {
            coarse: coarse.to_owned(),
            detail: detail.into(),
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
    let deadline = tokio::time::Instant::now() + dial_timeout;
    let mut last_error = None;
    for address in addresses.into_iter().take(8) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            last_error = Some(format!(
                "{host} did not answer within {}s",
                dial_timeout.as_secs()
            ));
            break;
        }
        let stream = match tokio::time::timeout(remaining, TcpStream::connect(address)).await {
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
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            last_error = Some(format!(
                "{host} did not finish the SSH handshake within {}s",
                dial_timeout.as_secs()
            ));
            break;
        }
        let connected = tokio::time::timeout(
            remaining,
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
