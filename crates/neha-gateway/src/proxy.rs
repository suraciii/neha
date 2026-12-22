//! Streaming forwarding, placement, replay checks, and upgraded tunnels.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Extension;
use axum::Router;
use axum::body::{Body, BodyDataStream, Bytes};
use axum::extract::ConnectInfo;
use axum::http::header::{CONNECTION, EXPECT, HOST, TRAILER, TRANSFER_ENCODING, UPGRADE};
use axum::http::{
    HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, Uri, Version, header,
};
use axum::response::{IntoResponse, Response};
use http_body::Body as HttpBody;
use http_body::Frame;
use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use hyper::upgrade::OnUpgrade as HyperOnUpgrade;
use hyper::upgrade::Upgraded;
use hyper_rustls::{ConfigBuilderExt as _, HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::tokio::WithTokioIo;
use hyper_util::rt::{TokioExecutor, TokioTimer};
use neha::cluster::{
    GATEWAY_SIGNATURE_HEADER as SIGNATURE_HEADER, GatewaySignature, OWNER_ADDR_HEADER,
};
use neha::id::Id;
use neha::routing::{RequestTarget, RoutingTopology, classify_request, normalize_domain};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;
use uuid::Uuid;

use crate::config::{
    Config, GatewayDatabaseConfig, PoolGatewayUrl, forwarded_address, trusted_peer,
};
use crate::directory::{ClusterDirectory, ClusterNode, DirectoryError, SpacePlacement};
use crate::rendezvous;

const MAX_UNKNOWN_KEYS: usize = 4_096;
const MAX_WAKE_ATTEMPTS: usize = 4;
const NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(5);
const SPACE_CACHE_TTL: Duration = Duration::from_secs(30);
const MAX_SPACE_CACHE_ENTRIES: usize = 65_536;
/// How many oldest cached placements are evicted together when the cache is
/// full, so a steady stream of new keys does not scan for one victim per key.
const SPACE_CACHE_EVICT_BATCH: usize = 64;
const MAX_REMEMBERED_OWNERS: usize = 65_536;
/// How many oldest remembered owners are evicted together when the table is
/// full, matching [`SpaceCache`]'s batch eviction.
const REMEMBERED_OWNERS_EVICT_BATCH: usize = 64;
/// Maximum number of confirmed-absent Space entries remembered across lookup
/// selectors.
const MAX_ABSENT_SPACES: usize = 1_024;
/// Minimum time a confirmed-absent Space is excluded from stale fallbacks;
/// extended to the configured owner-refresh cooldown when that is longer.
const ABSENT_SPACE_TTL: Duration = Duration::from_secs(30);
/// The least interval between membership refreshes forced by an unresolved
/// Space owner, such as a cold Space on a newly registered Pod.
const OWNER_REFRESH_COOLDOWN: Duration = Duration::from_millis(250);
const TUNNEL_BUFFER: usize = 16 * 1024;
const SNAPSHOT_GRACE: Duration = Duration::from_secs(15);
/// Maximum time a membership read may wait for the routing directory before
/// the refresh fails and releases `refresh_lock`.
const DIRECTORY_READ_TIMEOUT: Duration = Duration::from_secs(5);
/// Static reason returned by [`RunningGateway::wait_fatal`] when the listener
/// task ends unexpectedly.
const LISTENER_EXIT_REASON: &str = "the Gateway listener task exited unexpectedly";
/// Static reason returned by [`RunningGateway::wait_fatal`] when the refresh
/// task ends unexpectedly.
const REFRESH_EXIT_REASON: &str = "the Gateway refresh task exited unexpectedly";
/// The least interval between directory reads triggered by `421` answers.
///
/// A Space handover makes every request to the old Pod misdirect; without a
/// floor a `421` storm would hammer the routing database once per request.
const MISDIRECTED_REFRESH_COOLDOWN: Duration = Duration::from_millis(250);
/// How long shutdown waits for short in-flight HTTP before closing tunnels.
const SHUTDOWN_HTTP_GRACE: Duration = Duration::from_secs(5);
/// How long shutdown waits for a tunnel to reach a WebSocket frame boundary
/// and write its close frame. A frame that cannot finish in this window ends
/// the connection without a close frame instead of corrupting the frame.
const TUNNEL_CLOSE_GRACE: Duration = Duration::from_secs(1);
/// `RFC 6455` close frame: FIN plus opcode 8, a two-byte payload, and the
/// standard `1012` (`Service Restart`) status code. It may only start a fresh
/// frame, so [`copy_to_client`] waits for a frame boundary first.
const WS_RESTART_CLOSE_FRAME: [u8; 4] = [0x88, 0x02, 0x03, 0xF4];
/// First wait before a root-upstream connect retry, in milliseconds.
const ROOT_CONNECT_RETRY_BASE_MS: u64 = 15;
/// Jitter added to the root-upstream connect retry, in milliseconds.
const ROOT_CONNECT_RETRY_JITTER_MS: u64 = 35;
/// Marks a request that already crossed one compute-pool boundary.
const POOL_FORWARDED_HEADER: &str = "x-neha-pool-forwarded";
type BoxRead = Pin<Box<dyn AsyncRead + Send>>;
type BoxWrite = Pin<Box<dyn AsyncWrite + Send>>;

/// Starting or running the Gateway failed.
#[derive(Debug, Error)]
pub enum GatewayError {
    /// The Gateway was built without PostgreSQL support.
    #[error("neha-gateway requires the postgres feature")]
    PostgresFeature,
    /// The routing directory could not be read.
    #[error(transparent)]
    Directory(#[from] DirectoryError),
    /// The listener could not be served.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// One running Gateway listener.
pub struct RunningGateway {
    /// The address the listener bound.
    pub addr: SocketAddr,
    state: Arc<State>,
    server: JoinHandle<()>,
    refresh: JoinHandle<()>,
    /// Whether [`RunningGateway::wait_fatal`] already awaited that task.
    server_exited: bool,
    /// Whether [`RunningGateway::wait_fatal`] already awaited that task.
    refresh_exited: bool,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
}

impl RunningGateway {
    /// Refreshes the routing directory immediately.
    pub async fn refresh(&self) -> Result<(), DirectoryError> {
        self.state.refresh().await
    }

    /// Resolves with a static reason when the listener or the routing
    /// directory refresh task stops unexpectedly.
    ///
    /// Both `Ok` and panic outcomes are fatal: a healthy task runs until
    /// [`RunningGateway::shutdown`] sets draining and stops it. Observe this
    /// once; the consumed task handle is skipped by `shutdown`.
    pub async fn wait_fatal(&mut self) -> &'static str {
        enum Exited {
            Server,
            Refresh,
        }
        let exited = {
            let server = &mut self.server;
            let refresh = &mut self.refresh;
            tokio::select! {
                _ = server => Exited::Server,
                _ = refresh => Exited::Refresh,
            }
        };
        match exited {
            Exited::Server => {
                self.server_exited = true;
                LISTENER_EXIT_REASON
            }
            Exited::Refresh => {
                self.refresh_exited = true;
                REFRESH_EXIT_REASON
            }
        }
    }

    /// Stops background refreshes for deterministic freshness tests.
    #[cfg(feature = "test-support")]
    pub fn pause_refresh_for_test(&self) {
        self.state.refresh_paused.store(true, Ordering::SeqCst);
    }

    /// Ages the cached snapshot for deterministic freshness tests.
    #[cfg(feature = "test-support")]
    pub fn age_snapshot_for_test(&self, age: Duration) {
        let snapshot = Arc::clone(
            &self
                .state
                .snapshot
                .read()
                .expect("Gateway snapshot lock")
                .snapshot,
        );
        let aged = Instant::now() - age;
        *self.state.snapshot.write().expect("Gateway snapshot lock") = SnapshotCell {
            snapshot,
            fetched_at: aged,
        };
    }

    /// Ages every cached Space placement for deterministic cache-expiry tests.
    #[cfg(feature = "test-support")]
    pub fn age_space_cache_for_test(&self, age: Duration) {
        self.state
            .space_cache
            .lock()
            .expect("Gateway space cache")
            .age(age);
        let mut owner_refresh = self
            .state
            .owner_refresh
            .lock()
            .expect("Gateway owner refresh state");
        if let Some(completed) = owner_refresh.last_completed.as_mut() {
            *completed -= age;
        }
    }

    /// Sets the minimum interval between `421`-triggered directory refreshes.
    #[cfg(feature = "test-support")]
    pub fn set_misdirected_refresh_cooldown_for_test(&self, cooldown: Duration) {
        self.state
            .misdirected_cooldown_ms
            .store(duration_millis(cooldown), Ordering::SeqCst);
    }

    /// Sets the minimum interval between membership refreshes triggered by an
    /// unresolved Space owner.
    #[cfg(feature = "test-support")]
    pub fn set_owner_refresh_cooldown_for_test(&self, cooldown: Duration) {
        self.state
            .owner_refresh_cooldown_ms
            .store(duration_millis(cooldown), Ordering::SeqCst);
    }

    /// Returns how many requests are waiting on the membership refresh lock.
    #[cfg(feature = "test-support")]
    pub fn refresh_waiters_for_test(&self) -> usize {
        self.state.refresh_waiters.load(Ordering::SeqCst)
    }

    /// Sets the root-upstream connect retry delay for deterministic tests.
    #[cfg(feature = "test-support")]
    pub fn set_root_connect_retry_delay_for_test(&self, delay: Duration) {
        self.state
            .root_retry_delay_ms
            .store(duration_millis(delay), Ordering::SeqCst);
    }

    /// Marks the Gateway as draining while the listener still answers probes.
    #[cfg(feature = "test-support")]
    pub fn begin_draining_for_test(&self) {
        self.state.draining.store(true, Ordering::SeqCst);
    }

    /// Stops accepting new HTTP, lets short in-flight requests finish, then
    /// closes every upgraded tunnel with a standard `1012` frame at a
    /// WebSocket frame boundary before exit (bounded by the tunnel close grace).
    pub async fn shutdown(mut self) {
        self.state.draining.store(true, Ordering::SeqCst);
        let _ = self.shutdown_tx.send(true);
        if !self.server_exited
            && tokio::time::timeout(SHUTDOWN_HTTP_GRACE, &mut self.server)
                .await
                .is_err()
        {
            // A streamed response outlived the release window. Stop waiting for
            // it so the release still finishes in bounded time.
            self.server.abort();
            let _ = self.server.await;
        }
        if !self.refresh_exited {
            self.refresh.abort();
            let _ = self.refresh.await;
        }
        let _ = self.state.tunnel_shutdown.send(true);
        let mut tunnels = self
            .state
            .tunnels
            .lock()
            .expect("Gateway tunnel registry")
            .take()
            .expect("the Gateway tunnel registry exists");
        let deadline = Instant::now() + TUNNEL_CLOSE_GRACE;
        loop {
            match tokio::time::timeout_at(deadline, tunnels.join_next()).await {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    tunnels.shutdown().await;
                    break;
                }
            }
        }
    }
}

/// Serves the Gateway using a validated PostgreSQL directory configuration.
pub async fn serve(
    config: Config,
    database: GatewayDatabaseConfig,
    listener: TcpListener,
) -> Result<RunningGateway, GatewayError> {
    #[cfg(feature = "postgres")]
    {
        let directory = crate::PostgresDirectory::connect_with_config_and_compute_pools(
            &database,
            &config.local_compute_pools,
        )
        .await?;
        start(config, listener, Arc::new(directory), None).await
    }
    #[cfg(not(feature = "postgres"))]
    {
        let _ = (config, database, listener);
        Err(GatewayError::PostgresFeature)
    }
}

/// Serves the Gateway with an injected routing directory.
#[cfg(feature = "test-support")]
pub async fn serve_with_directory(
    config: Config,
    listener: TcpListener,
    directory: Arc<dyn ClusterDirectory>,
) -> Result<RunningGateway, GatewayError> {
    start(config, listener, directory, None).await
}

/// Serves the Gateway with an injected routing directory and TLS client
/// configuration for deterministic HTTPS compute-pool forwarding tests.
#[cfg(feature = "test-support")]
pub async fn serve_with_directory_and_tls(
    config: Config,
    listener: TcpListener,
    directory: Arc<dyn ClusterDirectory>,
    tls: rustls::ClientConfig,
) -> Result<RunningGateway, GatewayError> {
    start(config, listener, directory, Some(tls)).await
}

async fn start(
    config: Config,
    listener: TcpListener,
    directory: Arc<dyn ClusterDirectory>,
    tls: Option<rustls::ClientConfig>,
) -> Result<RunningGateway, GatewayError> {
    let state = Arc::new(State::new(config, directory, tls).await?);
    let addr = listener.local_addr()?;
    let router = Router::new()
        .fallback(handle)
        .layer(Extension(state.clone()))
        .into_make_service_with_connect_info::<SocketAddr>();
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let server_state = Arc::clone(&state);
    let server = tokio::spawn(async move {
        let _exit = TaskExitGuard::new(
            Arc::clone(&server_state),
            "gateway.listener_exited",
            "the Gateway listener task stopped unexpectedly",
        );
        let graceful = axum::serve(listener, router).with_graceful_shutdown(async move {
            let _ = shutdown_rx.wait_for(|shutdown| *shutdown).await;
        });
        if let Err(error) = graceful.await {
            tracing::error!(
                target: "neha::gateway",
                event = "gateway.serve_failed",
                error = %error,
                "the Gateway listener stopped"
            );
        }
    });
    let refresh_state = Arc::clone(&state);
    let mut refresh_interval = tokio::time::interval(refresh_state.config.refresh_interval);
    refresh_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // State::new already read the first snapshot.
    refresh_interval.tick().await;
    let refresh = tokio::spawn(async move {
        let _exit = TaskExitGuard::new(
            Arc::clone(&refresh_state),
            "gateway.refresh_exited",
            "the Gateway refresh task stopped unexpectedly",
        );
        loop {
            refresh_interval.tick().await;
            if let Err(error) = refresh_state.refresh_nodes().await {
                tracing::warn!(
                    target: "neha::gateway",
                    event = "gateway.directory_refresh_failed",
                    error = %error,
                    "the Cluster routing directory could not be refreshed"
                );
            }
        }
    });
    Ok(RunningGateway {
        addr,
        state,
        server,
        refresh,
        server_exited: false,
        refresh_exited: false,
        shutdown_tx,
    })
}

/// Marks the Gateway fatal and logs when a background task ends unexpectedly.
///
/// A normal shutdown sets `draining` before stopping either task, so the guard
/// stays silent then. A panic unwinds through this guard before the join
/// handle reports the failure.
struct TaskExitGuard {
    state: Arc<State>,
    event: &'static str,
    message: &'static str,
}

impl TaskExitGuard {
    fn new(state: Arc<State>, event: &'static str, message: &'static str) -> Self {
        Self {
            state,
            event,
            message,
        }
    }
}

impl Drop for TaskExitGuard {
    fn drop(&mut self) {
        if self.state.draining.load(Ordering::SeqCst) {
            return;
        }
        self.state.internal_fatal.store(true, Ordering::SeqCst);
        tracing::error!(
            target: "neha::gateway",
            event = self.event,
            "{}",
            self.message
        );
    }
}

struct SnapshotCell {
    snapshot: Arc<NodeSnapshot>,
    fetched_at: Instant,
}

/// The live Pod membership used to resolve Space owners.
struct NodeSnapshot {
    nodes: Vec<ClusterNode>,
}

impl NodeSnapshot {
    fn node(&self, compute_pool: &str, addr: SocketAddr) -> Option<&ClusterNode> {
        self.nodes
            .iter()
            .find(|node| node.addr == addr && node.compute_pool == compute_pool)
    }

    fn node_by_pod(&self, compute_pool: &str, pod_id: Uuid) -> Option<&ClusterNode> {
        self.nodes
            .iter()
            .find(|node| node.pod_id == pod_id && node.compute_pool == compute_pool)
    }
}

/// Builds the production HTTPS client configuration from the platform's native
/// root certificates.
///
/// Certificate verification is never disabled: if the platform trust store
/// cannot be loaded, HTTPS upstreams fail closed against an empty root store
/// instead of preventing plain HTTP routing from starting.
fn default_tls_client_config() -> rustls::ClientConfig {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let builder = || {
        let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("aws-lc-rs supports the default TLS protocol versions")
    };
    match builder().with_native_roots() {
        Ok(builder) => builder.with_no_client_auth(),
        Err(error) => {
            tracing::warn!(
                target: "neha::gateway",
                event = "gateway.tls.native_roots_unavailable",
                error = %error,
                "native root certificates could not be loaded; HTTPS upstreams will fail certificate verification"
            );
            builder()
                .with_root_certificates(rustls::RootCertStore::empty())
                .with_no_client_auth()
        }
    }
}

struct CachedOwner {
    addr: SocketAddr,
    expires_at: Instant,
}

#[derive(Clone)]
struct CachedPlacement {
    placement: SpacePlacement,
    started_at: Instant,
    fetched_at: Instant,
    expires_at: Instant,
}

impl CachedPlacement {
    #[cfg(any(test, feature = "test-support"))]
    fn age(&mut self, age: Duration) {
        self.started_at -= age;
        self.fetched_at -= age;
        self.expires_at -= age;
    }
}

/// Bounded, short-lived Space placements split by lookup key.
///
/// Public and SingleOrigin traffic looks up by address; internal control looks
/// up by identifier without filtering deleted or disabled Spaces. Both tables
/// expire entries after [`SPACE_CACHE_TTL`], and the cache holds at most
/// [`MAX_SPACE_CACHE_ENTRIES`] entries across both tables. When full it first
/// drops expired entries and then evicts a small batch of the oldest entries
/// by fetch time, so an unbounded stream of addresses can never grow memory
/// without bound and a burst of new keys does not discard every hot entry.
#[derive(Default)]
struct SpaceCache {
    by_address: HashMap<String, CachedPlacement>,
    by_id: HashMap<Id, CachedPlacement>,
    /// Maps an id cached through its address back to that address, so a `421`
    /// can evict exactly one Space from both tables.
    addresses: HashMap<Id, String>,
}

impl SpaceCache {
    fn peek_by_address(&mut self, address: &str, now: Instant) -> Option<CachedPlacement> {
        if self
            .by_address
            .get(address)
            .is_some_and(|entry| entry.expires_at <= now)
        {
            self.remove_address(address);
            return None;
        }
        self.by_address.get(address).cloned()
    }

    fn peek_by_id(&mut self, id: Id, now: Instant) -> Option<CachedPlacement> {
        if self
            .by_id
            .get(&id)
            .is_some_and(|entry| entry.expires_at <= now)
        {
            self.by_id.remove(&id);
            return None;
        }
        self.by_id.get(&id).cloned()
    }

    fn insert_address(
        &mut self,
        address: &str,
        placement: SpacePlacement,
        started_at: Instant,
        fetched_at: Instant,
        ttl: Duration,
    ) {
        let id = placement.id;
        if let Some(previous) = self.by_address.remove(address) {
            let previous_id = previous.placement.id;
            if previous_id != id
                && self
                    .addresses
                    .get(&previous_id)
                    .is_some_and(|mapped| mapped.as_str() == address)
            {
                self.addresses.remove(&previous_id);
            }
        }
        if let Some(previous) = self.addresses.get(&id).cloned()
            && previous.as_str() != address
        {
            self.by_address.remove(&previous);
        }
        self.ensure_capacity(fetched_at);
        self.by_address.insert(
            address.to_owned(),
            CachedPlacement {
                placement,
                started_at,
                fetched_at,
                expires_at: fetched_at + ttl,
            },
        );
        self.addresses.insert(id, address.to_owned());
    }

    fn insert_id(
        &mut self,
        placement: SpacePlacement,
        started_at: Instant,
        fetched_at: Instant,
        ttl: Duration,
    ) {
        let id = placement.id;
        if !self.by_id.contains_key(&id) {
            self.ensure_capacity(fetched_at);
        }
        if let Some(address) = self.addresses.get(&id).cloned() {
            if placement.active {
                if let Some(entry) = self.by_address.get_mut(&address) {
                    entry.placement = placement.clone();
                    entry.started_at = started_at;
                    entry.fetched_at = fetched_at;
                    entry.expires_at = fetched_at + ttl;
                }
            } else {
                self.by_address.remove(&address);
                self.addresses.remove(&id);
            }
        }
        self.by_id.insert(
            id,
            CachedPlacement {
                placement,
                started_at,
                fetched_at,
                expires_at: fetched_at + ttl,
            },
        );
    }

    fn set_owner(&mut self, id: Id, owner: SocketAddr, owner_pod: Option<Uuid>) {
        if let Some(entry) = self.by_id.get_mut(&id) {
            entry.placement.owner = Some(owner);
            entry.placement.owner_pod = owner_pod;
        }
        if let Some(address) = self.addresses.get(&id).cloned()
            && let Some(entry) = self.by_address.get_mut(&address)
        {
            entry.placement.owner = Some(owner);
            entry.placement.owner_pod = owner_pod;
        }
    }

    /// Drops one Space from both lookup tables without touching other Spaces.
    fn invalidate(&mut self, id: Id, selector: SpaceSelector<'_>) {
        if let SpaceSelector::Address(address) = selector
            && let Some(entry) = self.by_address.remove(address)
        {
            let entry_id = entry.placement.id;
            self.addresses.remove(&entry_id);
            self.by_id.remove(&entry_id);
        }
        self.forget_id(id);
    }

    /// Drops an address lookup result that no longer resolves to an active Space.
    fn forget_address(&mut self, address: &str) {
        let id = self
            .by_address
            .remove(address)
            .map(|entry| entry.placement.id)
            .or_else(|| {
                self.addresses
                    .iter()
                    .find_map(|(id, mapped)| (mapped.as_str() == address).then_some(*id))
            });
        let Some(id) = id else {
            return;
        };
        if self
            .addresses
            .get(&id)
            .is_some_and(|mapped| mapped.as_str() == address)
        {
            self.addresses.remove(&id);
        }
        self.by_id.remove(&id);
    }

    fn forget_id(&mut self, id: Id) {
        self.by_id.remove(&id);
        if let Some(address) = self.addresses.remove(&id) {
            self.by_address.remove(&address);
        }
    }

    fn clear(&mut self) {
        self.by_address.clear();
        self.by_id.clear();
        self.addresses.clear();
    }

    fn ensure_capacity(&mut self, now: Instant) {
        if self.by_address.len() + self.by_id.len() < MAX_SPACE_CACHE_ENTRIES {
            return;
        }
        self.prune_expired(now);
        if self.by_address.len() + self.by_id.len() >= MAX_SPACE_CACHE_ENTRIES {
            self.evict_oldest(SPACE_CACHE_EVICT_BATCH);
        }
    }

    fn prune_expired(&mut self, now: Instant) {
        self.by_address.retain(|_, entry| entry.expires_at > now);
        self.by_id.retain(|_, entry| entry.expires_at > now);
        let by_address = &self.by_address;
        self.addresses
            .retain(|_, address| by_address.contains_key(address));
    }

    fn evict_oldest(&mut self, limit: usize) {
        enum EntryKey {
            Address(String),
            Id(Id),
        }
        let mut candidates: Vec<(Instant, EntryKey)> =
            Vec::with_capacity(self.by_address.len() + self.by_id.len());
        for (address, entry) in &self.by_address {
            candidates.push((entry.fetched_at, EntryKey::Address(address.clone())));
        }
        for (id, entry) in &self.by_id {
            candidates.push((entry.fetched_at, EntryKey::Id(*id)));
        }
        let evict = limit.min(candidates.len());
        if evict == 0 {
            return;
        }
        if evict < candidates.len() {
            candidates.select_nth_unstable_by_key(evict, |entry| entry.0);
        }
        for (_, key) in candidates.into_iter().take(evict) {
            match key {
                EntryKey::Address(address) => self.remove_address(&address),
                EntryKey::Id(id) => {
                    self.by_id.remove(&id);
                }
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn age(&mut self, age: Duration) {
        for entry in self.by_address.values_mut() {
            entry.age(age);
        }
        for entry in self.by_id.values_mut() {
            entry.age(age);
        }
    }

    fn remove_address(&mut self, address: &str) {
        if let Some(entry) = self.by_address.remove(address) {
            let id = entry.placement.id;
            if self
                .addresses
                .get(&id)
                .is_some_and(|mapped| mapped.as_str() == address)
            {
                self.addresses.remove(&id);
            }
        }
    }
}

/// Cooldown state for `421`-triggered directory reads.
///
/// Failed reads share a global cooldown so a failing database is never hammered
/// during a rollout or outage. Successful reads are keyed by
/// `(space_id, selector, pod)` so a handover on one Space or Pod never
/// suppresses the refresh for another Space or Pod draining inside the same
/// window (for example under `maxSurge: 100%`), while a `421` storm against the
/// same Space selector on the same stale Pod shares one read. Address and id
/// lookups are separate keys because an absent active address only means the
/// queried address is not currently routable (the Space may be disabled or
/// soft-deleted), whereas an absent id means the Space row is gone. The
/// `space_id` component keeps a reused address from inheriting an old Space's
/// cooldown. Each entry also remembers whether the shared read found its
/// queried selector absent so a cooldown cache miss reports `NotFound` only for
/// the same Space and selector that was actually queried.
#[derive(Default)]
struct MisdirectedCooldown {
    last_failure: Option<FailedMisdirectedRefresh>,
    per_source: HashMap<(Id, OwnedSpaceSelector, SocketAddr), MisdirectedCooldownEntry>,
}

struct MisdirectedCooldownEntry {
    at: Instant,
    /// Whether the shared read found its queried selector absent.
    not_found: bool,
}

struct FailedMisdirectedRefresh {
    attempted_at: Instant,
    message: String,
}

/// A queried selector an authoritative directory read found absent.
///
/// An address-keyed record means only that the public address is not currently
/// routable (disabled or soft-deleted included); it never implies the Space row
/// itself is gone.
struct AbsentSpace {
    expires_at: Instant,
    /// The Space id behind an address-keyed absence, when known.
    space_id: Option<Id>,
}

/// Single-flight state for membership refreshes forced by an unresolved owner.
///
/// `last_completed` is recorded after the attempt finishes (success or
/// failure), so a slow directory read cannot outrun the cooldown and let
/// queued or subsequent requests query again. Requests that were already
/// waiting for `refresh_lock` reuse a completion that happened after they
/// arrived.
///
/// Absence is one-way: a missing id proves the Space row does not exist (and
/// so its public address is absent too), while a missing active address may
/// merely be a disabled or soft-deleted Space whose owner must still be
/// reachable for internal control. Records are therefore keyed by the
/// selector actually queried, and one Space's refresh never forgets another
/// Space's confirmed absence.
#[derive(Default)]
struct OwnerRefreshState {
    last_completed: Option<Instant>,
    last_failure: Option<String>,
    absent: HashMap<OwnedSpaceSelector, AbsentSpace>,
}

impl OwnerRefreshState {
    fn prune_absent(&mut self, now: Instant) {
        self.absent.retain(|_, entry| entry.expires_at > now);
    }

    fn insert_absent(
        &mut self,
        key: OwnedSpaceSelector,
        space_id: Option<Id>,
        expires_at: Instant,
        now: Instant,
    ) {
        if !self.absent.contains_key(&key) && self.absent.len() >= MAX_ABSENT_SPACES {
            self.prune_absent(now);
            if self.absent.len() >= MAX_ABSENT_SPACES
                && let Some(oldest) = self
                    .absent
                    .iter()
                    .min_by_key(|(_, entry)| entry.expires_at)
                    .map(|(key, _)| key.clone())
            {
                self.absent.remove(&oldest);
            }
        }
        self.absent.insert(
            key,
            AbsentSpace {
                expires_at,
                space_id,
            },
        );
    }

    /// Remembers an authoritatively absent queried selector.
    ///
    /// Only the queried selector is recorded. An address-keyed absence keeps
    /// the known Space id so a later active placement can clear it, but never
    /// creates an id alias that would block internal control.
    fn record_absent(
        &mut self,
        selector: SpaceSelector<'_>,
        fallback: Option<&SpacePlacement>,
        now: Instant,
        ttl: Duration,
    ) {
        self.prune_absent(now);
        let expires_at = now + ttl;
        let space_id = match selector {
            SpaceSelector::Id(id) => Some(id),
            SpaceSelector::Address(_) => fallback.map(|placement| placement.id),
        };
        self.insert_absent(
            OwnedSpaceSelector::from(selector),
            space_id,
            expires_at,
            now,
        );
    }

    /// Clears absence records for a Space a refresh found.
    ///
    /// An active placement clears the current selector, its id record, and
    /// every address record carrying that Space id. An inactive placement
    /// clears only the id record: an id lookup may return a disabled or
    /// soft-deleted Space, and it must never make that Space publicly
    /// routable again.
    fn clear_absent(
        &mut self,
        selector: SpaceSelector<'_>,
        placement: &SpacePlacement,
        now: Instant,
    ) {
        self.prune_absent(now);
        let id_key = OwnedSpaceSelector::Id(placement.id);
        if !placement.active {
            self.absent.remove(&id_key);
            return;
        }
        let selector_key = OwnedSpaceSelector::from(selector);
        self.absent.retain(|key, entry| {
            *key != selector_key && *key != id_key && entry.space_id != Some(placement.id)
        });
    }

    /// Returns whether the current selector names a recently confirmed-absent
    /// Space.
    ///
    /// An id lookup trusts only an id-keyed absence. An address lookup trusts
    /// its own address record or, when the fallback placement names the Space
    /// id, an id-keyed absence: a missing Space row necessarily lacks its
    /// public address too.
    fn is_absent(
        &mut self,
        selector: SpaceSelector<'_>,
        fallback: Option<&SpacePlacement>,
        now: Instant,
    ) -> bool {
        self.prune_absent(now);
        match selector {
            SpaceSelector::Id(id) => self.absent.contains_key(&OwnedSpaceSelector::Id(id)),
            SpaceSelector::Address(address) => {
                self.absent
                    .contains_key(&OwnedSpaceSelector::Address(address.to_owned()))
                    || fallback.is_some_and(|placement| {
                        self.absent
                            .contains_key(&OwnedSpaceSelector::Id(placement.id))
                    })
            }
        }
    }
}

/// How a `421`-triggered placement refresh resolved.
enum MisdirectedRefresh {
    /// The directory (or a fresher cached read) names the current placement.
    Found(SpacePlacement),
    /// An authoritative directory read (or its selector-scoped cooldown)
    /// confirmed the queried selector absent. For an address lookup this may
    /// only mean the Space is disabled or soft-deleted; it never implies the
    /// Space row is gone, and the record applies only to the same selector.
    NotFound,
    /// A shared cooldown suppressed the read and the placement cache was empty;
    /// the already-known placement must still be used to retry.
    CooldownCacheMiss,
}

impl MisdirectedCooldown {
    fn record(
        &mut self,
        key: (Id, OwnedSpaceSelector, SocketAddr),
        now: Instant,
        cooldown: Duration,
        not_found: bool,
    ) {
        self.last_failure = None;
        self.per_source
            .retain(|_, entry| now.saturating_duration_since(entry.at) < cooldown);
        if cooldown.is_zero() {
            return;
        }
        if !self.per_source.contains_key(&key)
            && self.per_source.len() >= MAX_UNKNOWN_KEYS
            && let Some(oldest) = self
                .per_source
                .iter()
                .min_by_key(|(_, entry)| entry.at)
                .map(|(key, _)| key.clone())
        {
            self.per_source.remove(&oldest);
        }
        self.per_source
            .insert(key, MisdirectedCooldownEntry { at: now, not_found });
    }

    fn record_success(
        &mut self,
        key: (Id, OwnedSpaceSelector, SocketAddr),
        now: Instant,
        cooldown: Duration,
    ) {
        self.record(key, now, cooldown, false);
    }

    fn record_not_found(
        &mut self,
        key: (Id, OwnedSpaceSelector, SocketAddr),
        now: Instant,
        cooldown: Duration,
    ) {
        self.record(key, now, cooldown, true);
    }
}

struct State {
    config: Config,
    directory: Arc<dyn ClusterDirectory>,
    signature: GatewaySignature,
    client: Client<HttpsConnector<HttpConnector>, Body>,
    snapshot: std::sync::RwLock<SnapshotCell>,
    refresh_lock: tokio::sync::Mutex<()>,
    misdirected_cooldown: Mutex<MisdirectedCooldown>,
    misdirected_cooldown_ms: AtomicU64,
    owner_refresh: Mutex<OwnerRefreshState>,
    owner_refresh_cooldown_ms: AtomicU64,
    owners: Mutex<HashMap<Id, CachedOwner>>,
    space_cache: Mutex<SpaceCache>,
    root_counter: AtomicUsize,
    root_retry_counter: AtomicU64,
    root_retry_delay_ms: AtomicU64,
    pool_forward_counters: Mutex<HashMap<String, usize>>,
    unknown: Mutex<UnknownLimiter>,
    negative: Mutex<NegativeCache>,
    tunnels: Mutex<Option<JoinSet<()>>>,
    tunnel_shutdown: tokio::sync::watch::Sender<bool>,
    draining: AtomicBool,
    /// Set when the listener or refresh task ends outside a graceful shutdown.
    internal_fatal: AtomicBool,
    #[cfg(feature = "test-support")]
    refresh_paused: AtomicBool,
    #[cfg(feature = "test-support")]
    refresh_waiters: AtomicUsize,
}

impl State {
    async fn new(
        config: Config,
        directory: Arc<dyn ClusterDirectory>,
        tls: Option<rustls::ClientConfig>,
    ) -> Result<Self, DirectoryError> {
        let config = Config {
            domain: normalize_domain(&config.domain),
            ..config
        };
        let mut nodes = directory.nodes_snapshot().await?;
        nodes.retain(|node| config.local_compute_pools.contains(&node.compute_pool));
        let snapshot = Arc::new(NodeSnapshot { nodes });
        let fetched_at = Instant::now();
        let signature = GatewaySignature::new(config.secret.clone());
        let tls_config = tls.unwrap_or_else(default_tls_client_config);
        let mut connector = HttpConnector::new();
        connector.enforce_http(false);
        connector.set_connect_timeout(Some(config.connect_timeout));
        connector.set_nodelay(true);
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(tls_config)
            .https_or_http()
            .enable_http1()
            .wrap_connector(connector);
        // Bound idle HTTP pool entries per upstream host and retire them
        // quickly; upgraded WebSocket tunnels are detached from the pool, so
        // this only trims reusable request connections.
        let client = Client::builder(TokioExecutor::new())
            .pool_timer(TokioTimer::new())
            .pool_max_idle_per_host(64)
            .pool_idle_timeout(Duration::from_secs(30))
            .build(connector);
        Ok(Self {
            config,
            directory,
            signature,
            client,
            snapshot: std::sync::RwLock::new(SnapshotCell {
                snapshot,
                fetched_at,
            }),
            refresh_lock: tokio::sync::Mutex::new(()),
            misdirected_cooldown: Mutex::new(MisdirectedCooldown::default()),
            misdirected_cooldown_ms: AtomicU64::new(duration_millis(MISDIRECTED_REFRESH_COOLDOWN)),
            owner_refresh: Mutex::new(OwnerRefreshState::default()),
            owner_refresh_cooldown_ms: AtomicU64::new(duration_millis(OWNER_REFRESH_COOLDOWN)),
            owners: Mutex::new(HashMap::new()),
            space_cache: Mutex::new(SpaceCache::default()),
            root_counter: AtomicUsize::new(0),
            root_retry_counter: AtomicU64::new(0),
            root_retry_delay_ms: AtomicU64::new(0),
            pool_forward_counters: Mutex::new(HashMap::new()),
            unknown: Mutex::new(UnknownLimiter::default()),
            negative: Mutex::new(NegativeCache::default()),
            tunnels: Mutex::new(Some(JoinSet::new())),
            tunnel_shutdown: tokio::sync::watch::channel(false).0,
            draining: AtomicBool::new(false),
            internal_fatal: AtomicBool::new(false),
            #[cfg(feature = "test-support")]
            refresh_paused: AtomicBool::new(false),
            #[cfg(feature = "test-support")]
            refresh_waiters: AtomicUsize::new(0),
        })
    }

    fn snapshot(&self) -> Result<Arc<NodeSnapshot>, StatusCode> {
        let cell = self.snapshot.read().expect("Gateway snapshot lock");
        if snapshot_expired(cell.fetched_at, Instant::now()) {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        Ok(Arc::clone(&cell.snapshot))
    }

    fn snapshot_fetched_at(&self) -> Instant {
        self.snapshot
            .read()
            .expect("Gateway snapshot lock")
            .fetched_at
    }

    async fn fetch_nodes(&self) -> Result<Arc<NodeSnapshot>, DirectoryError> {
        let mut nodes =
            tokio::time::timeout(DIRECTORY_READ_TIMEOUT, self.directory.nodes_snapshot())
                .await
                .map_err(|_| DirectoryError("Gateway routing directory timed out".to_owned()))??;
        nodes.retain(|node| self.config.local_compute_pools.contains(&node.compute_pool));
        let snapshot = Arc::new(NodeSnapshot { nodes });
        let fetched_at = Instant::now();
        self.misdirected_cooldown
            .lock()
            .expect("Gateway misdirected cooldown")
            .last_failure = None;
        *self.snapshot.write().expect("Gateway snapshot lock") = SnapshotCell {
            snapshot: Arc::clone(&snapshot),
            fetched_at,
        };
        Ok(snapshot)
    }

    /// Refreshes the live Pod membership without dropping Space placements.
    async fn refresh_nodes(&self) -> Result<(), DirectoryError> {
        #[cfg(feature = "test-support")]
        if self.refresh_paused.load(Ordering::SeqCst) {
            return Ok(());
        }
        let before = self.snapshot_fetched_at();
        let _refresh = self.refresh_lock.lock().await;
        if self.snapshot_fetched_at() > before {
            return Ok(());
        }
        self.fetch_nodes().await.map(|_| ())
    }

    /// Refreshes membership and drops cached placements for a manual refresh.
    async fn refresh(&self) -> Result<(), DirectoryError> {
        #[cfg(feature = "test-support")]
        if self.refresh_paused.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.refresh_nodes().await?;
        self.space_cache
            .lock()
            .expect("Gateway space cache")
            .clear();
        self.negative
            .lock()
            .expect("Gateway negative cache")
            .clear();
        *self
            .owner_refresh
            .lock()
            .expect("Gateway owner refresh state") = OwnerRefreshState::default();
        Ok(())
    }

    fn peek_cached(&self, selector: SpaceSelector<'_>, now: Instant) -> Option<CachedPlacement> {
        let mut cache = self.space_cache.lock().expect("Gateway space cache");
        match selector {
            SpaceSelector::Address(address) => cache.peek_by_address(address, now),
            SpaceSelector::Id(id) => cache.peek_by_id(id, now),
        }
    }

    fn cached_space(&self, selector: SpaceSelector<'_>, now: Instant) -> Option<SpacePlacement> {
        self.peek_cached(selector, now).map(|entry| entry.placement)
    }

    /// Resolves one Space placement from the bounded cache or the directory.
    ///
    /// A fresh lookup bypasses the cache and replaces (or removes) the cached
    /// entry for its key. Address lookups only return active, non-deleted
    /// Spaces; identifier lookups also return disabled and deleted Spaces so
    /// internal control can drain their owners.
    async fn lookup_space(
        &self,
        selector: SpaceSelector<'_>,
        fresh: bool,
    ) -> Result<Option<SpacePlacement>, DirectoryError> {
        if !fresh && let Some(placement) = self.cached_space(selector, Instant::now()) {
            return Ok(Some(placement));
        }
        let started_at = Instant::now();
        let result = match selector {
            SpaceSelector::Address(address) => {
                self.directory.lookup_space_by_address(address).await
            }
            SpaceSelector::Id(id) => self.directory.lookup_space_by_id(id).await,
        };
        let fetched_at = Instant::now();
        {
            let mut cache = self.space_cache.lock().expect("Gateway space cache");
            match selector {
                SpaceSelector::Address(address) => match &result {
                    Ok(Some(placement)) => cache.insert_address(
                        address,
                        placement.clone(),
                        started_at,
                        fetched_at,
                        SPACE_CACHE_TTL,
                    ),
                    Ok(None) => cache.forget_address(address),
                    Err(_) => {}
                },
                SpaceSelector::Id(id) => match &result {
                    Ok(Some(placement)) => {
                        cache.insert_id(placement.clone(), started_at, fetched_at, SPACE_CACHE_TTL)
                    }
                    Ok(None) => cache.forget_id(id),
                    Err(_) => {}
                },
            }
        }
        if let Ok(Some(placement)) = &result {
            if let SpaceSelector::Address(address) = selector {
                self.negative
                    .lock()
                    .expect("Gateway negative cache")
                    .remove(address);
            }
            self.owner_refresh
                .lock()
                .expect("Gateway owner refresh state")
                .clear_absent(selector, placement, fetched_at);
        }
        result
    }

    fn invalidate_cached_space(&self, selector: SpaceSelector<'_>, space_id: Id) {
        self.space_cache
            .lock()
            .expect("Gateway space cache")
            .invalidate(space_id, selector);
        self.forget_owner(space_id);
    }

    /// Reads the directory after a `421` without letting an unrelated Space,
    /// Pod, or cached placement suppress it.
    ///
    /// All directory reads serialize on `refresh_lock`. A cached placement
    /// whose read started strictly after `misdirected_at`, or that arrived
    /// after `before_snapshot` and already resolves this Space away from
    /// `answered`, is reused without another query. Otherwise the failing
    /// Space's single cache key is evicted, membership is refreshed, and its
    /// placement is read again. A failed read is shared globally for the
    /// cooldown so a failing database is never hammered, while successful
    /// reads are rate-limited per `(space_id, selector, answered)`. An
    /// authoritative `Ok(None)` is returned as [`MisdirectedRefresh::NotFound`].
    /// A shared cooldown that suppresses the read with an empty cache returns
    /// [`MisdirectedRefresh::NotFound`] only when its shared read found the
    /// current Space's selector absent, or [`MisdirectedRefresh::CooldownCacheMiss`]
    /// otherwise so a live Space (or the other selector of the same Space) is
    /// never misreported as missing.
    #[allow(clippy::too_many_arguments)]
    async fn refresh_after_misdirected(
        &self,
        selector: SpaceSelector<'_>,
        space_id: Id,
        answered: SocketAddr,
        before_snapshot: Instant,
        misdirected_at: Instant,
        reported_owner: Option<SocketAddr>,
    ) -> Result<MisdirectedRefresh, DirectoryError> {
        #[cfg(feature = "test-support")]
        if self.refresh_paused.load(Ordering::SeqCst) {
            return Ok(self.cached_space(selector, Instant::now()).map_or(
                MisdirectedRefresh::CooldownCacheMiss,
                MisdirectedRefresh::Found,
            ));
        }
        #[cfg(feature = "test-support")]
        self.refresh_waiters.fetch_add(1, Ordering::SeqCst);
        let _refresh = self.refresh_lock.lock().await;
        #[cfg(feature = "test-support")]
        self.refresh_waiters.fetch_sub(1, Ordering::SeqCst);
        let now = Instant::now();
        let cooldown = Duration::from_millis(self.misdirected_cooldown_ms.load(Ordering::SeqCst));
        let key = (space_id, OwnedSpaceSelector::from(selector), answered);

        let cooldown_entry = {
            let mut state = self
                .misdirected_cooldown
                .lock()
                .expect("Gateway misdirected cooldown");
            if let Some(failure) = state.last_failure.as_ref() {
                if now.saturating_duration_since(failure.attempted_at) < cooldown {
                    return Err(DirectoryError(failure.message.clone()));
                }
                state.last_failure = None;
            }
            state
                .per_source
                .get(&key)
                .filter(|entry| now.saturating_duration_since(entry.at) < cooldown)
                .map(|entry| entry.not_found)
        };
        if let Some(not_found) = cooldown_entry {
            if let Some(placement) = self.cached_space(selector, now) {
                return Ok(MisdirectedRefresh::Found(placement));
            }
            return Ok(if not_found {
                MisdirectedRefresh::NotFound
            } else {
                MisdirectedRefresh::CooldownCacheMiss
            });
        }

        if let Some(entry) = self.peek_cached(selector, now) {
            if entry.started_at > misdirected_at {
                return Ok(MisdirectedRefresh::Found(entry.placement));
            }
            if entry.fetched_at > before_snapshot {
                let snapshot = Arc::clone(
                    &self
                        .snapshot
                        .read()
                        .expect("Gateway snapshot lock")
                        .snapshot,
                );
                if placement_resolves_misdirected(
                    &entry.placement,
                    &snapshot,
                    answered,
                    reported_owner,
                ) {
                    return Ok(MisdirectedRefresh::Found(entry.placement));
                }
            }
        }

        self.invalidate_cached_space(selector, space_id);
        let result = async {
            self.fetch_nodes().await?;
            self.lookup_space(selector, true).await
        }
        .await;
        let finished_at = Instant::now();
        let mut state = self
            .misdirected_cooldown
            .lock()
            .expect("Gateway misdirected cooldown");
        match result {
            Ok(Some(placement)) => {
                state.record_success(key, finished_at, cooldown);
                Ok(MisdirectedRefresh::Found(placement))
            }
            Ok(None) => {
                state.record_not_found(key, finished_at, cooldown);
                Ok(MisdirectedRefresh::NotFound)
            }
            Err(error) => {
                state.last_failure = Some(FailedMisdirectedRefresh {
                    attempted_at: finished_at,
                    message: error.0.clone(),
                });
                Err(error)
            }
        }
    }

    /// Refreshes membership and re-reads one placement when its owner cannot be
    /// resolved from the current node snapshot.
    ///
    /// Concurrent callers serialize on `refresh_lock` and share a completion
    /// that happened after they started waiting. The cooldown is measured from
    /// the end of the attempt (success or failure), so a slow directory read
    /// cannot let queued or subsequent requests query again. Requests arriving
    /// inside the cooldown reuse the cached result without a directory read.
    /// When another Space triggered the cooldown and this Space's cached
    /// placement was invalidated or evicted in the meantime, the caller's
    /// already-resolved placement is reused instead of reporting the live
    /// Space as missing. A Space whose latest authoritative read returned
    /// `Ok(None)` is still reported absent so a stale fallback can never
    /// resurrect it.
    async fn resolve_unresolved_owner(
        &self,
        selector: SpaceSelector<'_>,
        fallback_placement: Option<&SpacePlacement>,
    ) -> Result<(Arc<NodeSnapshot>, Option<SpacePlacement>), DirectoryError> {
        let expired_snapshot = || DirectoryError("the routing snapshot expired".to_owned());
        #[cfg(feature = "test-support")]
        if self.refresh_paused.load(Ordering::SeqCst) {
            let snapshot = self.snapshot().map_err(|_| expired_snapshot())?;
            return Ok((snapshot, self.cached_space(selector, Instant::now())));
        }
        let requested_at = Instant::now();
        #[cfg(feature = "test-support")]
        self.refresh_waiters.fetch_add(1, Ordering::SeqCst);
        let _refresh = self.refresh_lock.lock().await;
        #[cfg(feature = "test-support")]
        self.refresh_waiters.fetch_sub(1, Ordering::SeqCst);
        let now = Instant::now();
        let cooldown = Duration::from_millis(self.owner_refresh_cooldown_ms.load(Ordering::SeqCst));
        let absent_ttl = self.absent_space_ttl();
        enum Decision {
            Refresh,
            Reuse { absent: bool },
            Fail(String),
        }
        let decision = {
            let mut state = self
                .owner_refresh
                .lock()
                .expect("Gateway owner refresh state");
            let reusable = state.last_completed.is_some_and(|completed| {
                completed >= requested_at || now.saturating_duration_since(completed) < cooldown
            });
            if reusable {
                match state.last_failure.clone() {
                    Some(message) => Decision::Fail(message),
                    None => Decision::Reuse {
                        absent: state.is_absent(selector, fallback_placement, now),
                    },
                }
            } else {
                Decision::Refresh
            }
        };
        match decision {
            Decision::Fail(message) => Err(DirectoryError(message)),
            Decision::Reuse { absent } => {
                let snapshot = self.snapshot().map_err(|_| expired_snapshot())?;
                let placement = if let Some(placement) = self.cached_space(selector, now) {
                    Some(placement)
                } else if absent {
                    None
                } else {
                    fallback_placement.cloned()
                };
                Ok((snapshot, placement))
            }
            Decision::Refresh => {
                let result: Result<(Arc<NodeSnapshot>, Option<SpacePlacement>), DirectoryError> =
                    async {
                        self.fetch_nodes().await?;
                        let placement = self.lookup_space(selector, true).await?;
                        let snapshot = self.snapshot().map_err(|_| expired_snapshot())?;
                        Ok((snapshot, placement))
                    }
                    .await;
                let completed_at = Instant::now();
                let mut state = self
                    .owner_refresh
                    .lock()
                    .expect("Gateway owner refresh state");
                state.last_completed = Some(completed_at);
                state.last_failure = match &result {
                    Ok(_) => None,
                    Err(error) => Some(error.0.clone()),
                };
                match &result {
                    Ok((_, None)) => {
                        state.record_absent(selector, fallback_placement, completed_at, absent_ttl);
                    }
                    Ok((_, Some(placement))) => {
                        state.clear_absent(selector, placement, completed_at);
                    }
                    Err(_) => {}
                }
                drop(state);
                result
            }
        }
    }

    /// How long a confirmed-absent Space stays excluded from stale fallbacks.
    ///
    /// The window always covers the configured owner-refresh cooldown and at
    /// least as long as a cached placement could still be stale.
    fn absent_space_ttl(&self) -> Duration {
        let cooldown = Duration::from_millis(self.owner_refresh_cooldown_ms.load(Ordering::SeqCst));
        cooldown.max(ABSENT_SPACE_TTL)
    }

    /// Drops one Space's cached owner and placement so the next route reads it.
    fn forget_owner(&self, space: Id) {
        self.owners
            .lock()
            .expect("Gateway owner cache")
            .remove(&space);
        self.space_cache
            .lock()
            .expect("Gateway space cache")
            .forget_id(space);
    }

    /// Drops only the remembered owner for one Space.
    ///
    /// The connection-retry path has just replaced the cached placement from
    /// the directory, so only the separately remembered owner address must be
    /// forgotten while the fresh placement stays cached.
    fn forget_remembered_owner(&self, space: Id) {
        self.owners
            .lock()
            .expect("Gateway owner cache")
            .remove(&space);
    }

    /// The first wait before retrying a root upstream whose connect refused.
    fn root_connect_retry_delay(&self) -> Duration {
        let configured = self.root_retry_delay_ms.load(Ordering::SeqCst);
        if configured != 0 {
            return Duration::from_millis(configured);
        }
        let jitter = self.root_retry_counter.fetch_add(1, Ordering::Relaxed);
        Duration::from_millis(ROOT_CONNECT_RETRY_BASE_MS + jitter % ROOT_CONNECT_RETRY_JITTER_MS)
    }

    fn owner(&self, placement: &SpacePlacement, snapshot: &NodeSnapshot) -> Option<SocketAddr> {
        if let Some(cached) = self
            .owners
            .lock()
            .expect("Gateway owner cache")
            .get(&placement.id)
            && cached.expires_at > Instant::now()
            && snapshot
                .node(&placement.compute_pool, cached.addr)
                .is_some()
        {
            return Some(cached.addr);
        }
        resolve_placement_owner(placement, snapshot)
    }

    fn remember_owner(
        &self,
        placement: &SpacePlacement,
        snapshot: &NodeSnapshot,
        addr: SocketAddr,
    ) {
        let Some(node) = snapshot.node(&placement.compute_pool, addr) else {
            return;
        };
        let pod_id = node.pod_id;
        self.space_cache
            .lock()
            .expect("Gateway space cache")
            .set_owner(placement.id, addr, Some(pod_id));
        let now = Instant::now();
        let expires_at = now + self.config.refresh_interval * 2;
        remember_cached_owner(
            &mut self.owners.lock().expect("Gateway owner cache"),
            placement.id,
            addr,
            expires_at,
            now,
        );
    }

    fn topology(&self) -> RoutingTopology<'_> {
        match self.config.single_space_address.as_deref() {
            Some(default_address) => RoutingTopology::SingleOrigin {
                domain: &self.config.domain,
                default_address,
            },
            None => RoutingTopology::Subdomain {
                domain: &self.config.domain,
            },
        }
    }

    fn is_local_pool(&self, compute_pool: &str) -> bool {
        self.config
            .local_compute_pools
            .iter()
            .any(|local| local == compute_pool)
    }

    /// Chooses the next remote compute-pool Gateway endpoint, rotating through
    /// the configured list in order.
    fn select_pool_gateway(&self, compute_pool: &str) -> Option<PoolGatewayUrl> {
        let urls = self.config.compute_pool_gateways.get(compute_pool)?;
        if urls.is_empty() {
            return None;
        }
        let mut counters = self
            .pool_forward_counters
            .lock()
            .expect("Gateway pool forward counters");
        let index = counters.entry(compute_pool.to_owned()).or_insert(0);
        let selected = urls[*index % urls.len()].clone();
        *index = index.wrapping_add(1);
        Some(selected)
    }

    /// Returns whether an incoming request carries a trusted and validly signed
    /// `X-Neha-Pool-Forwarded: 1` marker.
    ///
    /// Unsigned or untrusted markers are ignored and stripped like any other
    /// client header, so they can never turn a public request into a loop error.
    fn trusted_pool_forwarded(&self, request: &Request<Body>, peer: SocketAddr) -> bool {
        if !trusted_peer(&self.config, peer.ip()) {
            return false;
        }
        let mut values = request.headers().get_all(POOL_FORWARDED_HEADER).iter();
        let Some(first) = values.next() else {
            return false;
        };
        if values.next().is_some() || first.as_bytes() != b"1" {
            return false;
        }
        let Ok(host) = single_host(request.headers()) else {
            return false;
        };
        let target = raw_target(request.uri());
        let supplied = request
            .headers()
            .get(SIGNATURE_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        self.signature
            .verify(request.method().as_str(), &target, &host, supplied)
    }

    fn select_root(&self) -> Upstream {
        let index = self.root_counter.fetch_add(1, Ordering::Relaxed);
        Upstream::http(self.config.root_upstreams[index % self.config.root_upstreams.len()].clone())
    }

    fn health(&self, ready: bool) -> Response {
        let fatal = self.internal_fatal.load(Ordering::SeqCst);
        if !ready {
            return if fatal {
                StatusCode::SERVICE_UNAVAILABLE.into_response()
            } else {
                StatusCode::OK.into_response()
            };
        }
        if self.draining.load(Ordering::SeqCst) || fatal || self.snapshot().is_err() {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        StatusCode::OK.into_response()
    }

    fn spawn_tunnel<F>(&self, tunnel: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let mut registry = self.tunnels.lock().expect("Gateway tunnel registry");
        let Some(tunnels) = registry.as_mut() else {
            return;
        };
        while let Some(result) = tunnels.try_join_next() {
            if let Err(error) = result {
                tracing::debug!(
                    target: "neha::gateway",
                    event = "gateway.tunnel_ended",
                    error = %error,
                    "an upgraded connection ended"
                );
            }
        }
        tunnels.spawn(tunnel);
    }
}

fn snapshot_expired(fetched_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(fetched_at) > SNAPSHOT_GRACE
}

fn placement_resolves_misdirected(
    placement: &SpacePlacement,
    snapshot: &NodeSnapshot,
    answered: SocketAddr,
    reported_owner: Option<SocketAddr>,
) -> bool {
    if let Some(reported) = reported_owner
        && reported != answered
        && snapshot.node(&placement.compute_pool, reported).is_none()
    {
        return false;
    }
    if !placement.active {
        return true;
    }
    match resolve_placement_owner(placement, snapshot) {
        Some(owner) if owner != answered => true,
        Some(_) => false,
        None => snapshot
            .node(&placement.compute_pool, answered)
            .is_none_or(|node| node.draining),
    }
}

/// Resolves a Space's Owner Pod from the live membership snapshot.
///
/// The lease-provided `owner` address wins when it names a live Pod in the
/// Space's compute pool. Otherwise the lease's `owner_pod` identity is
/// resolved strictly within that same pool, so a newly registered replacement
/// Pod is reached directly instead of falling through to a misdirected wake.
fn resolve_placement_owner(
    placement: &SpacePlacement,
    snapshot: &NodeSnapshot,
) -> Option<SocketAddr> {
    if let Some(owner) = placement.owner
        && snapshot.node(&placement.compute_pool, owner).is_some()
    {
        return Some(owner);
    }
    placement.owner_pod.and_then(|pod| {
        snapshot
            .node_by_pod(&placement.compute_pool, pod)
            .map(|node| node.addr)
    })
}

/// Returns whether resolving a Space owner needs a membership refresh.
///
/// A named owner that is missing from the snapshot is a newly registered Pod;
/// a cold Space with no usable Pod to wake is a snapshot that predates Pod
/// registration. A cold Space with usable Pods already in the snapshot keeps
/// its existing wake path without an extra directory read.
fn owner_needs_node_refresh(placement: &SpacePlacement, snapshot: &NodeSnapshot) -> bool {
    if let Some(owner) = placement.owner {
        return snapshot.node(&placement.compute_pool, owner).is_none();
    }
    if let Some(pod) = placement.owner_pod {
        return snapshot.node_by_pod(&placement.compute_pool, pod).is_none();
    }
    rendezvous::select(
        &placement.id.to_string(),
        &placement.compute_pool,
        &snapshot.nodes,
    )
    .is_none()
}

/// Inserts one remembered owner, keeping `State.owners` bounded.
///
/// At the capacity limit it first drops expired entries and then evicts the
/// oldest batch by expiry time, matching [`SpaceCache`]'s policy.
fn remember_cached_owner(
    owners: &mut HashMap<Id, CachedOwner>,
    id: Id,
    addr: SocketAddr,
    expires_at: Instant,
    now: Instant,
) {
    if !owners.contains_key(&id) && owners.len() >= MAX_REMEMBERED_OWNERS {
        owners.retain(|_, owner| owner.expires_at > now);
        if owners.len() >= MAX_REMEMBERED_OWNERS {
            let mut candidates: Vec<(Instant, Id)> = owners
                .iter()
                .map(|(id, owner)| (owner.expires_at, *id))
                .collect();
            let evict = REMEMBERED_OWNERS_EVICT_BATCH.min(candidates.len());
            if evict < candidates.len() {
                candidates.select_nth_unstable_by_key(evict, |entry| entry.0);
            }
            for (_, id) in candidates.into_iter().take(evict) {
                owners.remove(&id);
            }
        }
    }
    owners.insert(id, CachedOwner { addr, expires_at });
}

fn duration_millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Selects the highest-scoring live Pod, excluding the Pods already tried.
fn rendezvous_excluding(
    space_id: &str,
    compute_pool: &str,
    snapshot: &NodeSnapshot,
    exclude: &[SocketAddr],
) -> Option<SocketAddr> {
    let nodes: Vec<_> = snapshot
        .nodes
        .iter()
        .filter(|node| node.compute_pool == compute_pool && !exclude.contains(&node.addr))
        .cloned()
        .collect();
    rendezvous::select(space_id, compute_pool, &nodes).map(|node| node.addr)
}

/// Which transport failures a root request may replay once.
///
/// Any bodyless idempotent method may replay a connector failure (before bytes
/// leave the Gateway). Only RFC 9110 safe bodyless methods may replay a close
/// before response headers, because the upstream may already have received and
/// applied a mutating `PUT` or `DELETE` before the connection dropped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RootReplay {
    None,
    ConnectOnly,
    ConnectOrClosed,
}

fn root_replay_policy(method: &Method, body: &Body) -> RootReplay {
    let size_hint = body.size_hint();
    let bodyless = size_hint.lower() == 0 && size_hint.upper() == Some(0);
    if !bodyless {
        return RootReplay::None;
    }
    match *method {
        Method::GET | Method::HEAD | Method::OPTIONS => RootReplay::ConnectOrClosed,
        Method::PUT | Method::DELETE => RootReplay::ConnectOnly,
        _ => RootReplay::None,
    }
}

#[derive(Default)]
struct UnknownLimiter {
    windows: HashMap<(String, std::net::IpAddr), UnknownWindow>,
}

struct UnknownWindow {
    started_at: Instant,
    count: u32,
}

struct NegativeEntry {
    expires_at: Instant,
}

#[derive(Default)]
struct NegativeCache {
    entries: HashMap<String, NegativeEntry>,
}

impl NegativeCache {
    fn contains(&mut self, address: &str, now: Instant) -> bool {
        match self.entries.get(address) {
            Some(entry) if entry.expires_at > now => true,
            Some(_) => {
                self.entries.remove(address);
                false
            }
            None => false,
        }
    }

    fn insert(&mut self, address: String, now: Instant) {
        self.entries.retain(|_, entry| entry.expires_at > now);
        if !self.entries.contains_key(&address) && self.entries.len() >= MAX_UNKNOWN_KEYS {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(address, _)| address.clone());
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(
            address,
            NegativeEntry {
                expires_at: now + NEGATIVE_CACHE_TTL,
            },
        );
    }

    fn remove(&mut self, address: &str) {
        self.entries.remove(address);
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

impl UnknownLimiter {
    fn allow(&mut self, host: &str, peer: std::net::IpAddr, limit: u32, window: Duration) -> bool {
        let now = Instant::now();
        self.windows
            .retain(|_, entry| now.duration_since(entry.started_at) < window);
        let key = (host.to_owned(), peer);
        if !self.windows.contains_key(&key) && self.windows.len() >= MAX_UNKNOWN_KEYS {
            let oldest = self
                .windows
                .iter()
                .min_by_key(|(_, entry)| entry.started_at)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.windows.remove(&oldest);
            }
        }
        let entry = self.windows.entry(key).or_insert(UnknownWindow {
            started_at: now,
            count: 0,
        });
        if entry.count >= limit {
            return false;
        }
        entry.count += 1;
        true
    }
}

async fn handle(
    Extension(state): Extension<Arc<State>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request<Body>,
) -> Response {
    let host = single_host(request.headers());
    let hostname = host.as_deref().ok().and_then(authority_host);
    // The public Pages origin sits outside the deployment domain and serves
    // only Space-scoped Page and Bot template snapshot links, routed by the
    // immutable Space id through the directory. Every other path on that
    // origin is a 404.
    if let Some(origin) = state.config.public_pages_origin.as_deref()
        && hostname
            .as_deref()
            .is_some_and(|host| neha::config::PublicPagesConfig::origin_matches_host(origin, host))
    {
        return match host {
            Ok(_) => state.public_page(request, peer).await,
            Err(status) => status.into_response(),
        };
    }
    let topology = state.topology();
    match classify_request(
        topology,
        hostname.as_deref().unwrap_or(""),
        request.uri().path(),
    ) {
        RequestTarget::Internal => state.internal(request, peer).await,
        RequestTarget::Probe { readiness } => {
            // Subdomain deployments keep the Gateway's local probe answers. In
            // SingleOrigin the public root health endpoints belong to the Host,
            // just like the rest of the Control Plane surface.
            if matches!(topology, RoutingTopology::SingleOrigin { .. })
                && hostname.as_deref() == Some(state.config.domain.as_str())
            {
                return state.forward_root(request, peer).await;
            }
            state.health(readiness)
        }
        target => {
            if let Err(status) = host {
                return status.into_response();
            }
            if hostname.is_none() {
                return StatusCode::BAD_REQUEST.into_response();
            }
            match target {
                RequestTarget::HostPlane | RequestTarget::SingleOriginMetrics => {
                    if state.config.pool_only {
                        StatusCode::NOT_FOUND.into_response()
                    } else {
                        state.forward_root(request, peer).await
                    }
                }
                RequestTarget::SingleOriginSpace { address, is_api } => {
                    if state.config.pool_only {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    if !is_api
                        && !is_websocket_upgrade(request.headers())
                        && !state.single_origin_shell_routes_to_space(address).await
                    {
                        return state.forward_root(request, peer).await;
                    }
                    state
                        .space(
                            request,
                            peer,
                            SpaceSelector::Address(address),
                            RouteKind::PublicSingle,
                            None,
                        )
                        .await
                }
                RequestTarget::SpaceSubdomain { address } => {
                    state
                        .space(
                            request,
                            peer,
                            SpaceSelector::Address(address),
                            RouteKind::Public,
                            None,
                        )
                        .await
                }
                RequestTarget::UnknownHost => StatusCode::NOT_FOUND.into_response(),
                RequestTarget::Internal | RequestTarget::Probe { .. } => {
                    unreachable!("internal and probe targets are handled above")
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum SpaceSelector<'a> {
    Address(&'a str),
    Id(Id),
}

/// An owned Space lookup key remembered across requests.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum OwnedSpaceSelector {
    Address(String),
    Id(Id),
}

impl From<SpaceSelector<'_>> for OwnedSpaceSelector {
    fn from(selector: SpaceSelector<'_>) -> Self {
        match selector {
            SpaceSelector::Address(address) => Self::Address(address.to_owned()),
            SpaceSelector::Id(id) => Self::Id(id),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RouteKind {
    Public,
    PublicSingle,
    PublicPage,
    InternalActivation,
    InternalPoolNode,
    InternalControl,
    InternalMemberProvision,
}

impl State {
    /// Routes one request on the dedicated public Pages origin.
    ///
    /// That origin answers only the Space-scoped `/p/<space_id>/<token>` and
    /// `/t/<space_id>/<token>` links (and the template `/download` suffix),
    /// preserving the exact path; every other path, including a single-token
    /// `/p/<token>` or `/t/<token>` link, is the same 404 a Space's public
    /// route gives. The immutable Space id is looked up through the
    /// directory, and a disabled or deleted Space answers 404 even though the
    /// id lookup itself keeps it visible for Owner control.
    async fn public_page(&self, request: Request<Body>, peer: SocketAddr) -> Response {
        let Some(neha::routing::PublicSnapshotPath::Space { space_id, .. }) =
            neha::routing::classify_public_snapshot_path(request.uri().path())
        else {
            return StatusCode::NOT_FOUND.into_response();
        };
        self.space(
            request,
            peer,
            SpaceSelector::Id(space_id),
            RouteKind::PublicPage,
            None,
        )
        .await
    }

    /// Returns whether a SingleOrigin browser-shell request belongs to the
    /// default Space rather than the Host root origin.
    ///
    /// A Space in a remote compute pool always routes through the regular Space
    /// path so the cross-pool gateway or its fail-closed 503 decides; it must
    /// never fall back to the local Host root. A local Space still needs a live
    /// owner to replace the Host shell, and unknown Spaces keep the Host
    /// fallback. Unresolved owners use the same single-flight,
    /// completion-cooldown path as public routing, so repeated root requests
    /// cannot bypass the refresh budget.
    async fn single_origin_shell_routes_to_space(&self, address: &str) -> bool {
        let selector = SpaceSelector::Address(address);
        if let Some(placement) = self.cached_space(selector, Instant::now()) {
            if !self.is_local_pool(&placement.compute_pool) {
                return true;
            }
            if let Ok(snapshot) = self.snapshot()
                && self.owner(&placement, &snapshot).is_some()
            {
                return true;
            }
        }
        match self.resolve_unresolved_owner(selector, None).await {
            Ok((snapshot, Some(placement))) => {
                !self.is_local_pool(&placement.compute_pool)
                    || self.owner(&placement, &snapshot).is_some()
            }
            _ => false,
        }
    }

    fn allow_unknown(&self, request: &Request<Body>, peer: SocketAddr) -> bool {
        let client_ip = forwarded(&self.config, peer, request.headers()).0;
        self.unknown.lock().expect("Gateway unknown limiter").allow(
            &state_host(request),
            client_ip,
            self.config.unknown_rate_limit,
            self.config.unknown_rate_window,
        )
    }

    async fn internal(&self, request: Request<Body>, peer: SocketAddr) -> Response {
        if !trusted_peer(&self.config, peer.ip()) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let host = match single_host(request.headers()) {
            Ok(host) => host,
            Err(status) => return status.into_response(),
        };
        let target = raw_target(request.uri());
        let supplied = request
            .headers()
            .get(SIGNATURE_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if !self
            .signature
            .verify(request.method().as_str(), &target, &host, supplied)
        {
            return StatusCode::FORBIDDEN.into_response();
        }
        let Some(rest) = request.uri().path().strip_prefix("/internal/spaces/") else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let mut parts = rest.split('/');
        let Some(id) = parts.next().and_then(|value| value.parse::<Id>().ok()) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let Some(action) = parts.next().filter(|value| !value.is_empty()) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if parts.next().is_some() {
            return StatusCode::NOT_FOUND.into_response();
        }
        let route = match action {
            "wake" | "unfreeze" => RouteKind::InternalActivation,
            "stop-workers" => RouteKind::InternalPoolNode,
            "member-provision" => RouteKind::InternalMemberProvision,
            _ => RouteKind::InternalControl,
        };
        let target_pod = match target_pod_query(request.uri()) {
            Ok(target_pod) => target_pod,
            Err(status) => return status.into_response(),
        };
        self.space(request, peer, SpaceSelector::Id(id), route, target_pod)
            .await
    }

    async fn space(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        selector: SpaceSelector<'_>,
        route: RouteKind,
        target_pod: Option<Uuid>,
    ) -> Response {
        let mut snapshot = match self.snapshot() {
            Ok(snapshot) => snapshot,
            Err(status) => return status.into_response(),
        };
        let placement = match selector {
            SpaceSelector::Address(address) => {
                if let Some(placement) = self.cached_space(selector, Instant::now()) {
                    Some(placement)
                } else {
                    let negative = route == RouteKind::Public
                        && self
                            .negative
                            .lock()
                            .expect("Gateway negative cache")
                            .contains(address, Instant::now());
                    if negative {
                        if route == RouteKind::Public && !self.allow_unknown(&request, peer) {
                            return rate_limited();
                        }
                        None
                    } else {
                        match self.lookup_space(selector, false).await {
                            Ok(placement) => {
                                if placement.is_none() && route == RouteKind::Public {
                                    let allowed = self.allow_unknown(&request, peer);
                                    self.negative
                                        .lock()
                                        .expect("Gateway negative cache")
                                        .insert(address.to_owned(), Instant::now());
                                    if !allowed {
                                        return rate_limited();
                                    }
                                }
                                placement
                            }
                            Err(_) => {
                                return StatusCode::SERVICE_UNAVAILABLE.into_response();
                            }
                        }
                    }
                }
            }
            SpaceSelector::Id(id) => {
                if route == RouteKind::PublicPage {
                    let key = id.to_string();
                    let negative = self
                        .negative
                        .lock()
                        .expect("Gateway negative cache")
                        .contains(&key, Instant::now());
                    if negative {
                        if !self.allow_unknown(&request, peer) {
                            return rate_limited();
                        }
                        None
                    } else {
                        match self.lookup_space(selector, false).await {
                            Ok(placement) => {
                                if placement.is_none() {
                                    let allowed = self.allow_unknown(&request, peer);
                                    self.negative
                                        .lock()
                                        .expect("Gateway negative cache")
                                        .insert(key, Instant::now());
                                    if !allowed {
                                        return rate_limited();
                                    }
                                }
                                placement
                            }
                            Err(_) => {
                                return StatusCode::SERVICE_UNAVAILABLE.into_response();
                            }
                        }
                    }
                } else {
                    match self.lookup_space(selector, false).await {
                        Ok(placement) => placement,
                        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    }
                }
            }
        };
        let Some(mut placement) = placement else {
            // The root origin is the deployment itself, not an unknown
            // subdomain. A missing default Space means setup or placement is
            // pending; it must not become a cacheable 404.
            return if route == RouteKind::PublicSingle {
                StatusCode::SERVICE_UNAVAILABLE.into_response()
            } else {
                StatusCode::NOT_FOUND.into_response()
            };
        };
        if route == RouteKind::PublicPage && !placement.active {
            let allowed = self.allow_unknown(&request, peer);
            self.negative
                .lock()
                .expect("Gateway negative cache")
                .insert(placement.id.to_string(), Instant::now());
            return if allowed {
                StatusCode::NOT_FOUND.into_response()
            } else {
                rate_limited()
            };
        }
        if !self.is_local_pool(&placement.compute_pool) {
            return self.forward_remote_or_loop(request, peer, &placement).await;
        }
        if let Some(target_pod) = target_pod {
            let mut node_addr = snapshot
                .node_by_pod(&placement.compute_pool, target_pod)
                .map(|node| node.addr);
            if node_addr.is_none() {
                // A newly registered Pod can be in `cluster_nodes` before the
                // periodic membership refresh observes it. Refresh once,
                // sharing the work across concurrent callers through
                // `refresh_lock`, before reporting the exact target missing.
                if self.refresh_nodes().await.is_err() {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                snapshot = match self.snapshot() {
                    Ok(snapshot) => snapshot,
                    Err(status) => return status.into_response(),
                };
                node_addr = snapshot
                    .node_by_pod(&placement.compute_pool, target_pod)
                    .map(|node| node.addr);
            }
            let Some(node_addr) = node_addr else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            return self.forward_exact_node(request, peer, node_addr).await;
        }
        let mut owner = self.owner(&placement, &snapshot);
        if owner.is_none()
            && matches!(
                route,
                RouteKind::InternalControl
                    | RouteKind::InternalMemberProvision
                    | RouteKind::InternalPoolNode
            )
        {
            if self.refresh_nodes().await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            match self.lookup_space(selector, true).await {
                Ok(Some(current)) => placement = current,
                Ok(None) => {}
                Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            }
            snapshot = match self.snapshot() {
                Ok(snapshot) => snapshot,
                Err(status) => return status.into_response(),
            };
            owner = self.owner(&placement, &snapshot);
            if owner.is_none() {
                if route == RouteKind::InternalControl {
                    return StatusCode::NO_CONTENT.into_response();
                }
                if route == RouteKind::InternalMemberProvision {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
            }
        }
        if owner.is_none()
            && matches!(
                route,
                RouteKind::Public
                    | RouteKind::PublicSingle
                    | RouteKind::PublicPage
                    | RouteKind::InternalActivation
            )
            && owner_needs_node_refresh(&placement, &snapshot)
        {
            let resolved = self
                .resolve_unresolved_owner(selector, Some(&placement))
                .await;
            let (next_snapshot, next_placement) = match resolved {
                Ok(resolved) => resolved,
                Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            };
            snapshot = next_snapshot;
            let Some(current) = next_placement else {
                return if route == RouteKind::PublicSingle {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                } else {
                    StatusCode::NOT_FOUND.into_response()
                };
            };
            placement = current;
            owner = self.owner(&placement, &snapshot);
        }
        if owner.is_none()
            && matches!(
                route,
                RouteKind::InternalActivation | RouteKind::InternalPoolNode
            )
        {
            let Some(node) = rendezvous::select(
                &placement.id.to_string(),
                &placement.compute_pool,
                &snapshot.nodes,
            ) else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            if route == RouteKind::InternalActivation {
                tracing::info!(
                    target: "neha::gateway",
                    event = "gateway.wake.cold",
                    space = %placement.id,
                    upstream = %node.addr,
                    "forwarding an internal activation to a cold Space"
                );
            } else {
                tracing::info!(
                    target: "neha::gateway",
                    event = "gateway.pool_node.cold",
                    space = %placement.id,
                    upstream = %node.addr,
                    "forwarding cold worker cleanup to a compute-pool Pod"
                );
            }
            return self
                .forward_space(request, peer, &placement, node.addr, route, selector)
                .await;
        }
        let Some(owner) = owner else {
            let Some(node) = rendezvous::select(
                &placement.id.to_string(),
                &placement.compute_pool,
                &snapshot.nodes,
            ) else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            let host = match single_host(request.headers()) {
                Ok(host) => host,
                Err(status) => return status.into_response(),
            };
            match self
                .wake(selector, &placement, node.addr, &host, peer, &[])
                .await
            {
                WakeOutcome::Ready(addr) | WakeOutcome::Owner(addr) => {
                    if let Ok(current) = self.snapshot() {
                        self.remember_owner(&placement, &current, addr);
                    }
                    return self
                        .forward_space(request, peer, &placement, addr, route, selector)
                        .await;
                }
                WakeOutcome::Failed(status) => return status.into_response(),
            }
        };
        self.forward_space(request, peer, &placement, owner, route, selector)
            .await
    }

    async fn wake(
        &self,
        selector: SpaceSelector<'_>,
        placement: &SpacePlacement,
        addr: SocketAddr,
        host: &str,
        peer: SocketAddr,
        exclude: &[SocketAddr],
    ) -> WakeOutcome {
        let space_id = placement.id;
        let compute_pool = placement.compute_pool.as_str();
        let mut tried = Vec::with_capacity(exclude.len() + MAX_WAKE_ATTEMPTS);
        tried.extend_from_slice(exclude);
        let mut node = addr;
        let mut attempts = 0_usize;
        loop {
            if !tried.contains(&node) {
                tried.push(node);
            }
            attempts += 1;
            let before_snapshot = self.snapshot_fetched_at();
            let reported = match self
                .wake_once(node, space_id, compute_pool, host, peer, &tried)
                .await
            {
                WakeAttempt::Ready => return WakeOutcome::Ready(node),
                WakeAttempt::Owner(owner) => return WakeOutcome::Owner(owner),
                WakeAttempt::Failed(status) => return WakeOutcome::Failed(status),
                WakeAttempt::Misdirected { reported } => reported,
            };
            // The Pod that answered no longer owns or accepts the Space.
            // Refresh (per-source cooldown-limited and single-flight) and wake
            // another live, non-draining Pod instead of failing the request.
            if attempts >= MAX_WAKE_ATTEMPTS {
                return WakeOutcome::Failed(StatusCode::BAD_GATEWAY);
            }
            let misdirected_at = Instant::now();
            let refreshed = match self
                .refresh_after_misdirected(
                    selector,
                    space_id,
                    node,
                    before_snapshot,
                    misdirected_at,
                    reported,
                )
                .await
            {
                Ok(refreshed) => refreshed,
                Err(_) => return WakeOutcome::Failed(StatusCode::BAD_GATEWAY),
            };
            if matches!(refreshed, MisdirectedRefresh::NotFound) {
                return WakeOutcome::Failed(StatusCode::NOT_FOUND);
            }
            let Ok(snapshot) = self.snapshot() else {
                return WakeOutcome::Failed(StatusCode::SERVICE_UNAVAILABLE);
            };
            let space_id_text = space_id.to_string();
            let owner = if let MisdirectedRefresh::Found(placement) = refreshed {
                resolve_placement_owner(&placement, &snapshot)
            } else {
                None
            };
            if let Some(owner) = owner.filter(|owner| !tried.contains(owner)) {
                return WakeOutcome::Owner(owner);
            }
            let Some(next) = rendezvous_excluding(&space_id_text, compute_pool, &snapshot, &tried)
            else {
                return WakeOutcome::Failed(StatusCode::SERVICE_UNAVAILABLE);
            };
            tracing::info!(
                target: "neha::gateway",
                event = "gateway.wake.misdirected_retry",
                space = %space_id,
                upstream = %node,
                retry_upstream = %next,
                "retrying a cold wake on another Pod"
            );
            node = next;
        }
    }

    async fn wake_once(
        &self,
        addr: SocketAddr,
        space_id: Id,
        compute_pool: &str,
        host: &str,
        peer: SocketAddr,
        tried: &[SocketAddr],
    ) -> WakeAttempt {
        let target = format!("/internal/spaces/{space_id}/wake");
        tracing::info!(
            target: "neha::gateway",
            event = "gateway.wake.cold",
            space = %space_id,
            upstream = %addr,
            "waking a cold Space before forwarding the request"
        );
        let uri = target
            .parse::<Uri>()
            .expect("a generated wake path is valid");
        let mut headers = HeaderMap::new();
        headers.insert(
            HOST,
            HeaderValue::from_str(host).expect("the Host header is valid"),
        );
        let head = RequestHead {
            method: Method::POST,
            uri,
            headers,
            pool_forwarded: false,
        };
        let response = tokio::time::timeout(
            self.config.cold_wake_timeout,
            self.send(head, Body::empty(), Upstream::http(addr), peer, None),
        )
        .await;
        let response = match response {
            Ok(Ok(response)) => response,
            _ => return WakeAttempt::Failed(StatusCode::BAD_GATEWAY),
        };
        if response.status().is_success() {
            return WakeAttempt::Ready;
        }
        if response.status() == StatusCode::MISDIRECTED_REQUEST {
            let reported = owner_addr_header(response.headers());
            if let Some(owner) = reported
                && !tried.contains(&owner)
                && self
                    .snapshot()
                    .ok()
                    .is_some_and(|snapshot| snapshot.node(compute_pool, owner).is_some())
            {
                return WakeAttempt::Owner(owner);
            }
            return WakeAttempt::Misdirected {
                reported: reported.filter(|owner| !tried.contains(owner)),
            };
        }
        WakeAttempt::Failed(StatusCode::BAD_GATEWAY)
    }

    async fn forward_root(&self, request: Request<Body>, peer: SocketAddr) -> Response {
        if self.config.pool_only || self.config.root_upstreams.is_empty() {
            return StatusCode::NOT_FOUND.into_response();
        }
        let (parts, body) = request.into_parts();
        let on_upgrade = parts.extensions.get::<HyperOnUpgrade>().cloned();
        let replay = root_replay_policy(&parts.method, &body);
        let head = RequestHead {
            method: parts.method,
            uri: parts.uri,
            headers: parts.headers,
            pool_forwarded: false,
        };
        let upstream = self.select_root();
        let first_body = if replay != RootReplay::None {
            Body::empty()
        } else {
            Body::from_stream(body.into_data_stream())
        };
        let retry_head = (replay != RootReplay::None).then(|| head.clone());
        let response = self
            .send(head, first_body, upstream.clone(), peer, None)
            .await;
        let error = match response {
            Ok(response) => return self.finish_response(response, on_upgrade).await,
            Err(error) => error,
        };
        tracing::warn!(
            target: "neha::gateway",
            event = "gateway.root.forward_failed",
            upstream = %upstream,
            error = %error.message(),
            connect = %error.is_connect(),
            connection_closed = %error.is_connection_closed(),
            timeout = %error.is_timeout(),
            "the selected root upstream could not answer the request"
        );
        let can_retry = match replay {
            RootReplay::None => false,
            RootReplay::ConnectOnly => error.is_connect(),
            RootReplay::ConnectOrClosed => error.is_root_retryable(),
        };
        let Some(retry_head) = retry_head.filter(|_| can_retry) else {
            return error.status().into_response();
        };
        // A Host Pod roll can refuse new connects or close an idle keep-alive
        // socket before Service endpoints catch up. Replay eligible bodyless
        // requests once after a short jitter, rotating to the next upstream so
        // multi-upstream deployments fail over immediately.
        tokio::time::sleep(self.root_connect_retry_delay()).await;
        let retry_upstream = self.select_root();
        match self
            .send(retry_head, Body::empty(), retry_upstream, peer, None)
            .await
        {
            Ok(response) => self.finish_response(response, on_upgrade).await,
            Err(error) => error.status().into_response(),
        }
    }

    async fn forward_space(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        placement: &SpacePlacement,
        addr: SocketAddr,
        route: RouteKind,
        selector: SpaceSelector<'_>,
    ) -> Response {
        let (parts, body) = request.into_parts();
        let on_upgrade = parts.extensions.get::<HyperOnUpgrade>().cloned();
        let mut body = body;
        let replay = Replay::new(&parts.headers, &mut body);
        let mut head = RequestHead {
            method: parts.method,
            uri: parts.uri,
            headers: parts.headers,
            pool_forwarded: false,
        };
        let first_abandoned = Arc::new(AtomicBool::new(false));
        let first_body = match &replay {
            Replay::Empty => Body::empty(),
            Replay::Continue(shared) => Body::new(ReplayBody::new(
                Arc::clone(shared),
                Arc::clone(&first_abandoned),
            )),
            Replay::Never => Body::from_stream(body.into_data_stream()),
        };
        let continue_gate = match &replay {
            Replay::Continue(shared) => Some(Arc::clone(&shared.gate)),
            Replay::Empty | Replay::Never => None,
        };
        let mut answered = addr;
        let mut before_snapshot = self.snapshot_fetched_at();
        let first = match self
            .send(
                head.clone(),
                first_body,
                Upstream::http(addr),
                peer,
                continue_gate.clone(),
            )
            .await
        {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(
                    target: "neha::gateway",
                    event = "gateway.space.forward_failed",
                    space = %placement.id,
                    upstream = %addr,
                    error = %error.message(),
                    connect = %error.is_connect(),
                    timeout = %error.is_timeout(),
                    "the selected Space Pod could not receive the request"
                );
                if !error.is_connect() {
                    return error.status().into_response();
                }
                let replayable = match &replay {
                    Replay::Empty => true,
                    Replay::Continue(shared) => !shared.started.load(Ordering::SeqCst),
                    Replay::Never => false,
                };
                if !replayable {
                    return StatusCode::BAD_GATEWAY.into_response();
                }
                let host = match single_host(&head.headers) {
                    Ok(host) => host,
                    Err(status) => return status.into_response(),
                };
                let target = match self
                    .connection_retry_target(selector, placement, addr, route, &host, peer)
                    .await
                {
                    Ok(target) => target,
                    Err(status) => return status.into_response(),
                };
                let Some(retry_body) = connection_retry_body(&replay, &mut head, &first_abandoned)
                else {
                    return StatusCode::BAD_GATEWAY.into_response();
                };
                answered = target;
                before_snapshot = self.snapshot_fetched_at();
                match self
                    .send(head.clone(), retry_body, Upstream::http(target), peer, None)
                    .await
                {
                    Ok(response) => response,
                    Err(error) => return error.status().into_response(),
                }
            }
        };
        // A connection retry may still answer 421. One replay remains, and the
        // 421 target comes from a validated owner or a single-flight refresh.
        if first.status() != StatusCode::MISDIRECTED_REQUEST {
            return self.finish_response(first, on_upgrade).await;
        }
        let misdirected_at = Instant::now();
        let current = match self.snapshot() {
            Ok(snapshot) => snapshot,
            Err(status) => return status.into_response(),
        };
        let retry_body = match &replay {
            Replay::Empty => Some(Body::empty()),
            Replay::Continue(shared) if shared.can_retry_after_421() => Some(Body::new(
                ReplayBody::new(Arc::clone(shared), Arc::new(AtomicBool::new(false))),
            )),
            Replay::Continue(_) | Replay::Never => None,
        };
        let reported = owner_addr_header(first.headers()).filter(|owner| *owner != answered);
        let target = match self
            .valid_owner(first.headers(), &current, &placement.compute_pool)
            .filter(|owner| *owner != answered)
        {
            // The fast path: the answer already names a live Pod other than
            // the one that just rejected the request, so no directory read is
            // spent on a handover.
            Some(owner) => {
                self.remember_owner(placement, &current, owner);
                Ok(owner)
            }
            None => {
                // Headerless, self-referential, or unknown owner: this Pod was
                // handed the Space away. Drop only the remembered owner: a
                // concurrent request may already have cached a fresh placement
                // with the new owner, which the single-flight refresh reuses
                // instead of spending another directory read or waking it. A
                // forged address is never contacted.
                self.forget_remembered_owner(placement.id);
                let host = match single_host(&head.headers) {
                    Ok(host) => host,
                    Err(status) => return status.into_response(),
                };
                self.misdirected_target(
                    selector,
                    placement,
                    answered,
                    before_snapshot,
                    misdirected_at,
                    reported,
                    route,
                    &host,
                    peer,
                )
                .await
            }
        };
        // A streamed body cannot be replayed. The refresh above still heals
        // routing for the client's next attempt, so keep the standard answer.
        let Some(retry_body) = retry_body else {
            return self.finish_response(first, on_upgrade).await;
        };
        let target = match target {
            Ok(target) => target,
            Err(status) => return status.into_response(),
        };
        if let Replay::Continue(_) = &replay {
            first_abandoned.store(true, Ordering::SeqCst);
        }
        drop(first);
        if let Replay::Continue(shared) = &replay {
            // The original client's 100-continue handshake belongs to the
            // Gateway. A retry must not wait for a second backend handshake:
            // open the gate and let the Gateway server answer the client
            // when it starts polling the shared request body.
            shared.gate.allowed.store(true, Ordering::SeqCst);
            head.headers.remove(EXPECT);
        }
        let second = match self
            .send(head, retry_body, Upstream::http(target), peer, None)
            .await
        {
            Ok(response) => response,
            Err(error) => return error.status().into_response(),
        };
        self.finish_response(second, on_upgrade).await
    }

    /// Recomputes one failed connection's destination from a fresh directory.
    #[allow(clippy::too_many_arguments)]
    async fn connection_retry_target(
        &self,
        selector: SpaceSelector<'_>,
        placement: &SpacePlacement,
        failed_addr: SocketAddr,
        route: RouteKind,
        host: &str,
        peer: SocketAddr,
    ) -> Result<SocketAddr, StatusCode> {
        self.refresh_nodes()
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let current = self.snapshot().map_err(|_| StatusCode::BAD_GATEWAY)?;
        let current_placement = match self
            .lookup_space(selector, true)
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?
        {
            Some(placement) => placement,
            None if matches!(
                route,
                RouteKind::Public | RouteKind::PublicSingle | RouteKind::PublicPage
            ) =>
            {
                return Err(StatusCode::NOT_FOUND);
            }
            None => return Err(StatusCode::BAD_GATEWAY),
        };
        if !current_placement.active
            && matches!(
                route,
                RouteKind::Public | RouteKind::PublicSingle | RouteKind::PublicPage
            )
        {
            return Err(StatusCode::NOT_FOUND);
        }
        let owner = resolve_placement_owner(&current_placement, &current);
        if let Some(owner) = owner {
            if owner == failed_addr {
                self.forget_remembered_owner(placement.id);
                return Err(StatusCode::BAD_GATEWAY);
            }
            self.remember_owner(&current_placement, &current, owner);
            return Ok(owner);
        }
        self.forget_remembered_owner(placement.id);
        self.fallback_target(
            selector,
            &current_placement,
            &current,
            Some(failed_addr),
            route,
            host,
            peer,
        )
        .await
    }

    /// Recomputes one misdirected request's destination.
    ///
    /// The answering Pod handed the Space to another Pod, so the directory is
    /// read once (per-source cooldown-limited and single-flight) before
    /// choosing the new owner or a rendezvous-selected Pod the Gateway wakes.
    #[allow(clippy::too_many_arguments)]
    async fn misdirected_target(
        &self,
        selector: SpaceSelector<'_>,
        placement: &SpacePlacement,
        answered: SocketAddr,
        before_snapshot: Instant,
        misdirected_at: Instant,
        reported_owner: Option<SocketAddr>,
        route: RouteKind,
        host: &str,
        peer: SocketAddr,
    ) -> Result<SocketAddr, StatusCode> {
        let refreshed = self
            .refresh_after_misdirected(
                selector,
                placement.id,
                answered,
                before_snapshot,
                misdirected_at,
                reported_owner,
            )
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let current = self.snapshot().map_err(|_| StatusCode::BAD_GATEWAY)?;
        let current_placement = match refreshed {
            MisdirectedRefresh::Found(placement) => placement,
            MisdirectedRefresh::NotFound => {
                return Err(
                    if matches!(
                        route,
                        RouteKind::Public | RouteKind::PublicSingle | RouteKind::PublicPage
                    ) {
                        StatusCode::NOT_FOUND
                    } else {
                        StatusCode::BAD_GATEWAY
                    },
                );
            }
            MisdirectedRefresh::CooldownCacheMiss => placement.clone(),
        };
        if !current_placement.active
            && matches!(
                route,
                RouteKind::Public | RouteKind::PublicSingle | RouteKind::PublicPage
            )
        {
            return Err(StatusCode::NOT_FOUND);
        }
        if let Some(owner) = resolve_placement_owner(&current_placement, &current)
            && owner != answered
        {
            self.remember_owner(&current_placement, &current, owner);
            return Ok(owner);
        }
        self.fallback_target(
            selector,
            &current_placement,
            &current,
            Some(answered),
            route,
            host,
            peer,
        )
        .await
    }

    /// Chooses the fallback destination when no valid owner remains.
    ///
    /// Internal control has nothing to forward, activation picks the
    /// rendezvous Pod directly, and public traffic wakes it first. The Pod
    /// that failed is always excluded.
    #[allow(clippy::too_many_arguments)]
    async fn fallback_target(
        &self,
        selector: SpaceSelector<'_>,
        placement: &SpacePlacement,
        current: &NodeSnapshot,
        exclude: Option<SocketAddr>,
        route: RouteKind,
        host: &str,
        peer: SocketAddr,
    ) -> Result<SocketAddr, StatusCode> {
        match route {
            RouteKind::InternalControl => Err(StatusCode::NO_CONTENT),
            RouteKind::InternalMemberProvision => Err(StatusCode::SERVICE_UNAVAILABLE),
            RouteKind::InternalActivation | RouteKind::InternalPoolNode => rendezvous_excluding(
                &placement.id.to_string(),
                &placement.compute_pool,
                current,
                exclude.as_slice(),
            )
            .ok_or(StatusCode::SERVICE_UNAVAILABLE),
            RouteKind::Public | RouteKind::PublicSingle | RouteKind::PublicPage => {
                let node = rendezvous_excluding(
                    &placement.id.to_string(),
                    &placement.compute_pool,
                    current,
                    exclude.as_slice(),
                )
                .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
                match self
                    .wake(selector, placement, node, host, peer, exclude.as_slice())
                    .await
                {
                    WakeOutcome::Ready(addr) => {
                        if let Ok(latest) = self.snapshot() {
                            self.remember_owner(placement, &latest, addr);
                        }
                        Ok(addr)
                    }
                    WakeOutcome::Owner(owner) if Some(owner) != exclude => {
                        if let Ok(latest) = self.snapshot() {
                            self.remember_owner(placement, &latest, owner);
                        }
                        Ok(owner)
                    }
                    WakeOutcome::Owner(_) => Err(StatusCode::BAD_GATEWAY),
                    WakeOutcome::Failed(status) => Err(status),
                }
            }
        }
    }

    async fn send(
        &self,
        head: RequestHead,
        body: Body,
        upstream: Upstream,
        peer: SocketAddr,
        continue_gate: Option<Arc<ContinueGate>>,
    ) -> Result<hyper::Response<Incoming>, SendError> {
        let host = single_host(&head.headers)
            .map_err(|_| SendError::Other("the request has no valid Host header".to_owned()))?;
        let target = raw_target(&head.uri);
        let (client_ip, proto) = forwarded(&self.config, peer, &head.headers);
        let mut headers = end_to_end_headers(&head.headers);
        if head.pool_forwarded {
            headers.insert(POOL_FORWARDED_HEADER, HeaderValue::from_static("1"));
        }
        headers.insert(
            HOST,
            HeaderValue::from_str(&host).expect("the Host header is valid"),
        );
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_str(&client_ip.to_string()).expect("an IP address is a header value"),
        );
        headers.insert("x-forwarded-proto", HeaderValue::from_static(proto));
        let signature = self.signature.sign(head.method.as_str(), &target, &host);
        headers.insert(
            SIGNATURE_HEADER,
            HeaderValue::from_str(&signature).expect("a signature is a header value"),
        );
        if is_websocket_upgrade(&head.headers) {
            headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
            headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
        }
        let uri = Uri::builder()
            .scheme(upstream.scheme)
            .authority(upstream.authority.as_str())
            .path_and_query(target)
            .build()
            .map_err(|error| SendError::Other(format!("invalid upstream target: {error}")))?;
        let start = Instant::now();
        let progress = Arc::new(BodyProgress::new(start));
        let body = Body::new(ProgressBody::new(body, Arc::clone(&progress)));
        let mut request = hyper::Request::new(body);
        *request.method_mut() = head.method;
        *request.uri_mut() = uri;
        *request.version_mut() = Version::HTTP_11;
        *request.headers_mut() = headers;
        if let Some(gate) = continue_gate {
            let progress = Arc::clone(&progress);
            hyper::ext::on_informational(&mut request, move |response| {
                if response.status() == StatusCode::CONTINUE {
                    if !gate.upstream_continued.swap(true, Ordering::SeqCst) {
                        progress.record();
                    }
                    gate.allowed.store(true, Ordering::SeqCst);
                    gate.notify.notify_one();
                }
            });
        }
        let timeout = self.config.response_header_timeout;
        let mut deadline = start + timeout;
        let mut response = std::pin::pin!(self.client.request(request));
        loop {
            tokio::select! {
                result = &mut response => {
                    return result.map_err(classify_client_error);
                }
                () = tokio::time::sleep_until(deadline) => {
                    let latest = progress.deadline(timeout);
                    if Instant::now() < latest {
                        deadline = latest;
                        continue;
                    }
                    return Err(SendError::Timeout);
                }
            }
        }
    }

    fn valid_owner(
        &self,
        headers: &HeaderMap,
        snapshot: &NodeSnapshot,
        compute_pool: &str,
    ) -> Option<SocketAddr> {
        owner_addr_header(headers).filter(|addr| snapshot.node(compute_pool, *addr).is_some())
    }

    /// Routes a request whose Space belongs to another compute pool, or rejects
    /// a loop when a trusted, signed request already crossed a pool boundary.
    async fn forward_remote_or_loop(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        placement: &SpacePlacement,
    ) -> Response {
        if self.trusted_pool_forwarded(&request, peer) {
            tracing::warn!(
                target: "neha::gateway",
                event = "gateway.pool.forward_loop",
                space = %placement.id,
                pool = %placement.compute_pool,
                "refusing a forwarded request whose compute pool is still remote"
            );
            return StatusCode::BAD_GATEWAY.into_response();
        }
        let Some(upstream) = self.select_pool_gateway(&placement.compute_pool) else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        self.forward_pool(request, peer, placement, upstream).await
    }

    /// Forwards one request to a remote compute-pool Gateway over HTTP or HTTPS.
    ///
    /// Bodies stream through, WebSocket upgrades tunnel through the pooled
    /// HTTPS client, and a connect or upstream failure stays a Gateway error
    /// with no fallback to a local Pod.
    async fn forward_pool(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        placement: &SpacePlacement,
        upstream: PoolGatewayUrl,
    ) -> Response {
        let (parts, body) = request.into_parts();
        let on_upgrade = parts.extensions.get::<HyperOnUpgrade>().cloned();
        let mut body = body;
        let replay = Replay::new(&parts.headers, &mut body);
        let head = RequestHead {
            method: parts.method,
            uri: parts.uri,
            headers: parts.headers,
            pool_forwarded: true,
        };
        let first_body = match &replay {
            Replay::Empty => Body::empty(),
            Replay::Continue(shared) => Body::new(ReplayBody::new(
                Arc::clone(shared),
                Arc::new(AtomicBool::new(false)),
            )),
            Replay::Never => Body::from_stream(body.into_data_stream()),
        };
        let continue_gate = match &replay {
            Replay::Continue(shared) => Some(Arc::clone(&shared.gate)),
            Replay::Empty | Replay::Never => None,
        };
        let target = Upstream::from_pool_gateway(&upstream);
        match self
            .send(head, first_body, target, peer, continue_gate)
            .await
        {
            Ok(response) => self.finish_response(response, on_upgrade).await,
            Err(error) => {
                tracing::warn!(
                    target: "neha::gateway",
                    event = "gateway.pool.forward_failed",
                    space = %placement.id,
                    pool = %placement.compute_pool,
                    upstream = %upstream.authority,
                    error = %error.message(),
                    connect = %error.is_connect(),
                    timeout = %error.is_timeout(),
                    "the remote compute-pool Gateway could not receive the request"
                );
                error.status().into_response()
            }
        }
    }

    /// Delivers one internal control request to the exact Pod named by
    /// `target_pod` in the Space's compute pool, without owner lookup, wake, or
    /// cold-control fallback. A dead Pod returns 503 instead of a false 204.
    async fn forward_exact_node(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        addr: SocketAddr,
    ) -> Response {
        let (parts, body) = request.into_parts();
        let on_upgrade = parts.extensions.get::<HyperOnUpgrade>().cloned();
        let mut body = body;
        let replay = Replay::new(&parts.headers, &mut body);
        let head = RequestHead {
            method: parts.method,
            uri: parts.uri,
            headers: parts.headers,
            pool_forwarded: false,
        };
        let first_body = match &replay {
            Replay::Empty => Body::empty(),
            Replay::Continue(shared) => Body::new(ReplayBody::new(
                Arc::clone(shared),
                Arc::new(AtomicBool::new(false)),
            )),
            Replay::Never => Body::from_stream(body.into_data_stream()),
        };
        let continue_gate = match &replay {
            Replay::Continue(shared) => Some(Arc::clone(&shared.gate)),
            Replay::Empty | Replay::Never => None,
        };
        match self
            .send(head, first_body, Upstream::http(addr), peer, continue_gate)
            .await
        {
            Ok(response) => self.finish_response(response, on_upgrade).await,
            Err(error) => {
                tracing::warn!(
                    target: "neha::gateway",
                    event = "gateway.internal_target_pod_failed",
                    upstream = %addr,
                    error = %error.message(),
                    connect = %error.is_connect(),
                    timeout = %error.is_timeout(),
                    "the target_pod control request could not reach the Pod"
                );
                if error.is_connect() {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                } else {
                    error.status().into_response()
                }
            }
        }
    }

    async fn finish_response(
        &self,
        mut response: hyper::Response<Incoming>,
        on_upgrade: Option<HyperOnUpgrade>,
    ) -> Response {
        let status = response.status();
        let backend_upgrade = hyper::upgrade::on(&mut response);
        let headers = end_to_end_headers(response.headers());
        if status == StatusCode::SWITCHING_PROTOCOLS {
            let Some(on_upgrade) = on_upgrade else {
                return StatusCode::BAD_GATEWAY.into_response();
            };
            let mut headers = headers;
            headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
            headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
            let idle = self.config.websocket_idle_timeout;
            let shutdown = self.tunnel_shutdown.subscribe();
            self.spawn_tunnel(async move {
                if let Err(error) = tunnel(on_upgrade, backend_upgrade, idle, shutdown).await {
                    tracing::debug!(
                        target: "neha::gateway",
                        event = "gateway.tunnel_failed",
                        error = %error,
                        "an upgraded connection failed"
                    );
                }
            });
            let mut response = Response::new(Body::empty());
            *response.status_mut() = status;
            *response.headers_mut() = headers;
            return response;
        }
        let mut response =
            Response::new(Body::from_stream(response.into_body().into_data_stream()));
        *response.status_mut() = status;
        *response.headers_mut() = headers;
        response
    }
}

enum WakeOutcome {
    /// The named Pod accepted the wake and can serve the request.
    Ready(SocketAddr),
    Owner(SocketAddr),
    Failed(StatusCode),
}

enum WakeAttempt {
    Ready,
    Owner(SocketAddr),
    /// The Pod answered `421` without naming an untried owner the snapshot knows.
    Misdirected {
        reported: Option<SocketAddr>,
    },
    Failed(StatusCode),
}

#[derive(Debug)]
enum SendError {
    /// The connector failed before Hyper could write the request head or body.
    Connect,
    /// An upstream connection closed or reset before response headers arrived
    /// (pooled keep-alive or fresh socket; request bytes may already have been
    /// written).
    ConnectionClosed(String),
    /// The upstream did not send response headers before the idle header deadline.
    Timeout,
    Other(String),
}

impl SendError {
    fn is_connect(&self) -> bool {
        matches!(self, Self::Connect)
    }

    fn is_connection_closed(&self) -> bool {
        matches!(self, Self::ConnectionClosed(_))
    }

    fn is_root_retryable(&self) -> bool {
        matches!(self, Self::Connect | Self::ConnectionClosed(_))
    }

    fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout)
    }

    fn status(&self) -> StatusCode {
        match self {
            Self::Timeout => StatusCode::GATEWAY_TIMEOUT,
            Self::Connect | Self::ConnectionClosed(_) | Self::Other(_) => StatusCode::BAD_GATEWAY,
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::Connect => "upstream connection failed",
            Self::Timeout => "upstream response headers timed out",
            Self::ConnectionClosed(message) | Self::Other(message) => message,
        }
    }
}

fn classify_client_error(error: hyper_util::client::legacy::Error) -> SendError {
    if error.is_connect() {
        return SendError::Connect;
    }
    if is_closed_before_response(&error) {
        return SendError::ConnectionClosed(error.to_string());
    }
    SendError::Other(error.to_string())
}

fn is_closed_before_response(error: &hyper_util::client::legacy::Error) -> bool {
    use std::error::Error as _;

    let Some(hyper_error) = error
        .source()
        .and_then(|source| source.downcast_ref::<hyper::Error>())
    else {
        return false;
    };
    if hyper_error.is_incomplete_message() || hyper_error.is_closed() || hyper_error.is_canceled() {
        return true;
    }
    hyper_error
        .source()
        .and_then(|source| source.downcast_ref::<std::io::Error>())
        .is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::UnexpectedEof
            )
        })
}

fn owner_addr_header(headers: &HeaderMap) -> Option<SocketAddr> {
    let mut values = headers.get_all(OWNER_ADDR_HEADER).iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    value.parse::<SocketAddr>().ok()
}

struct BodyProgress {
    start: Instant,
    last_progress_ms: AtomicU64,
}

impl BodyProgress {
    fn new(start: Instant) -> Self {
        Self {
            start,
            last_progress_ms: AtomicU64::new(0),
        }
    }

    fn record(&self) {
        let elapsed = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last_progress_ms.fetch_max(elapsed, Ordering::Relaxed);
    }

    fn deadline(&self, timeout: Duration) -> Instant {
        let elapsed = Duration::from_millis(self.last_progress_ms.load(Ordering::Relaxed));
        self.start + elapsed + timeout
    }
}

struct ProgressBody {
    inner: Body,
    progress: Arc<BodyProgress>,
}

impl ProgressBody {
    fn new(inner: Body, progress: Arc<BodyProgress>) -> Self {
        Self { inner, progress }
    }
}

impl HttpBody for ProgressBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let poll = Pin::new(&mut self.inner).poll_frame(cx);
        if let Poll::Ready(Some(Ok(ref frame))) = poll
            && frame.data_ref().is_some_and(|data| !data.is_empty())
        {
            self.progress.record();
        }
        poll
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

#[derive(Clone)]
struct RequestHead {
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    /// Whether this request crosses a compute-pool boundary to a remote Gateway.
    pool_forwarded: bool,
}

/// One upstream authority plus the scheme used to reach it.
#[derive(Clone, Debug)]
struct Upstream {
    scheme: &'static str,
    authority: String,
}

impl Upstream {
    fn http(authority: impl ToString) -> Self {
        Self {
            scheme: "http",
            authority: authority.to_string(),
        }
    }

    fn from_pool_gateway(url: &PoolGatewayUrl) -> Self {
        Self {
            scheme: if url.scheme == "https" {
                "https"
            } else {
                "http"
            },
            authority: url.authority.clone(),
        }
    }
}

impl std::fmt::Display for Upstream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}://{}", self.scheme, self.authority)
    }
}

fn rate_limited() -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::RETRY_AFTER, HeaderValue::from_static("1"))],
    )
        .into_response()
}

fn state_host(request: &Request<Body>) -> String {
    single_host(request.headers())
        .ok()
        .and_then(|host| authority_host(&host))
        .unwrap_or_default()
}

fn single_host(headers: &HeaderMap) -> Result<String, StatusCode> {
    let mut values = headers.get_all(HOST).iter();
    let value = values.next().ok_or(StatusCode::BAD_REQUEST)?;
    if values.next().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let value = value.to_str().map_err(|_| StatusCode::BAD_REQUEST)?;
    if value.is_empty() || value.contains(char::is_whitespace) || value.contains('/') {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(value.to_owned())
}

fn authority_host(host: &str) -> Option<String> {
    let authority = host.parse::<axum::http::uri::Authority>().ok()?;
    Some(normalize_domain(authority.host()))
}

fn raw_target(uri: &Uri) -> String {
    uri.path_and_query()
        .map_or_else(|| uri.path().to_owned(), |value| value.as_str().to_owned())
}

/// Extracts the optional exact `?target_pod=<uuid>` selector from an internal
/// control request.
fn target_pod_query(uri: &Uri) -> Result<Option<Uuid>, StatusCode> {
    let Some(query) = uri.query() else {
        return Ok(None);
    };
    let mut target = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key != "target_pod" {
            continue;
        }
        if target.is_some() {
            return Err(StatusCode::BAD_REQUEST);
        }
        target = Some(value.parse::<Uuid>().map_err(|_| StatusCode::BAD_REQUEST)?);
    }
    Ok(target)
}

fn forwarded(
    config: &Config,
    peer: SocketAddr,
    headers: &HeaderMap,
) -> (std::net::IpAddr, &'static str) {
    if !trusted_peer(config, peer.ip()) {
        return (crate::config::canonical(peer.ip()), "http");
    }
    let ip = headers
        .get_all("x-forwarded-for")
        .iter()
        .next_back()
        .and_then(|value| value.to_str().ok())
        .and_then(forwarded_address)
        .filter(|ip| !ip.is_loopback() && !trusted_peer(config, *ip))
        .unwrap_or_else(|| crate::config::canonical(peer.ip()));
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| match value {
            "https" => Some("https"),
            "http" => Some("http"),
            _ => None,
        })
        .unwrap_or("http");
    (ip, proto)
}

fn is_websocket_upgrade(headers: &HeaderMap) -> bool {
    connection_tokens(headers).contains("upgrade")
        && headers
            .get(UPGRADE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
}

fn connection_tokens(headers: &HeaderMap) -> HashSet<String> {
    headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .collect()
}

fn end_to_end_headers(headers: &HeaderMap) -> HeaderMap {
    let mut removed: HashSet<HeaderName> = connection_tokens(headers)
        .into_iter()
        .filter_map(|value| HeaderName::from_bytes(value.as_bytes()).ok())
        .collect();
    for name in [
        CONNECTION,
        HeaderName::from_static("proxy-connection"),
        HeaderName::from_static("keep-alive"),
        HeaderName::from_static("proxy-authenticate"),
        HeaderName::from_static("proxy-authorization"),
        TE_HEADER,
        TRAILER,
        TRANSFER_ENCODING,
        UPGRADE,
        HOST,
        HeaderName::from_static(SIGNATURE_HEADER),
        HeaderName::from_static(OWNER_ADDR_HEADER),
        HeaderName::from_static("x-forwarded-for"),
        HeaderName::from_static("x-forwarded-proto"),
        HeaderName::from_static(POOL_FORWARDED_HEADER),
    ] {
        removed.insert(name);
    }
    let mut output = HeaderMap::new();
    for (name, value) in headers {
        if !removed.contains(name) {
            output.append(name.clone(), value.clone());
        }
    }
    output
}

const TE_HEADER: HeaderName = HeaderName::from_static("te");

enum Replay {
    Empty,
    Continue(Arc<SharedBody>),
    Never,
}

impl Replay {
    fn new(headers: &HeaderMap, body: &mut Body) -> Self {
        if body.size_hint().lower() == 0 && body.size_hint().upper() == Some(0) {
            return Self::Empty;
        }
        if is_websocket_upgrade(headers) {
            return Self::Never;
        }
        if headers
            .get(EXPECT)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.eq_ignore_ascii_case("100-continue"))
        {
            let size_hint = body.size_hint();
            return Self::Continue(Arc::new(SharedBody {
                stream: Mutex::new(Some(std::mem::take(body).into_data_stream())),
                started: AtomicBool::new(false),
                size_hint,
                gate: Arc::new(ContinueGate {
                    allowed: AtomicBool::new(false),
                    upstream_continued: AtomicBool::new(false),
                    notify: Arc::new(tokio::sync::Notify::new()),
                }),
            }));
        }
        Self::Never
    }
}

/// Rebuilds a request after a connector failure, before any request bytes exist.
///
/// `Continue` re-checks `started`: a connector error must leave it false. The
/// gate and abandoned handling match the existing 421 retry contract; streamed
/// bodies are never replayed.
fn connection_retry_body(
    replay: &Replay,
    head: &mut RequestHead,
    first_abandoned: &Arc<AtomicBool>,
) -> Option<Body> {
    match replay {
        Replay::Empty => Some(Body::empty()),
        Replay::Continue(shared) if !shared.started.load(Ordering::SeqCst) => {
            first_abandoned.store(true, Ordering::SeqCst);
            shared.gate.allowed.store(true, Ordering::SeqCst);
            head.headers.remove(EXPECT);
            Some(Body::new(ReplayBody::new(
                Arc::clone(shared),
                Arc::new(AtomicBool::new(false)),
            )))
        }
        Replay::Continue(_) | Replay::Never => None,
    }
}

struct SharedBody {
    stream: Mutex<Option<BodyDataStream>>,
    started: AtomicBool,
    size_hint: http_body::SizeHint,
    gate: Arc<ContinueGate>,
}

struct ContinueGate {
    allowed: AtomicBool,
    upstream_continued: AtomicBool,
    notify: Arc<tokio::sync::Notify>,
}

impl SharedBody {
    fn can_retry_after_421(&self) -> bool {
        !self.started.load(Ordering::SeqCst) && !self.gate.upstream_continued.load(Ordering::SeqCst)
    }
}

struct ReplayBody {
    shared: Arc<SharedBody>,
    notified: Option<Pin<Box<tokio::sync::futures::OwnedNotified>>>,
    abandoned: Arc<AtomicBool>,
}

impl ReplayBody {
    fn new(shared: Arc<SharedBody>, abandoned: Arc<AtomicBool>) -> Self {
        Self {
            shared,
            notified: None,
            abandoned,
        }
    }
}

impl HttpBody for ReplayBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        if this.abandoned.load(Ordering::SeqCst) {
            return Poll::Ready(None);
        }
        loop {
            if this.shared.gate.allowed.load(Ordering::SeqCst) {
                break;
            }
            let polled = {
                let notified = this.notified.get_or_insert_with(|| {
                    Box::pin(Arc::clone(&this.shared.gate.notify).notified_owned())
                });
                notified.as_mut().enable();
                if this.shared.gate.allowed.load(Ordering::SeqCst) {
                    Poll::Ready(())
                } else {
                    notified.as_mut().poll(cx)
                }
            };
            if polled.is_pending() {
                return Poll::Pending;
            }
            this.notified = None;
        }
        this.shared.started.store(true, Ordering::SeqCst);
        let mut stream = this.shared.stream.lock().expect("replayable request body");
        let stream = stream
            .as_mut()
            .expect("a replayable body is polled only once per attempt");
        Pin::new(stream).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        if self.abandoned.load(Ordering::SeqCst) {
            return true;
        }
        self.shared
            .stream
            .lock()
            .expect("replayable request body")
            .as_ref()
            .is_none_or(|stream| stream.is_end_stream())
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.shared.size_hint
    }
}

async fn tunnel(
    client: HyperOnUpgrade,
    backend: HyperOnUpgrade,
    idle_timeout: Duration,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> std::io::Result<()> {
    let (client, backend) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(client, backend)
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "WebSocket upgrade timeout"))?;
    let client = client.map_err(|error| std::io::Error::other(error.to_string()))?;
    let backend = backend.map_err(|error| std::io::Error::other(error.to_string()))?;
    let (mut client_read, mut client_write) = upgraded_io(client)?;
    let (mut backend_read, mut backend_write) = upgraded_io(backend)?;
    let (activity, _) = tokio::sync::watch::channel(Instant::now());
    let mut frames = FrameProgress::default();
    let outcome = {
        let to_backend = copy_direction(
            &mut client_read,
            &mut backend_write,
            idle_timeout,
            activity.clone(),
        );
        let to_client = copy_to_client(
            &mut backend_read,
            &mut client_write,
            &mut frames,
            &mut shutdown,
            idle_timeout,
            activity.clone(),
        );
        tokio::select! {
            result = to_backend => TunnelOutcome::Ended(result),
            result = to_client => match result {
                Ok(CopyOutcome::Ended) => TunnelOutcome::Ended(Ok(())),
                Ok(CopyOutcome::Close(close_started)) => TunnelOutcome::Shutdown { close_started },
                Err(error) => TunnelOutcome::Ended(Err(error)),
            },
        }
    };
    match outcome {
        TunnelOutcome::Ended(result) => result,
        TunnelOutcome::Shutdown { close_started } => {
            // The listener is being replaced. A standard `1012` tells the
            // client to reconnect to the new Pod instead of treating the drop
            // as a failed connection, unless the Space already sent a Close.
            if !frames.close_sent() {
                client_write.write_all(&WS_RESTART_CLOSE_FRAME).await?;
                client_write.flush().await?;
            }
            // Half-close and drain briefly so active client writers finish
            // reading the `1012` frame instead of hitting a Linux TCP RST.
            let _ = client_write.shutdown().await;
            drop(backend_read);
            drop(backend_write);
            let deadline = close_started + TUNNEL_CLOSE_GRACE;
            let mut discard = [0_u8; 1024];
            while Instant::now() < deadline {
                match tokio::time::timeout_at(deadline, client_read.read(&mut discard)).await {
                    Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
                    Ok(Ok(_)) => {}
                }
            }
            Ok(())
        }
    }
}

enum TunnelOutcome {
    Ended(std::io::Result<()>),
    Shutdown { close_started: Instant },
}

/// Tracks WebSocket frame boundaries and server-sent Close frames on the
/// Space→client byte stream.
///
/// The tunnel forwards frames as opaque bytes, but it must know where a frame
/// ends before injecting a close frame: close bytes written inside another
/// frame are read as message payload and corrupt the stream, and a duplicate
/// close frame must not follow one the Space already sent.
#[derive(Default)]
struct FrameProgress {
    state: FrameState,
    close_sent: bool,
}

#[derive(Default)]
enum FrameState {
    /// No frame bytes are outstanding; a close frame may start now.
    #[default]
    Boundary,
    /// Collecting a frame header (2..=14 bytes: base + extended length + mask).
    Header {
        bytes: [u8; 14],
        len: u8,
        needed: Option<u8>,
    },
    /// Forwarding the rest of a frame's payload.
    Payload { remaining: u64 },
}

impl FrameProgress {
    fn at_boundary(&self) -> bool {
        matches!(self.state, FrameState::Boundary)
    }

    fn close_sent(&self) -> bool {
        self.close_sent
    }

    /// Maximum bytes that may be read without ever crossing into the next frame.
    fn bytes_until_boundary(&self) -> usize {
        match self.state {
            FrameState::Boundary => 0,
            FrameState::Header { needed: None, .. } => 1,
            FrameState::Header {
                len,
                needed: Some(needed),
                ..
            } => usize::from(needed - len),
            FrameState::Payload { remaining } => {
                usize::try_from(remaining.min(TUNNEL_BUFFER as u64))
                    .expect("a bounded read length fits usize")
            }
        }
    }

    /// Advances over one already-forwarded chunk of the Space→client stream.
    fn advance(&mut self, mut bytes: &[u8]) {
        loop {
            match self.state {
                FrameState::Boundary => {
                    let Some((&first, rest)) = bytes.split_first() else {
                        return;
                    };
                    bytes = rest;
                    let mut header = [0_u8; 14];
                    header[0] = first;
                    self.state = FrameState::Header {
                        bytes: header,
                        len: 1,
                        needed: None,
                    };
                }
                FrameState::Header {
                    bytes: mut header,
                    mut len,
                    mut needed,
                } => {
                    if needed.is_none() {
                        let Some((&second, rest)) = bytes.split_first() else {
                            return;
                        };
                        header[1] = second;
                        len = 2;
                        bytes = rest;
                        let base: u8 = match second & 0x7f {
                            126 => 4,
                            127 => 10,
                            _ => 2,
                        };
                        let masked = second & 0x80 != 0;
                        needed = Some(base + if masked { 4 } else { 0 });
                    }
                    let needed_len = needed.expect("header length determined after byte 2");
                    let missing = usize::from(needed_len - len);
                    let take = missing.min(bytes.len());
                    let start = usize::from(len);
                    header[start..start + take].copy_from_slice(&bytes[..take]);
                    len += u8::try_from(take).expect("header slice fits in 14 bytes");
                    bytes = &bytes[take..];
                    if len < needed_len {
                        self.state = FrameState::Header {
                            bytes: header,
                            len,
                            needed: Some(needed_len),
                        };
                        return;
                    }
                    if header[0] & 0x0f == 0x8 {
                        self.close_sent = true;
                    }
                    let payload = match header[1] & 0x7f {
                        126 => u64::from(u16::from_be_bytes([header[2], header[3]])),
                        127 => {
                            let mut length = [0_u8; 8];
                            length.copy_from_slice(&header[2..10]);
                            u64::from_be_bytes(length)
                        }
                        single => u64::from(single),
                    };
                    self.state = if payload == 0 {
                        FrameState::Boundary
                    } else {
                        FrameState::Payload { remaining: payload }
                    };
                }
                FrameState::Payload { mut remaining } => {
                    if bytes.is_empty() {
                        return;
                    }
                    let take = usize::try_from(remaining.min(bytes.len() as u64))
                        .expect("a consumed payload chunk fits the buffer");
                    remaining -= take as u64;
                    bytes = &bytes[take..];
                    self.state = if remaining == 0 {
                        FrameState::Boundary
                    } else {
                        FrameState::Payload { remaining }
                    };
                }
            }
        }
    }
}

/// How the Space→client copy ended.
#[derive(Debug)]
enum CopyOutcome {
    /// The Space closed its side of the tunnel.
    Ended,
    /// Shutdown arrived with the copy on a WebSocket frame boundary.
    Close(Instant),
}

/// Copies the Space's bytes to the client until the connection ends, the idle
/// timeout expires, or shutdown can close the tunnel at a frame boundary.
///
/// A close frame may only start a fresh WebSocket frame. When a frame is in
/// flight the copy reads at most [`FrameProgress::bytes_until_boundary`] bytes
/// per iteration so zero bytes of a subsequent frame are forwarded past the
/// boundary; the caller bounds the wait with [`TUNNEL_CLOSE_GRACE`].
async fn copy_to_client<R, W>(
    reader: &mut R,
    writer: &mut W,
    frames: &mut FrameProgress,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
    idle_timeout: Duration,
    activity: tokio::sync::watch::Sender<Instant>,
) -> std::io::Result<CopyOutcome>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = [0_u8; TUNNEL_BUFFER];
    let mut changed = activity.subscribe();
    let mut close_started: Option<Instant> = None;
    loop {
        if close_started.is_none() && *shutdown.borrow() {
            close_started = Some(Instant::now());
        }
        if let Some(started) = close_started
            && frames.at_boundary()
        {
            return Ok(CopyOutcome::Close(started));
        }
        if close_started.is_some() {
            // Finish only the frame in flight without reading into the next one.
            let limit = frames.bytes_until_boundary();
            let read = reader.read(&mut buffer[..limit]).await?;
            if read == 0 {
                return Ok(CopyOutcome::Ended);
            }
            activity.send_replace(Instant::now());
            writer.write_all(&buffer[..read]).await?;
            writer.flush().await?;
            frames.advance(&buffer[..read]);
            continue;
        }
        let deadline = *changed.borrow() + idle_timeout;
        tokio::select! {
            result = reader.read(&mut buffer) => {
                let read = result?;
                if read == 0 {
                    return Ok(CopyOutcome::Ended);
                }
                activity.send_replace(Instant::now());
                writer.write_all(&buffer[..read]).await?;
                writer.flush().await?;
                frames.advance(&buffer[..read]);
            }
            // `changed` only wakes the copy; the loop head adopts the flag so
            // no `watch::Ref` is held across an await in this `Send` future.
            result = shutdown.changed() => {
                if result.is_err() {
                    close_started = Some(Instant::now());
                }
            }
            _ = changed.changed() => {}
            _ = tokio::time::sleep_until(deadline) => {
                if Instant::now() >= *changed.borrow() + idle_timeout {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "WebSocket idle timeout",
                    ));
                }
            }
        }
    }
}

/// Wraps any upgraded stream as Tokio I/O.
///
/// `Upgraded` already rewinds bytes Hyper buffered before the upgrade and
/// implements Hyper I/O traits for both plain TCP and TLS connections, so the
/// same tunnel code carries WebSockets over local HTTP and cross-pool HTTPS.
fn upgraded_io(upgraded: Upgraded) -> std::io::Result<(BoxRead, BoxWrite)> {
    let (read, write) = tokio::io::split(WithTokioIo::new(upgraded));
    Ok((Box::pin(read), Box::pin(write)))
}

async fn copy_direction<R, W>(
    reader: &mut R,
    writer: &mut W,
    idle_timeout: Duration,
    activity: tokio::sync::watch::Sender<Instant>,
) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = [0_u8; TUNNEL_BUFFER];
    let mut changed = activity.subscribe();
    loop {
        let deadline = *changed.borrow() + idle_timeout;
        tokio::select! {
            result = reader.read(&mut buffer) => {
                let read = result?;
                if read == 0 {
                    return Ok(());
                }
                activity.send_replace(Instant::now());
                writer.write_all(&buffer[..read]).await?;
                writer.flush().await?;
            }
            _ = tokio::time::sleep_until(deadline) => {
                if Instant::now() >= *changed.borrow() + idle_timeout {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "WebSocket idle timeout",
                    ));
                }
            }
            _ = changed.changed() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ABSENT_SPACE_TTL, CachedOwner, Config, CopyOutcome, FrameProgress, MAX_ABSENT_SPACES,
        MAX_REMEMBERED_OWNERS, MAX_SPACE_CACHE_ENTRIES, MAX_UNKNOWN_KEYS, NEGATIVE_CACHE_TTL,
        NegativeCache, OwnerRefreshState, REMEMBERED_OWNERS_EVICT_BATCH, Replay, ReplayBody,
        SNAPSHOT_GRACE, SPACE_CACHE_EVICT_BATCH, SPACE_CACHE_TTL, SpaceCache, SpaceSelector, State,
        UnknownLimiter, copy_to_client, remember_cached_owner, resolve_placement_owner,
        snapshot_expired,
    };
    use crate::directory::{ClusterDirectory, ClusterNode, DirectoryError, SpacePlacement};
    use axum::body::Body;
    use axum::http::StatusCode;
    use futures_util::future::BoxFuture;
    use http_body::Body as _;
    use neha::id::Id;
    use std::collections::HashMap;
    use std::future::poll_fn;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::task::Poll;
    use std::time::Duration;
    use tokio::time::Instant;
    use uuid::Uuid;

    struct CountingDirectory {
        nodes: Mutex<Vec<ClusterNode>>,
        reads: AtomicUsize,
    }

    impl ClusterDirectory for CountingDirectory {
        fn nodes_snapshot(&self) -> BoxFuture<'_, Result<Vec<ClusterNode>, DirectoryError>> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            let nodes = self.nodes.lock().expect("directory lock").clone();
            Box::pin(async move { Ok(nodes) })
        }

        fn lookup_space_by_address<'a>(
            &'a self,
            _address: &'a str,
        ) -> BoxFuture<'a, Result<Option<SpacePlacement>, DirectoryError>> {
            Box::pin(async { Ok(None) })
        }

        fn lookup_space_by_id(
            &self,
            _id: Id,
        ) -> BoxFuture<'_, Result<Option<SpacePlacement>, DirectoryError>> {
            Box::pin(async { Ok(None) })
        }
    }

    /// A directory whose Space placements can be updated by a test.
    struct PlacementDirectory {
        nodes: Mutex<Vec<ClusterNode>>,
        placements: Mutex<HashMap<String, SpacePlacement>>,
        reads: AtomicUsize,
    }

    impl ClusterDirectory for PlacementDirectory {
        fn nodes_snapshot(&self) -> BoxFuture<'_, Result<Vec<ClusterNode>, DirectoryError>> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            let nodes = self.nodes.lock().expect("directory lock").clone();
            Box::pin(async move { Ok(nodes) })
        }

        fn lookup_space_by_address<'a>(
            &'a self,
            address: &'a str,
        ) -> BoxFuture<'a, Result<Option<SpacePlacement>, DirectoryError>> {
            let placement = self
                .placements
                .lock()
                .expect("directory lock")
                .get(address)
                .filter(|placement| placement.active)
                .cloned();
            Box::pin(async move { Ok(placement) })
        }

        fn lookup_space_by_id(
            &self,
            id: Id,
        ) -> BoxFuture<'_, Result<Option<SpacePlacement>, DirectoryError>> {
            let placement = self
                .placements
                .lock()
                .expect("directory lock")
                .values()
                .find(|placement| placement.id == id)
                .cloned();
            Box::pin(async move { Ok(placement) })
        }
    }

    fn placement(id: Id, owner_pod: Option<Uuid>) -> SpacePlacement {
        SpacePlacement {
            id,
            owner: None,
            owner_pod,
            active: true,
            compute_pool: "default".to_owned(),
        }
    }

    fn config() -> Config {
        Config {
            domain: "neha.example".to_owned(),
            root_upstreams: Vec::new(),
            single_space_address: None,
            public_pages_origin: None,
            local_compute_pools: vec!["default".to_owned()],
            compute_pool_gateways: HashMap::new(),
            pool_only: false,
            secret: b"test-secret".to_vec(),
            trusted_proxies: Vec::new(),
            connect_timeout: Duration::from_millis(750),
            cold_wake_timeout: Duration::from_secs(2),
            response_header_timeout: Duration::from_secs(30),
            refresh_interval: Duration::from_secs(1),
            websocket_idle_timeout: Duration::from_secs(300),
            unknown_rate_limit: 20,
            unknown_rate_window: Duration::from_secs(10),
        }
    }

    fn test_directory() -> Arc<PlacementDirectory> {
        Arc::new(PlacementDirectory {
            nodes: Mutex::new(Vec::new()),
            placements: Mutex::new(HashMap::new()),
            reads: AtomicUsize::new(0),
        })
    }

    #[tokio::test]
    async fn graceful_shutdown_stops_the_tasks_without_marking_the_gateway_fatal() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let running = super::start(config(), listener, test_directory(), None)
            .await
            .unwrap();
        let state = Arc::clone(&running.state);
        running.shutdown().await;
        assert!(!state.internal_fatal.load(Ordering::SeqCst));
        assert_eq!(state.health(false).status(), StatusCode::OK);
        assert_eq!(
            state.health(true).status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "a stopped Gateway stays not-ready"
        );
    }

    #[tokio::test]
    async fn an_unexpected_listener_exit_marks_the_gateway_fatal_and_wakes_wait_fatal() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut running = super::start(config(), listener, test_directory(), None)
            .await
            .unwrap();
        let state = Arc::clone(&running.state);
        // Ending the listener without draining simulates an unexpected exit.
        running.shutdown_tx.send(true).unwrap();
        let reason = tokio::time::timeout(Duration::from_secs(1), running.wait_fatal())
            .await
            .expect("the listener exit must resolve wait_fatal");
        assert_eq!(reason, super::LISTENER_EXIT_REASON);
        assert!(state.internal_fatal.load(Ordering::SeqCst));
        assert_eq!(
            state.health(false).status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(state.health(true).status(), StatusCode::SERVICE_UNAVAILABLE);
        running.shutdown().await;
    }

    #[test]
    fn a_snapshot_remains_usable_through_the_heartbeat_grace_window() {
        let now = Instant::now();
        assert!(!snapshot_expired(now - Duration::from_secs(3), now));
        assert!(snapshot_expired(
            now - SNAPSHOT_GRACE - Duration::from_secs(1),
            now
        ));
    }

    #[test]
    fn unknown_limiter_evicts_the_oldest_window_instead_of_rejecting_new_hosts() {
        let mut limiter = UnknownLimiter::default();
        let peer = "203.0.113.1".parse().unwrap();
        for index in 0..MAX_UNKNOWN_KEYS {
            assert!(limiter.allow(&format!("space-{index}"), peer, 1, Duration::from_secs(10)));
        }
        assert_eq!(limiter.windows.len(), MAX_UNKNOWN_KEYS);
        assert!(limiter.allow("new-space", peer, 1, Duration::from_secs(10)));
        assert_eq!(limiter.windows.len(), MAX_UNKNOWN_KEYS);
    }

    #[test]
    fn negative_cache_is_bounded_expires_and_removes_active_spaces() {
        let now = Instant::now();
        let mut cache = NegativeCache::default();
        for index in 0..MAX_UNKNOWN_KEYS {
            cache.insert(
                format!("space-{index}"),
                now + Duration::from_nanos(index as u64),
            );
        }
        cache.insert(
            "new-space".to_owned(),
            now + Duration::from_nanos(MAX_UNKNOWN_KEYS as u64),
        );
        assert!(!cache.contains(
            "space-0",
            now + Duration::from_nanos(MAX_UNKNOWN_KEYS as u64)
        ));
        assert!(cache.contains(
            "new-space",
            now + Duration::from_nanos(MAX_UNKNOWN_KEYS as u64)
        ));
        assert!(!cache.contains(
            "new-space",
            now + NEGATIVE_CACHE_TTL + Duration::from_nanos(MAX_UNKNOWN_KEYS as u64 + 1),
        ));

        cache.insert("active-space".to_owned(), now);
        cache.remove("active-space");
        assert!(!cache.contains("active-space", now));
        cache.insert("cleared-space".to_owned(), now);
        cache.clear();
        assert!(!cache.contains("cleared-space", now));
    }

    #[test]
    fn space_cache_is_bounded_expires_and_invalidates_only_one_space() {
        let base = Instant::now();
        let later = base + Duration::from_secs(1);
        let mut cache = SpaceCache::default();
        for index in 0..MAX_SPACE_CACHE_ENTRIES {
            let fetched_at = base + Duration::from_nanos(index as u64);
            cache.insert_address(
                &format!("space-{index}"),
                SpacePlacement {
                    id: Id::from_deterministic(index as u64, &[]),
                    owner: None,
                    owner_pod: None,
                    active: true,
                    compute_pool: "default".to_owned(),
                },
                base,
                fetched_at,
                SPACE_CACHE_TTL,
            );
        }
        assert_eq!(cache.by_address.len(), MAX_SPACE_CACHE_ENTRIES);
        assert!(
            cache
                .peek_by_address(&format!("space-{}", MAX_SPACE_CACHE_ENTRIES - 1), base)
                .is_some()
        );
        cache.insert_address(
            "new-space",
            SpacePlacement {
                id: Id::from_deterministic(MAX_SPACE_CACHE_ENTRIES as u64 + 1, &[]),
                owner: None,
                owner_pod: None,
                active: true,
                compute_pool: "default".to_owned(),
            },
            base,
            later,
            SPACE_CACHE_TTL,
        );
        assert_eq!(
            cache.by_address.len() + cache.by_id.len(),
            MAX_SPACE_CACHE_ENTRIES - SPACE_CACHE_EVICT_BATCH + 1
        );
        assert!(cache.peek_by_address("space-0", later).is_none());
        assert!(
            cache
                .peek_by_address(&format!("space-{SPACE_CACHE_EVICT_BATCH}"), later)
                .is_some(),
            "only the oldest batch is evicted"
        );
        assert!(cache.peek_by_address("new-space", later).is_some());
        cache.age(Duration::from_secs(31));
        let expired_at = later + SPACE_CACHE_TTL + Duration::from_millis(1);
        assert!(cache.peek_by_address("new-space", expired_at).is_none());
        cache.prune_expired(expired_at);
        assert!(cache.by_address.is_empty());
        assert!(cache.addresses.is_empty());

        let mut by_id = SpaceCache::default();
        for index in 0..MAX_SPACE_CACHE_ENTRIES {
            let fetched_at = base + Duration::from_nanos(index as u64);
            by_id.insert_id(
                SpacePlacement {
                    id: Id::from_deterministic(1_000_000 + index as u64, &[]),
                    owner: None,
                    owner_pod: None,
                    active: true,
                    compute_pool: "default".to_owned(),
                },
                base,
                fetched_at,
                SPACE_CACHE_TTL,
            );
        }
        assert_eq!(by_id.by_id.len(), MAX_SPACE_CACHE_ENTRIES);
        let newest = Id::from_deterministic(2_000_000, &[]);
        by_id.insert_id(
            SpacePlacement {
                id: newest,
                owner: None,
                owner_pod: None,
                active: true,
                compute_pool: "default".to_owned(),
            },
            base,
            later,
            SPACE_CACHE_TTL,
        );
        assert_eq!(
            by_id.by_address.len() + by_id.by_id.len(),
            MAX_SPACE_CACHE_ENTRIES - SPACE_CACHE_EVICT_BATCH + 1
        );
        assert!(
            by_id
                .peek_by_id(Id::from_deterministic(1_000_000, &[]), base)
                .is_none()
        );
        assert!(by_id.peek_by_id(newest, base).is_some());

        let mut expired = SpaceCache::default();
        let old = base - Duration::from_secs(60);
        for index in 0..MAX_SPACE_CACHE_ENTRIES {
            expired.insert_address(
                &format!("old-{index}"),
                SpacePlacement {
                    id: Id::from_deterministic(4_000_000 + index as u64, &[]),
                    owner: None,
                    owner_pod: None,
                    active: true,
                    compute_pool: "default".to_owned(),
                },
                old,
                old,
                Duration::from_secs(1),
            );
        }
        expired.insert_address(
            "fresh",
            SpacePlacement {
                id: Id::from_deterministic(5_000_000, &[]),
                owner: None,
                owner_pod: None,
                active: true,
                compute_pool: "default".to_owned(),
            },
            base,
            base,
            SPACE_CACHE_TTL,
        );
        assert_eq!(expired.by_address.len(), 1);
        assert!(expired.peek_by_address("fresh", base).is_some());

        let first = Id::from_deterministic(3_000_000, &[]);
        let second = Id::from_deterministic(3_000_001, &[]);
        let mut single = SpaceCache::default();
        single.insert_address(
            "first",
            SpacePlacement {
                id: first,
                owner: None,
                owner_pod: None,
                active: true,
                compute_pool: "default".to_owned(),
            },
            base,
            base,
            SPACE_CACHE_TTL,
        );
        single.insert_address(
            "second",
            SpacePlacement {
                id: second,
                owner: None,
                owner_pod: None,
                active: true,
                compute_pool: "default".to_owned(),
            },
            base,
            base,
            SPACE_CACHE_TTL,
        );
        single.insert_id(
            SpacePlacement {
                id: first,
                owner: None,
                owner_pod: None,
                active: true,
                compute_pool: "default".to_owned(),
            },
            base,
            base,
            SPACE_CACHE_TTL,
        );
        single.invalidate(first, SpaceSelector::Address("first"));
        assert!(single.peek_by_address("first", base).is_none());
        assert!(single.peek_by_id(first, base).is_none());
        assert!(single.peek_by_address("second", base).is_some());
    }

    #[test]
    fn resolve_placement_owner_prefers_a_live_owner_then_the_same_pool_owner_pod() {
        let owner_addr: SocketAddr = "127.0.0.1:7001".parse().unwrap();
        let pod_addr: SocketAddr = "127.0.0.1:7002".parse().unwrap();
        let foreign_addr: SocketAddr = "127.0.0.1:7003".parse().unwrap();
        let pod_id = Uuid::new_v4();
        let snapshot = super::NodeSnapshot {
            nodes: vec![
                ClusterNode {
                    pod_id: Uuid::new_v4(),
                    addr: owner_addr,
                    draining: false,
                    compute_pool: "default".to_owned(),
                },
                ClusterNode {
                    pod_id,
                    addr: pod_addr,
                    draining: false,
                    compute_pool: "default".to_owned(),
                },
            ],
        };
        let with_owner = |owner, owner_pod| SpacePlacement {
            id: Id::from_deterministic(1, &[]),
            owner,
            owner_pod,
            active: true,
            compute_pool: "default".to_owned(),
        };
        assert_eq!(
            resolve_placement_owner(&with_owner(Some(owner_addr), None), &snapshot),
            Some(owner_addr)
        );
        assert_eq!(
            resolve_placement_owner(&with_owner(None, Some(pod_id)), &snapshot),
            Some(pod_addr)
        );
        assert_eq!(
            resolve_placement_owner(
                &with_owner(Some("127.0.0.1:9".parse().unwrap()), Some(pod_id)),
                &snapshot
            ),
            Some(pod_addr),
            "a stale lease address falls back to the recorded owner_pod"
        );

        let foreign_only = super::NodeSnapshot {
            nodes: vec![ClusterNode {
                pod_id,
                addr: foreign_addr,
                draining: false,
                compute_pool: "other".to_owned(),
            }],
        };
        assert_eq!(
            resolve_placement_owner(&with_owner(None, Some(pod_id)), &foreign_only),
            None,
            "owner_pod is resolved strictly within the Space compute pool"
        );
        assert_eq!(
            resolve_placement_owner(&with_owner(Some(foreign_addr), Some(pod_id)), &foreign_only),
            None
        );
    }

    #[test]
    fn remembered_owners_trim_expired_entries_then_evict_the_oldest_batch() {
        let base = Instant::now() + Duration::from_secs(10);
        let addr: SocketAddr = "127.0.0.1:7001".parse().unwrap();
        let mut expired = HashMap::new();
        for index in 0..MAX_REMEMBERED_OWNERS {
            expired.insert(
                Id::from_deterministic(index as u64, &[]),
                CachedOwner {
                    addr,
                    expires_at: base,
                },
            );
        }
        let fresh = Id::from_deterministic(MAX_REMEMBERED_OWNERS as u64 + 1, &[]);
        remember_cached_owner(
            &mut expired,
            fresh,
            addr,
            base + Duration::from_secs(30),
            base,
        );
        assert_eq!(
            expired.len(),
            1,
            "expired owners are trimmed before any eviction"
        );
        assert!(expired.contains_key(&fresh));

        let mut full = HashMap::new();
        for index in 0..MAX_REMEMBERED_OWNERS {
            full.insert(
                Id::from_deterministic(index as u64, &[]),
                CachedOwner {
                    addr,
                    expires_at: base + Duration::from_nanos(index as u64 + 1),
                },
            );
        }
        let newest = Id::from_deterministic(MAX_REMEMBERED_OWNERS as u64 + 1, &[]);
        remember_cached_owner(
            &mut full,
            newest,
            addr,
            base + Duration::from_secs(30),
            base,
        );
        assert_eq!(
            full.len(),
            MAX_REMEMBERED_OWNERS - REMEMBERED_OWNERS_EVICT_BATCH + 1
        );
        for index in 0..REMEMBERED_OWNERS_EVICT_BATCH {
            assert!(
                !full.contains_key(&Id::from_deterministic(index as u64, &[])),
                "owner {index} was among the oldest evicted batch"
            );
        }
        assert!(full.contains_key(&Id::from_deterministic(
            REMEMBERED_OWNERS_EVICT_BATCH as u64,
            &[]
        )));
        assert!(full.contains_key(&newest));
    }

    #[tokio::test]
    async fn remember_owner_updates_both_caches_and_error_paths_clear_owner_pod() {
        let addr: SocketAddr = "127.0.0.1:7001".parse().unwrap();
        let node = ClusterNode {
            pod_id: Uuid::new_v4(),
            addr,
            draining: false,
            compute_pool: "default".to_owned(),
        };
        let directory = Arc::new(PlacementDirectory {
            nodes: Mutex::new(vec![node.clone()]),
            placements: Mutex::new(HashMap::new()),
            reads: AtomicUsize::new(0),
        });
        let state = Arc::new(State::new(config(), directory, None).await.unwrap());
        let space = placement(Id::from_deterministic(7, &[]), None);
        let snapshot = state.snapshot().unwrap();
        let now = Instant::now();
        state.space_cache.lock().unwrap().insert_address(
            "space",
            space.clone(),
            now,
            now,
            SPACE_CACHE_TTL,
        );
        state.remember_owner(&space, &snapshot, addr);
        {
            let owners = state.owners.lock().unwrap();
            let cached = owners.get(&space.id).expect("owner is remembered");
            assert_eq!(cached.addr, addr);
        }
        let cached = state
            .cached_space(SpaceSelector::Address("space"), Instant::now())
            .expect("cached placement");
        assert_eq!(cached.owner, Some(addr));
        assert_eq!(
            cached.owner_pod,
            Some(node.pod_id),
            "remember_owner writes the authoritative Pod id through the single update entry"
        );

        state.invalidate_cached_space(SpaceSelector::Address("space"), space.id);
        assert!(!state.owners.lock().unwrap().contains_key(&space.id));
        assert!(
            state
                .cached_space(SpaceSelector::Address("space"), Instant::now())
                .is_none()
        );

        state.space_cache.lock().unwrap().insert_address(
            "space",
            space.clone(),
            now,
            now,
            SPACE_CACHE_TTL,
        );
        state.remember_owner(&space, &snapshot, addr);
        state.forget_owner(space.id);
        assert!(!state.owners.lock().unwrap().contains_key(&space.id));
        assert!(
            state
                .cached_space(SpaceSelector::Address("space"), Instant::now())
                .is_none()
        );
    }

    #[tokio::test]
    async fn resolve_unresolved_owner_reuses_fallback_placement_but_never_revives_an_absent_space()
    {
        let live = placement(Id::from_deterministic(10, &[]), None);
        let directory = Arc::new(PlacementDirectory {
            nodes: Mutex::new(Vec::new()),
            placements: Mutex::new(HashMap::from([("live".to_owned(), live.clone())])),
            reads: AtomicUsize::new(0),
        });
        let state = Arc::new(State::new(config(), directory.clone(), None).await.unwrap());
        state
            .owner_refresh_cooldown_ms
            .store(300_000, Ordering::SeqCst);
        let (_, resolved) = state
            .resolve_unresolved_owner(SpaceSelector::Address("live"), Some(&live))
            .await
            .unwrap();
        assert_eq!(resolved, Some(live.clone()));
        let reads = directory.reads.load(Ordering::SeqCst);
        assert_eq!(reads, 2, "startup plus one owner refresh");

        state.space_cache.lock().unwrap().clear();
        let (_, reused) = state
            .resolve_unresolved_owner(SpaceSelector::Address("live"), Some(&live))
            .await
            .unwrap();
        assert_eq!(
            reused,
            Some(live),
            "a live Space whose cache was invalidated inside another Space's cooldown \
             keeps its already-resolved placement"
        );
        assert_eq!(
            directory.reads.load(Ordering::SeqCst),
            reads,
            "the cooldown still suppresses another directory read"
        );

        let absent_directory = Arc::new(PlacementDirectory {
            nodes: Mutex::new(Vec::new()),
            placements: Mutex::new(HashMap::new()),
            reads: AtomicUsize::new(0),
        });
        let absent_state = Arc::new(
            State::new(config(), absent_directory.clone(), None)
                .await
                .unwrap(),
        );
        absent_state
            .owner_refresh_cooldown_ms
            .store(300_000, Ordering::SeqCst);
        let gone = placement(Id::from_deterministic(11, &[]), None);
        let (_, resolved) = absent_state
            .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone))
            .await
            .unwrap();
        assert!(
            resolved.is_none(),
            "the directory authoritatively says gone"
        );
        let reads = absent_directory.reads.load(Ordering::SeqCst);
        let (_, reused) = absent_state
            .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone))
            .await
            .unwrap();
        assert!(
            reused.is_none(),
            "an authoritatively absent Space is never resurrected from the fallback placement"
        );
        assert_eq!(absent_directory.reads.load(Ordering::SeqCst), reads);

        absent_directory
            .placements
            .lock()
            .unwrap()
            .insert("gone".to_owned(), gone.clone());
        absent_state
            .owner_refresh_cooldown_ms
            .store(0, Ordering::SeqCst);
        absent_state.owner_refresh.lock().unwrap().last_completed =
            Some(Instant::now() - Duration::from_secs(1));
        let (_, resolved) = absent_state
            .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone))
            .await
            .unwrap();
        assert_eq!(
            resolved,
            Some(gone.clone()),
            "a non-absent answer clears the remembered absence"
        );
        absent_state
            .owner_refresh_cooldown_ms
            .store(300_000, Ordering::SeqCst);
        absent_state.space_cache.lock().unwrap().clear();
        let (_, reused) = absent_state
            .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone))
            .await
            .unwrap();
        assert_eq!(reused, Some(gone));
    }

    #[test]
    fn absent_space_records_are_bounded_expire_and_clear_only_the_matching_space() {
        let base = Instant::now();
        let mut state = OwnerRefreshState::default();
        let placement_a = placement(Id::from_deterministic(100, &[]), None);
        let placement_b = placement(Id::from_deterministic(101, &[]), None);

        state.record_absent(
            SpaceSelector::Address("alpha"),
            Some(&placement_a),
            base,
            Duration::from_secs(30),
        );
        assert!(
            state.is_absent(SpaceSelector::Address("alpha"), Some(&placement_a), base),
            "an address-keyed absence is remembered under its address"
        );
        assert!(
            !state.is_absent(SpaceSelector::Id(placement_a.id), None, base),
            "an address-keyed absence must not block internal id control"
        );
        state.record_absent(
            SpaceSelector::Id(placement_b.id),
            Some(&placement_b),
            base,
            Duration::from_secs(30),
        );
        assert!(
            state.is_absent(SpaceSelector::Address("beta"), Some(&placement_b), base),
            "an id-keyed absence also proves the Space's address absent"
        );

        state.clear_absent(SpaceSelector::Address("alpha"), &placement_a, base);
        assert!(!state.is_absent(SpaceSelector::Address("alpha"), Some(&placement_a), base));
        assert!(state.is_absent(SpaceSelector::Id(placement_b.id), Some(&placement_b), base));
        assert!(state.is_absent(SpaceSelector::Address("beta"), Some(&placement_b), base));

        let placement_c = placement(Id::from_deterministic(102, &[]), None);
        state.record_absent(
            SpaceSelector::Address("gamma"),
            Some(&placement_c),
            base,
            Duration::from_secs(30),
        );
        state.clear_absent(SpaceSelector::Id(placement_c.id), &placement_c, base);
        assert!(
            !state.is_absent(SpaceSelector::Address("gamma"), Some(&placement_c), base),
            "an active refresh by id clears the address absence of the same Space"
        );

        let placement_d = placement(Id::from_deterministic(103, &[]), None);
        let disabled_d = SpacePlacement {
            active: false,
            ..placement_d.clone()
        };
        state.record_absent(
            SpaceSelector::Address("delta"),
            Some(&placement_d),
            base,
            Duration::from_secs(30),
        );
        state.record_absent(
            SpaceSelector::Id(placement_d.id),
            Some(&placement_d),
            base,
            Duration::from_secs(30),
        );
        state.clear_absent(SpaceSelector::Id(placement_d.id), &disabled_d, base);
        assert!(
            !state.is_absent(SpaceSelector::Id(placement_d.id), Some(&placement_d), base),
            "an inactive refresh by id clears only the id record"
        );
        assert!(
            state.is_absent(SpaceSelector::Address("delta"), Some(&placement_d), base),
            "an inactive refresh by id must keep the public address absence"
        );

        let later = base + Duration::from_secs(31);
        assert!(!state.is_absent(SpaceSelector::Id(placement_b.id), Some(&placement_b), later));
        assert!(
            state.absent.is_empty(),
            "expired records are pruned on query"
        );

        let mut bounded = OwnerRefreshState::default();
        for index in 0..MAX_ABSENT_SPACES {
            bounded.record_absent(
                SpaceSelector::Address(&format!("space-{index}")),
                None,
                base + Duration::from_nanos(index as u64),
                ABSENT_SPACE_TTL,
            );
        }
        assert_eq!(bounded.absent.len(), MAX_ABSENT_SPACES);
        bounded.record_absent(
            SpaceSelector::Address("space-new"),
            None,
            base + Duration::from_secs(1),
            ABSENT_SPACE_TTL,
        );
        assert!(bounded.absent.len() <= MAX_ABSENT_SPACES);
        assert!(!bounded.is_absent(
            SpaceSelector::Address("space-0"),
            None,
            base + Duration::from_secs(1)
        ));
        assert!(bounded.is_absent(
            SpaceSelector::Address("space-new"),
            None,
            base + Duration::from_secs(1)
        ));

        let mut expired = OwnerRefreshState::default();
        for index in 0..MAX_ABSENT_SPACES {
            expired.record_absent(
                SpaceSelector::Address(&format!("old-{index}")),
                None,
                base + Duration::from_nanos(index as u64),
                Duration::from_secs(1),
            );
        }
        let fresh_at = base + Duration::from_secs(2);
        expired.record_absent(
            SpaceSelector::Address("fresh"),
            None,
            fresh_at,
            ABSENT_SPACE_TTL,
        );
        assert_eq!(expired.absent.len(), 1);
        assert!(expired.is_absent(SpaceSelector::Address("fresh"), None, fresh_at));
    }

    #[tokio::test]
    async fn an_unrelated_refresh_does_not_clear_a_deleted_spaces_absence() {
        let gone = placement(Id::from_deterministic(20, &[]), None);
        let live = placement(Id::from_deterministic(21, &[]), None);
        let directory = Arc::new(PlacementDirectory {
            nodes: Mutex::new(Vec::new()),
            placements: Mutex::new(HashMap::from([("live".to_owned(), live.clone())])),
            reads: AtomicUsize::new(0),
        });
        let state = Arc::new(State::new(config(), directory.clone(), None).await.unwrap());
        state.owner_refresh_cooldown_ms.store(0, Ordering::SeqCst);

        let (_, resolved) = state
            .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone))
            .await
            .unwrap();
        assert!(resolved.is_none());
        assert_eq!(directory.reads.load(Ordering::SeqCst), 2);

        let guard = state.refresh_lock.lock().await;
        let live_state = Arc::clone(&state);
        let live_for_task = live.clone();
        let live_task = tokio::spawn(async move {
            live_state
                .resolve_unresolved_owner(SpaceSelector::Address("live"), Some(&live_for_task))
                .await
        });
        tokio::task::yield_now().await;
        let gone_state = Arc::clone(&state);
        let gone_for_task = gone.clone();
        let gone_task = tokio::spawn(async move {
            gone_state
                .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone_for_task))
                .await
        });
        tokio::task::yield_now().await;
        drop(guard);

        let (_, live_placement) = live_task.await.unwrap().unwrap();
        assert_eq!(live_placement, Some(live));
        let (_, stale) = gone_task.await.unwrap().unwrap();
        assert!(
            stale.is_none(),
            "an unrelated Ok(Some) refresh must not clear the deleted Space's absence"
        );
        assert_eq!(
            directory.reads.load(Ordering::SeqCst),
            3,
            "the delayed reuse requested before the refresh completed raises no new read"
        );

        state
            .owner_refresh_cooldown_ms
            .store(300_000, Ordering::SeqCst);
        let (_, by_address) = state
            .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone))
            .await
            .unwrap();
        assert!(
            by_address.is_none(),
            "an unrelated refresh must not clear the deleted Space's address absence"
        );
        assert_eq!(directory.reads.load(Ordering::SeqCst), 3);
        let (_, by_id) = state
            .resolve_unresolved_owner(SpaceSelector::Id(gone.id), Some(&gone))
            .await
            .unwrap();
        assert_eq!(
            by_id,
            Some(gone),
            "an address-keyed absence must not block internal id control"
        );
        assert_eq!(directory.reads.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn an_id_absence_blocks_an_address_reuse_of_the_same_space() {
        let gone = placement(Id::from_deterministic(30, &[]), None);
        let directory = Arc::new(PlacementDirectory {
            nodes: Mutex::new(Vec::new()),
            placements: Mutex::new(HashMap::new()),
            reads: AtomicUsize::new(0),
        });
        let state = Arc::new(State::new(config(), directory.clone(), None).await.unwrap());
        state
            .owner_refresh_cooldown_ms
            .store(300_000, Ordering::SeqCst);
        let (_, missing) = state
            .resolve_unresolved_owner(SpaceSelector::Id(gone.id), Some(&gone))
            .await
            .unwrap();
        assert!(missing.is_none());
        let reads = directory.reads.load(Ordering::SeqCst);
        let (_, by_address) = state
            .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone))
            .await
            .unwrap();
        assert!(
            by_address.is_none(),
            "an absence confirmed by id must block an address reuse of the same Space"
        );
        assert_eq!(
            directory.reads.load(Ordering::SeqCst),
            reads,
            "the address reuse stays inside the owner-refresh cooldown"
        );
    }

    #[tokio::test]
    async fn an_address_absence_never_blocks_an_id_reuse_of_the_same_space() {
        let disabled = SpacePlacement {
            active: false,
            ..placement(Id::from_deterministic(31, &[]), None)
        };
        let public = SpacePlacement {
            active: true,
            ..disabled.clone()
        };
        let directory = Arc::new(PlacementDirectory {
            nodes: Mutex::new(Vec::new()),
            placements: Mutex::new(HashMap::from([("disabled".to_owned(), disabled.clone())])),
            reads: AtomicUsize::new(0),
        });
        let state = Arc::new(State::new(config(), directory.clone(), None).await.unwrap());
        state
            .owner_refresh_cooldown_ms
            .store(300_000, Ordering::SeqCst);
        let (_, public_lookup) = state
            .resolve_unresolved_owner(SpaceSelector::Address("disabled"), Some(&public))
            .await
            .unwrap();
        assert!(
            public_lookup.is_none(),
            "an address lookup only sees active Spaces"
        );
        let reads = directory.reads.load(Ordering::SeqCst);
        let (_, by_id) = state
            .resolve_unresolved_owner(SpaceSelector::Id(disabled.id), Some(&disabled))
            .await
            .unwrap();
        assert_eq!(
            by_id,
            Some(disabled),
            "an address-keyed absence must not block internal id control for a disabled Space"
        );
        assert_eq!(
            directory.reads.load(Ordering::SeqCst),
            reads,
            "the id control reuses the owner refresh"
        );
    }

    #[tokio::test]
    async fn an_inactive_id_refresh_keeps_the_address_absence_for_public_routing() {
        let id = Id::from_deterministic(32, &[]);
        let disabled = SpacePlacement {
            active: false,
            ..placement(id, None)
        };
        let public = SpacePlacement {
            active: true,
            ..disabled.clone()
        };
        let directory = Arc::new(PlacementDirectory {
            nodes: Mutex::new(Vec::new()),
            placements: Mutex::new(HashMap::from([("disabled".to_owned(), disabled.clone())])),
            reads: AtomicUsize::new(0),
        });
        let state = Arc::new(State::new(config(), directory.clone(), None).await.unwrap());
        state
            .owner_refresh_cooldown_ms
            .store(300_000, Ordering::SeqCst);
        let (_, public_lookup) = state
            .resolve_unresolved_owner(SpaceSelector::Address("disabled"), Some(&public))
            .await
            .unwrap();
        assert!(public_lookup.is_none());

        state.owner_refresh_cooldown_ms.store(0, Ordering::SeqCst);
        let (_, id_lookup) = state
            .resolve_unresolved_owner(SpaceSelector::Id(id), Some(&public))
            .await
            .unwrap();
        assert_eq!(
            id_lookup,
            Some(disabled),
            "internal id control still finds the disabled Space"
        );
        assert!(
            state.owner_refresh.lock().unwrap().is_absent(
                SpaceSelector::Address("disabled"),
                Some(&public),
                Instant::now()
            ),
            "an inactive id refresh must not clear the public address absence"
        );

        state
            .owner_refresh_cooldown_ms
            .store(300_000, Ordering::SeqCst);
        let reads = directory.reads.load(Ordering::SeqCst);
        let (_, public_reuse) = state
            .resolve_unresolved_owner(SpaceSelector::Address("disabled"), Some(&public))
            .await
            .unwrap();
        assert!(
            public_reuse.is_none(),
            "an old active public fallback must not revive a disabled Space"
        );
        assert_eq!(directory.reads.load(Ordering::SeqCst), reads);
    }

    #[tokio::test]
    async fn a_reenabled_space_clears_an_absent_public_address() {
        let id = Id::from_deterministic(33, &[]);
        let disabled = SpacePlacement {
            active: false,
            ..placement(id, None)
        };
        let active = placement(id, None);
        let directory = Arc::new(PlacementDirectory {
            nodes: Mutex::new(Vec::new()),
            placements: Mutex::new(HashMap::from([("space".to_owned(), disabled.clone())])),
            reads: AtomicUsize::new(0),
        });
        let state = Arc::new(State::new(config(), directory.clone(), None).await.unwrap());
        state
            .owner_refresh_cooldown_ms
            .store(300_000, Ordering::SeqCst);
        let (_, missing) = state
            .resolve_unresolved_owner(SpaceSelector::Address("space"), Some(&active))
            .await
            .unwrap();
        assert!(
            missing.is_none(),
            "the disabled Space is not publicly routable"
        );
        assert!(state.owner_refresh.lock().unwrap().is_absent(
            SpaceSelector::Address("space"),
            Some(&active),
            Instant::now()
        ));

        directory
            .placements
            .lock()
            .unwrap()
            .insert("space".to_owned(), active.clone());
        let fetched = state
            .lookup_space(SpaceSelector::Address("space"), false)
            .await
            .unwrap();
        assert_eq!(fetched, Some(active.clone()));
        assert!(
            !state.owner_refresh.lock().unwrap().is_absent(
                SpaceSelector::Address("space"),
                Some(&active),
                Instant::now()
            ),
            "an active lookup_space result clears the remembered absence immediately"
        );

        state.space_cache.lock().unwrap().clear();
        let reads = directory.reads.load(Ordering::SeqCst);
        let (_, reused) = state
            .resolve_unresolved_owner(SpaceSelector::Address("space"), Some(&active))
            .await
            .unwrap();
        assert_eq!(
            reused,
            Some(active),
            "a re-enabled Space must not become 404 inside the cooldown"
        );
        assert_eq!(
            directory.reads.load(Ordering::SeqCst),
            reads,
            "the owner-refresh cooldown is still active"
        );
    }

    #[tokio::test]
    async fn a_refresh_waiter_skips_the_directory_when_the_snapshot_advanced() {
        let directory = Arc::new(CountingDirectory {
            nodes: Mutex::new(Vec::new()),
            reads: AtomicUsize::new(0),
        });
        let state = Arc::new(State::new(config(), directory.clone(), None).await.unwrap());
        let refresh_lock = state.refresh_lock.lock().await;
        let first_state = Arc::clone(&state);
        let first = tokio::spawn(async move { first_state.refresh().await });
        let second_state = Arc::clone(&state);
        let second = tokio::spawn(async move { second_state.refresh().await });
        tokio::task::yield_now().await;
        state.snapshot.write().unwrap().fetched_at = Instant::now() + Duration::from_secs(1);
        drop(refresh_lock);
        assert!(first.await.unwrap().is_ok());
        assert!(second.await.unwrap().is_ok());
        assert_eq!(directory.reads.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_separate_task_can_release_a_pending_replay_body() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(axum::http::header::EXPECT, "100-continue".parse().unwrap());
        let mut body = Body::from(vec![1_u8, 2, 3]);
        let Replay::Continue(shared) = Replay::new(&headers, &mut body) else {
            panic!("the Expect header selects the replayable body");
        };
        let mut replay = ReplayBody::new(Arc::clone(&shared), Arc::new(AtomicBool::new(false)));
        poll_fn(|cx| {
            assert!(std::pin::Pin::new(&mut replay).poll_frame(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        let gate = Arc::clone(&shared.gate);
        let notifier = tokio::spawn(async move {
            gate.allowed.store(true, Ordering::SeqCst);
            gate.notify.notify_one();
        });
        let frame = tokio::time::timeout(
            Duration::from_secs(1),
            poll_fn(|cx| std::pin::Pin::new(&mut replay).poll_frame(cx)),
        )
        .await
        .expect("the cross-task notification wakes the replay body")
        .unwrap()
        .unwrap();
        assert_eq!(frame.into_data().unwrap().as_ref(), &[1_u8, 2, 3]);
        notifier.await.unwrap();
        assert!(shared.started.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn an_abandoned_replay_body_never_starts_the_shared_stream() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(axum::http::header::EXPECT, "100-continue".parse().unwrap());
        let mut body = Body::from(vec![1_u8, 2, 3]);
        let Replay::Continue(shared) = Replay::new(&headers, &mut body) else {
            panic!("the Expect header selects the replayable body");
        };
        let mut replay = ReplayBody::new(Arc::clone(&shared), Arc::new(AtomicBool::new(true)));
        let frame = poll_fn(|cx| std::pin::Pin::new(&mut replay).poll_frame(cx)).await;
        assert!(frame.is_none());
        assert!(replay.is_end_stream());
        assert!(!shared.started.load(Ordering::SeqCst));
    }

    #[test]
    fn upstream_continue_disables_421_retry_but_a_gateway_open_gate_does_not() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(axum::http::header::EXPECT, "100-continue".parse().unwrap());
        let mut body = Body::from(vec![1_u8, 2, 3]);
        let Replay::Continue(shared) = Replay::new(&headers, &mut body) else {
            panic!("the Expect header selects the replayable body");
        };

        assert!(shared.can_retry_after_421());
        shared.gate.allowed.store(true, Ordering::SeqCst);
        assert!(
            shared.can_retry_after_421(),
            "the connect-retry path opens the gate without an upstream 100 Continue"
        );
        shared.gate.upstream_continued.store(true, Ordering::SeqCst);
        assert!(!shared.can_retry_after_421());
    }

    #[test]
    fn gateway_signatures_use_the_shared_wire_format() {
        let signer = neha::cluster::GatewaySignature::with_clock(b"gateway secret".to_vec(), 1_000);
        let target = "/internal/spaces/01890a5d-ac96-774b-bcce-b302099a8057/wake?x=1";
        let host = "neha-gateway.neha-system.svc.cluster.local:7337";
        let signed = signer.sign("POST", target, host);
        let (timestamp, signature) = signed.split_once(',').unwrap();
        assert_eq!(timestamp, "t=1000");
        let signature = signature.strip_prefix("v=").unwrap();
        assert_eq!(signature.len(), 64);
        assert!(
            signature
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        );

        assert!(signer.verify("POST", target, host, &signed));
        assert!(!signer.verify("GET", target, host, &signed));
        assert!(!signer.verify("POST", "/changed", host, &signed));
        assert!(!signer.verify("POST", target, "other.example", &signed));
        for forged in ["", "t=1000", "t=1000,v=", "t=1000,v=00", "x=1000,v=00"] {
            assert!(
                !signer.verify("POST", target, host, forged),
                "{forged:?} is not a signature"
            );
        }
    }

    #[test]
    fn frame_progress_returns_to_boundary_for_empty_and_extended_frames() {
        // Two-byte empty frames (Pong, Ping, Close, Text, Binary) must return
        // to Boundary immediately, whether delivered whole or 1 byte at a time.
        for (frame, expects_close) in [
            ([0x8A_u8, 0x00], false),
            ([0x89_u8, 0x00], false),
            ([0x88_u8, 0x00], true),
            ([0x81_u8, 0x00], false),
            ([0x82_u8, 0x00], false),
        ] {
            let mut whole = FrameProgress::default();
            whole.advance(&frame);
            assert!(whole.at_boundary(), "{frame:02x?}");
            assert_eq!(whole.bytes_until_boundary(), 0);
            assert_eq!(whole.close_sent(), expects_close);

            let mut split = FrameProgress::default();
            split.advance(&frame[..1]);
            assert!(!split.at_boundary());
            assert_eq!(split.bytes_until_boundary(), 1);
            split.advance(&frame[1..]);
            assert!(split.at_boundary(), "split {frame:02x?}");
            assert_eq!(split.close_sent(), expects_close);
        }

        // 16-bit extended length (126), 64-bit extended length (127), and
        // masked frames must track remaining header/payload bytes accurately
        // across 1-byte chunks.
        let mut frame16 = vec![0x82_u8, 126, 0x00, 0x04];
        frame16.extend_from_slice(b"abcd");
        let mut frame64 = vec![0x81_u8, 127, 0, 0, 0, 0, 0, 0, 0, 3];
        frame64.extend_from_slice(b"xyz");
        let masked_empty = vec![0x8A_u8, 0x80, 1, 2, 3, 4];
        let mut masked16 = vec![0x82_u8, 0x80 | 126, 0x00, 0x02, 9, 8, 7, 6];
        masked16.extend_from_slice(b"hi");
        let close_with_code = vec![0x88_u8, 0x02, 0x03, 0xE8];

        for (frame, expects_close) in [
            (frame16, false),
            (frame64, false),
            (masked_empty, false),
            (masked16, false),
            (close_with_code, true),
        ] {
            let mut progress = FrameProgress::default();
            for (index, byte) in frame.iter().enumerate() {
                progress.advance(std::slice::from_ref(byte));
                let at_end = index + 1 == frame.len();
                assert_eq!(
                    progress.at_boundary(),
                    at_end,
                    "index {index} of {frame:02x?}"
                );
                if !at_end {
                    assert!(progress.bytes_until_boundary() >= 1);
                }
            }
            assert_eq!(progress.close_sent(), expects_close);
        }
    }

    #[tokio::test]
    async fn copy_to_client_stops_at_frame_boundary_without_reading_next_frame() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let frame_n = b"\x81\x05hello";
        let frame_next = b"\x81\x05world";

        let (mut backend_tx, mut backend_rx) = tokio::io::duplex(256);
        let (mut client_tx, mut client_rx) = tokio::io::duplex(256);
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
        let (activity_tx, _) = tokio::sync::watch::channel(Instant::now());
        let mut frames = FrameProgress::default();

        // Deliver only the first half of Frame N before shutdown starts.
        backend_tx.write_all(&frame_n[..4]).await.unwrap();

        let copy = tokio::spawn(async move {
            let outcome = copy_to_client(
                &mut backend_rx,
                &mut client_tx,
                &mut frames,
                &mut shutdown_rx,
                Duration::from_secs(10),
                activity_tx,
            )
            .await;
            (outcome, frames, backend_rx)
        });

        let mut first = [0_u8; 4];
        client_rx.read_exact(&mut first).await.unwrap();
        assert_eq!(&first, &frame_n[..4]);

        // Trigger shutdown while mid-frame, then write the rest of Frame N
        // coalesced with all of Frame N+1 in a single write.
        shutdown_tx.send(true).unwrap();
        tokio::task::yield_now().await;
        let mut coalesced = Vec::new();
        coalesced.extend_from_slice(&frame_n[4..]);
        coalesced.extend_from_slice(frame_next);
        backend_tx.write_all(&coalesced).await.unwrap();

        let (outcome, frames, mut remaining_backend) = copy.await.unwrap();
        assert!(matches!(outcome, Ok(CopyOutcome::Close(_))));
        assert!(frames.at_boundary());
        assert!(!frames.close_sent());

        let mut forwarded_rest = Vec::new();
        client_rx.read_to_end(&mut forwarded_rest).await.unwrap();
        assert_eq!(
            forwarded_rest,
            &frame_n[4..],
            "shutdown must forward the rest of Frame N and zero bytes of Frame N+1"
        );

        let mut unread = [0_u8; 7];
        remaining_backend.read_exact(&mut unread).await.unwrap();
        assert_eq!(
            &unread, frame_next,
            "Frame N+1 must remain completely unread on the backend stream"
        );
    }

    #[tokio::test]
    async fn copy_to_client_handles_dropped_shutdown_sender_without_spinning() {
        let (_backend_tx, mut backend_rx) = tokio::io::duplex(64);
        let (mut client_tx, _client_rx) = tokio::io::duplex(64);
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
        let (activity_tx, _) = tokio::sync::watch::channel(Instant::now());
        let mut frames = FrameProgress::default();

        drop(shutdown_tx);
        let outcome = tokio::time::timeout(
            Duration::from_secs(1),
            copy_to_client(
                &mut backend_rx,
                &mut client_tx,
                &mut frames,
                &mut shutdown_rx,
                Duration::from_secs(10),
                activity_tx,
            ),
        )
        .await
        .expect("dropped shutdown sender must exit cleanly")
        .unwrap();
        assert!(matches!(outcome, CopyOutcome::Close(_)));
    }
}
