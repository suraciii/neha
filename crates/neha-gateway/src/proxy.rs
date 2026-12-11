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
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use hyper_util::rt::TokioIo;
use hyper_util::rt::tokio::WithTokioIo;
use neha::cluster::{GATEWAY_SIGNATURE_HEADER as SIGNATURE_HEADER, GatewaySignature};
use neha::id::Id;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::config::{Config, forwarded_address, normalize_domain, trusted_peer};
use crate::directory::{ClusterDirectory, ClusterSnapshot, DirectoryError, SpacePlacement};
use crate::rendezvous;

const OWNER_ADDR_HEADER: &str = "x-neha-owner-addr";
const MAX_UNKNOWN_KEYS: usize = 4_096;
const NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(5);
const TUNNEL_BUFFER: usize = 16 * 1024;
const SNAPSHOT_GRACE: Duration = Duration::from_secs(15);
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
type BoxRead = Pin<Box<dyn AsyncRead + Send>>;
type BoxWrite = Pin<Box<dyn AsyncWrite + Send>>;

/// Starting or running the Gateway failed.
#[derive(Debug, Error)]
pub enum GatewayError {
    /// The Gateway was built without PostgreSQL support.
    #[error("neha-gateway requires the postgres feature")]
    PostgresFeature,
    /// The routing database is not configured.
    #[error("NEHA_DATABASE_URL is required for the Gateway")]
    DatabaseUrl,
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
    shutdown_tx: tokio::sync::watch::Sender<bool>,
}

impl RunningGateway {
    /// Refreshes the routing directory immediately.
    pub async fn refresh(&self) -> Result<(), DirectoryError> {
        self.state.refresh().await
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
        *self.state.snapshot.write().expect("Gateway snapshot lock") = SnapshotCell {
            snapshot,
            fetched_at: Instant::now() - age,
        };
    }

    /// Sets the minimum interval between `421`-triggered directory refreshes.
    #[cfg(feature = "test-support")]
    pub fn set_misdirected_refresh_cooldown_for_test(&self, cooldown: Duration) {
        self.state
            .misdirected_cooldown_ms
            .store(duration_millis(cooldown), Ordering::SeqCst);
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
        if tokio::time::timeout(SHUTDOWN_HTTP_GRACE, &mut self.server)
            .await
            .is_err()
        {
            // A streamed response outlived the release window. Stop waiting for
            // it so the release still finishes in bounded time.
            self.server.abort();
            let _ = self.server.await;
        }
        self.refresh.abort();
        let _ = self.refresh.await;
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

/// Serves the Gateway using `NEHA_DATABASE_URL` and the restricted routing role.
pub async fn serve(config: Config, listener: TcpListener) -> Result<RunningGateway, GatewayError> {
    #[cfg(feature = "postgres")]
    {
        let url = std::env::var("NEHA_DATABASE_URL")
            .map_err(|_| GatewayError::DatabaseUrl)?
            .trim()
            .to_owned();
        let directory = crate::PostgresDirectory::connect(&url).await?;
        start(config, listener, Arc::new(directory)).await
    }
    #[cfg(not(feature = "postgres"))]
    {
        let _ = (config, listener);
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
    start(config, listener, directory).await
}

async fn start(
    config: Config,
    listener: TcpListener,
    directory: Arc<dyn ClusterDirectory>,
) -> Result<RunningGateway, GatewayError> {
    let state = Arc::new(State::new(config, directory).await?);
    let addr = listener.local_addr()?;
    let router = Router::new()
        .fallback(handle)
        .layer(Extension(state.clone()))
        .into_make_service_with_connect_info::<SocketAddr>();
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(async move {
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
        loop {
            refresh_interval.tick().await;
            if let Err(error) = refresh_state.refresh().await {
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
        shutdown_tx,
    })
}

struct SnapshotCell {
    snapshot: Arc<ClusterSnapshot>,
    fetched_at: Instant,
}

struct CachedOwner {
    addr: SocketAddr,
    expires_at: Instant,
}

/// The last `421`-triggered directory read and its shared outcome.
///
/// The outcome is kept, not just the time: a failed read must not make every
/// queued `421` retry the directory immediately. Concurrent and follow-up
/// callers inside the cooldown observe the same result.
struct MisdirectedRefresh {
    attempted_at: Instant,
    /// `Ok` refreshed, or the failure message to hand to every waiter.
    result: Result<(), String>,
}

struct State {
    config: Config,
    directory: Arc<dyn ClusterDirectory>,
    signature: GatewaySignature,
    client: Client<HttpConnector, Body>,
    snapshot: std::sync::RwLock<SnapshotCell>,
    refresh_lock: tokio::sync::Mutex<()>,
    misdirected_refresh: tokio::sync::Mutex<Option<MisdirectedRefresh>>,
    misdirected_cooldown_ms: AtomicU64,
    owners: Mutex<HashMap<Id, CachedOwner>>,
    root_counter: AtomicUsize,
    root_retry_counter: AtomicU64,
    root_retry_delay_ms: AtomicU64,
    unknown: Mutex<UnknownLimiter>,
    negative: Mutex<NegativeCache>,
    tunnels: Mutex<Option<JoinSet<()>>>,
    tunnel_shutdown: tokio::sync::watch::Sender<bool>,
    draining: AtomicBool,
    #[cfg(feature = "test-support")]
    refresh_paused: AtomicBool,
}

impl State {
    async fn new(
        config: Config,
        directory: Arc<dyn ClusterDirectory>,
    ) -> Result<Self, DirectoryError> {
        let config = Config {
            domain: normalize_domain(&config.domain),
            ..config
        };
        let snapshot = Arc::new(directory.snapshot().await?);
        let signature = GatewaySignature::new(config.secret.clone());
        let mut connector = HttpConnector::new();
        connector.set_connect_timeout(Some(config.connect_timeout));
        connector.set_nodelay(true);
        let client = Client::builder(TokioExecutor::new()).build(connector);
        Ok(Self {
            config,
            directory,
            signature,
            client,
            snapshot: std::sync::RwLock::new(SnapshotCell {
                snapshot,
                fetched_at: Instant::now(),
            }),
            refresh_lock: tokio::sync::Mutex::new(()),
            misdirected_refresh: tokio::sync::Mutex::new(None),
            misdirected_cooldown_ms: AtomicU64::new(duration_millis(MISDIRECTED_REFRESH_COOLDOWN)),
            owners: Mutex::new(HashMap::new()),
            root_counter: AtomicUsize::new(0),
            root_retry_counter: AtomicU64::new(0),
            root_retry_delay_ms: AtomicU64::new(0),
            unknown: Mutex::new(UnknownLimiter::default()),
            negative: Mutex::new(NegativeCache::default()),
            tunnels: Mutex::new(Some(JoinSet::new())),
            tunnel_shutdown: tokio::sync::watch::channel(false).0,
            draining: AtomicBool::new(false),
            #[cfg(feature = "test-support")]
            refresh_paused: AtomicBool::new(false),
        })
    }

    fn snapshot(&self) -> Result<Arc<ClusterSnapshot>, StatusCode> {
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

    async fn refresh(&self) -> Result<(), DirectoryError> {
        #[cfg(feature = "test-support")]
        if self.refresh_paused.load(Ordering::SeqCst) {
            return Ok(());
        }
        let before = self.snapshot_fetched_at();
        let _refresh = self.refresh_lock.lock().await;
        if self.snapshot_fetched_at() > before {
            return Ok(());
        }
        let snapshot = Arc::new(self.directory.snapshot().await?);
        self.negative
            .lock()
            .expect("Gateway negative cache")
            .invalidate_active(&snapshot);
        *self.snapshot.write().expect("Gateway snapshot lock") = SnapshotCell {
            snapshot,
            fetched_at: Instant::now(),
        };
        Ok(())
    }

    /// Reads the directory at most once per cooldown after a `421`.
    ///
    /// The lock makes concurrent `421` answers share one read. The outcome is
    /// cached with the attempt time, so a failed read is shared too: without
    /// that, every waiter would immediately retry a directory that just
    /// failed and a `421` storm would hammer it.
    async fn refresh_after_misdirected(&self) -> Result<(), DirectoryError> {
        let mut refresh = self.misdirected_refresh.lock().await;
        let cooldown = Duration::from_millis(self.misdirected_cooldown_ms.load(Ordering::SeqCst));
        if let Some(last) = refresh.as_ref()
            && Instant::now().saturating_duration_since(last.attempted_at) < cooldown
        {
            return last.result.clone().map_err(DirectoryError);
        }
        let result = match self.refresh().await {
            Ok(()) => Ok(()),
            Err(error) => Err(error.0),
        };
        *refresh = Some(MisdirectedRefresh {
            attempted_at: Instant::now(),
            result: result.clone(),
        });
        result.map_err(DirectoryError)
    }

    /// Drops one Space's cached owner so the next route uses the snapshot.
    fn forget_owner(&self, space: Id) {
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

    fn owner(&self, placement: &SpacePlacement, snapshot: &ClusterSnapshot) -> Option<SocketAddr> {
        if let Some(cached) = self
            .owners
            .lock()
            .expect("Gateway owner cache")
            .get(&placement.id)
            && cached.expires_at > Instant::now()
            && snapshot.node(cached.addr).is_some()
        {
            return Some(cached.addr);
        }
        placement
            .owner
            .filter(|addr| snapshot.node(*addr).is_some())
    }

    fn remember_owner(
        &self,
        placement: &SpacePlacement,
        snapshot: &ClusterSnapshot,
        addr: SocketAddr,
    ) {
        if snapshot.node(addr).is_none() {
            return;
        }
        self.owners.lock().expect("Gateway owner cache").insert(
            placement.id,
            CachedOwner {
                addr,
                expires_at: Instant::now() + self.config.refresh_interval * 2,
            },
        );
    }

    fn select_root(&self) -> &str {
        let index = self.root_counter.fetch_add(1, Ordering::Relaxed);
        &self.config.root_upstreams[index % self.config.root_upstreams.len()]
    }

    fn health(&self, ready: bool) -> Response {
        if ready && self.draining.load(Ordering::SeqCst) {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        if !ready || self.snapshot().is_ok() {
            StatusCode::OK.into_response()
        } else {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }

    fn spawn_tunnel<F>(&self, tunnel: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let mut registry = self.tunnels.lock().expect("Gateway tunnel registry");
        let tunnels = registry
            .as_mut()
            .expect("the Gateway tunnel registry exists");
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

fn duration_millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Selects the highest-scoring live Pod, excluding the Pods already tried.
fn rendezvous_excluding(
    space_id: &str,
    snapshot: &ClusterSnapshot,
    exclude: &[SocketAddr],
) -> Option<SocketAddr> {
    let nodes: Vec<_> = snapshot
        .nodes
        .iter()
        .filter(|node| !exclude.contains(&node.addr))
        .cloned()
        .collect();
    rendezvous::select(space_id, &nodes).map(|node| node.addr)
}

/// Whether a root request can be replayed after a connector failure.
///
/// Only bodyless idempotent requests qualify: a request that carried a body
/// has already started, and a non-idempotent method must never run twice.
fn replayable_root_request(method: &Method, body: &Body) -> bool {
    let size_hint = body.size_hint();
    let bodyless = size_hint.lower() == 0 && size_hint.upper() == Some(0);
    bodyless
        && matches!(
            *method,
            Method::GET | Method::HEAD | Method::OPTIONS | Method::PUT | Method::DELETE
        )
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

    fn invalidate_active(&mut self, snapshot: &ClusterSnapshot) {
        for address in snapshot.active.keys() {
            self.entries.remove(address);
        }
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
    if request.uri().path().starts_with("/internal/") {
        return state.internal(request, peer).await;
    }
    if matches!(request.uri().path(), "/healthz" | "/readyz") {
        // Subdomain deployments keep the Gateway's local probe answers. In
        // SingleOrigin the public root health endpoints belong to the Host,
        // just like the rest of the Control Plane surface.
        if state.config.single_space_address.is_some()
            && let Ok(host) = single_host(request.headers())
            && authority_host(&host).as_deref() == Some(state.config.domain.as_str())
        {
            let upstream = state.select_root().to_owned();
            return state.forward_root(request, peer, &upstream).await;
        }
        return state.health(request.uri().path() == "/readyz");
    }
    let host = match single_host(request.headers()) {
        Ok(host) => host,
        Err(status) => return status.into_response(),
    };
    let hostname = match authority_host(&host) {
        Some(hostname) => hostname,
        None => return StatusCode::BAD_REQUEST.into_response(),
    };
    if hostname == state.config.domain {
        if let Some(address) = &state.config.single_space_address {
            let path = request.uri().path();
            if host_plane_path(path) {
                let upstream = state.select_root().to_owned();
                return state.forward_root(request, peer, &upstream).await;
            }
            let space_api = path == "/api" || path.starts_with("/api/");
            if !space_api && !is_websocket_upgrade(request.headers()) {
                let placed = state
                    .snapshot()
                    .ok()
                    .and_then(|snapshot| snapshot.space(address).and_then(|space| space.owner));
                let placed = if placed.is_some() {
                    placed
                } else {
                    if state.refresh().await.is_ok() {
                        state.snapshot().ok().and_then(|snapshot| {
                            snapshot.space(address).and_then(|space| space.owner)
                        })
                    } else {
                        None
                    }
                };
                if placed.is_none() {
                    let upstream = state.select_root().to_owned();
                    return state.forward_root(request, peer, &upstream).await;
                }
            }
            return state
                .space(
                    request,
                    peer,
                    SpaceSelector::Address(address),
                    RouteKind::PublicSingle,
                )
                .await;
        }
        let upstream = state.select_root().to_owned();
        return state.forward_root(request, peer, &upstream).await;
    }
    let suffix = format!(".{}", state.config.domain);
    let Some(address) = hostname.strip_suffix(&suffix) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !valid_address_label(address) {
        return StatusCode::NOT_FOUND.into_response();
    }
    state
        .space(
            request,
            peer,
            SpaceSelector::Address(address),
            RouteKind::Public,
        )
        .await
}

fn host_plane_path(path: &str) -> bool {
    path == "/api/host"
        || path.starts_with("/api/host/")
        || matches!(path, "/metrics" | "/internal")
        || path.starts_with("/internal/")
}

#[derive(Clone, Copy)]
enum SpaceSelector<'a> {
    Address(&'a str),
    Id(Id),
}

impl SpaceSelector<'_> {
    fn lookup(self, snapshot: &ClusterSnapshot) -> Option<&SpacePlacement> {
        match self {
            Self::Address(address) => snapshot.space(address),
            Self::Id(id) => snapshot.space_by_id(id),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RouteKind {
    Public,
    PublicSingle,
    InternalActivation,
    InternalControl,
}

impl State {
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
            _ => RouteKind::InternalControl,
        };
        self.space(request, peer, SpaceSelector::Id(id), route)
            .await
    }

    async fn space(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        selector: SpaceSelector<'_>,
        route: RouteKind,
    ) -> Response {
        let mut snapshot = match self.snapshot() {
            Ok(snapshot) => snapshot,
            Err(status) => return status.into_response(),
        };
        let mut placement = selector.lookup(&snapshot).cloned();
        if placement.is_none()
            && matches!(
                route,
                RouteKind::InternalActivation | RouteKind::InternalControl
            )
        {
            if self.refresh().await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            snapshot = match self.snapshot() {
                Ok(snapshot) => snapshot,
                Err(status) => return status.into_response(),
            };
            placement = selector.lookup(&snapshot).cloned();
        }
        if placement.is_none() && route == RouteKind::PublicSingle {
            // The root origin is the deployment itself, not an unknown
            // subdomain. A missing default Space means setup or placement is
            // pending; it must not become a cacheable 404.
            if self.refresh().await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            snapshot = match self.snapshot() {
                Ok(snapshot) => snapshot,
                Err(status) => return status.into_response(),
            };
            placement = selector.lookup(&snapshot).cloned();
            if placement.is_none() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
        }
        if placement.is_none() && route == RouteKind::Public {
            let client_ip = forwarded(&self.config, peer, request.headers()).0;
            if !self.unknown.lock().expect("Gateway unknown limiter").allow(
                &state_host(&request),
                client_ip,
                self.config.unknown_rate_limit,
                self.config.unknown_rate_window,
            ) {
                return rate_limited();
            }
            if let SpaceSelector::Address(address) = selector
                && self
                    .negative
                    .lock()
                    .expect("Gateway negative cache")
                    .contains(address, Instant::now())
            {
                return StatusCode::NOT_FOUND.into_response();
            }
            if self.refresh().await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            snapshot = match self.snapshot() {
                Ok(snapshot) => snapshot,
                Err(status) => return status.into_response(),
            };
            placement = selector.lookup(&snapshot).cloned();
            if placement.is_none()
                && let SpaceSelector::Address(address) = selector
            {
                self.negative
                    .lock()
                    .expect("Gateway negative cache")
                    .insert(address.to_owned(), Instant::now());
            }
        }
        let Some(mut placement) = placement else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let mut owner = self.owner(&placement, &snapshot);
        if owner.is_none() && route == RouteKind::InternalControl {
            if self.refresh().await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            snapshot = match self.snapshot() {
                Ok(snapshot) => snapshot,
                Err(status) => return status.into_response(),
            };
            placement = selector.lookup(&snapshot).cloned().unwrap_or(placement);
            owner = self.owner(&placement, &snapshot);
            if owner.is_none() {
                return StatusCode::NO_CONTENT.into_response();
            }
        }
        if owner.is_none() && route == RouteKind::InternalActivation {
            let Some(node) = rendezvous::select(&placement.id.to_string(), &snapshot.nodes) else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            tracing::info!(
                target: "neha::gateway",
                event = "gateway.wake.cold",
                space = %placement.id,
                upstream = %node.addr,
                "forwarding an internal activation to a cold Space"
            );
            return self
                .forward_space(request, peer, &placement, node.addr, route)
                .await;
        }
        let Some(owner) = owner else {
            let Some(node) = rendezvous::select(&placement.id.to_string(), &snapshot.nodes) else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            let host = match single_host(request.headers()) {
                Ok(host) => host,
                Err(status) => return status.into_response(),
            };
            match self.wake(node.addr, placement.id, &host, peer).await {
                WakeOutcome::Ready(addr) => {
                    return self
                        .forward_space(request, peer, &placement, addr, route)
                        .await;
                }
                WakeOutcome::Owner(addr) => {
                    self.remember_owner(&placement, &snapshot, addr);
                    return self
                        .forward_space(request, peer, &placement, addr, route)
                        .await;
                }
                WakeOutcome::Failed(status) => return status.into_response(),
            }
        };
        self.forward_space(request, peer, &placement, owner, route)
            .await
    }

    async fn wake(
        &self,
        addr: SocketAddr,
        space_id: Id,
        host: &str,
        peer: SocketAddr,
    ) -> WakeOutcome {
        let mut tried = Vec::with_capacity(2);
        let mut node = addr;
        loop {
            tried.push(node);
            match self.wake_once(node, space_id, host, peer).await {
                WakeAttempt::Ready => return WakeOutcome::Ready(node),
                WakeAttempt::Owner(owner) => return WakeOutcome::Owner(owner),
                WakeAttempt::Failed(status) => return WakeOutcome::Failed(status),
                WakeAttempt::Misdirected => {}
            }
            // The Pod that answered no longer owns the Space. Refresh once
            // (cooldown-limited and single-flight) and wake another live node
            // instead of failing the request the client may never have sent.
            if tried.len() >= 2 {
                return WakeOutcome::Failed(StatusCode::BAD_GATEWAY);
            }
            if self.refresh_after_misdirected().await.is_err() {
                return WakeOutcome::Failed(StatusCode::BAD_GATEWAY);
            }
            let Ok(snapshot) = self.snapshot() else {
                return WakeOutcome::Failed(StatusCode::SERVICE_UNAVAILABLE);
            };
            let space_id_text = space_id.to_string();
            if let Some(owner) = snapshot
                .space_by_id(space_id)
                .and_then(|placement| placement.owner)
                .filter(|owner| snapshot.node(*owner).is_some() && !tried.contains(owner))
            {
                return WakeOutcome::Owner(owner);
            }
            let Some(next) = rendezvous_excluding(&space_id_text, &snapshot, &tried) else {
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
        host: &str,
        peer: SocketAddr,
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
        };
        let response = tokio::time::timeout(
            Duration::from_secs(2),
            self.send(head, Body::empty(), addr, peer, None),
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
            if let Some(addr) = self
                .snapshot()
                .ok()
                .and_then(|snapshot| self.valid_owner(response.headers(), &snapshot))
            {
                return WakeAttempt::Owner(addr);
            }
            return WakeAttempt::Misdirected;
        }
        WakeAttempt::Failed(StatusCode::BAD_GATEWAY)
    }

    async fn forward_root(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        upstream: &str,
    ) -> Response {
        let (parts, body) = request.into_parts();
        let on_upgrade = parts.extensions.get::<HyperOnUpgrade>().cloned();
        let replayable = replayable_root_request(&parts.method, &body);
        let head = RequestHead {
            method: parts.method,
            uri: parts.uri,
            headers: parts.headers,
        };
        let response = self
            .send(
                head.clone(),
                Body::from_stream(body.into_data_stream()),
                upstream,
                peer,
                None,
            )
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
            timeout = %error.is_timeout(),
            "the selected root upstream could not answer the request"
        );
        if !replayable || !error.is_connect() {
            return error.status().into_response();
        }
        // A Host Pod roll leaves its old address refusing connections until the
        // Service endpoint catches up. Replay a safe, bodyless request once
        // after a short jitter so the roll does not surface as a 502.
        tokio::time::sleep(self.root_connect_retry_delay()).await;
        match self.send(head, Body::empty(), upstream, peer, None).await {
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
    ) -> Response {
        let (parts, body) = request.into_parts();
        let on_upgrade = parts.extensions.get::<HyperOnUpgrade>().cloned();
        let mut body = body;
        let replay = Replay::new(&parts.headers, &mut body);
        let mut head = RequestHead {
            method: parts.method,
            uri: parts.uri,
            headers: parts.headers,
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
        let first = match self
            .send(head.clone(), first_body, addr, peer, continue_gate.clone())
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
                    .connection_retry_target(placement, addr, route, &host, peer)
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
                match self
                    .send(head.clone(), retry_body, target, peer, None)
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
        let target = match self.valid_owner(first.headers(), &current) {
            // The fast path: the answer already names a live Pod, so no
            // directory read is spent on a handover.
            Some(owner) => {
                self.remember_owner(placement, &current, owner);
                Ok(owner)
            }
            None => {
                // Headerless or unknown owner: this Pod was handed the Space
                // away. Drop the cached owner and reroute from one fresh,
                // cooldown-limited directory read. A forged address is never
                // contacted.
                self.forget_owner(placement.id);
                let host = match single_host(&head.headers) {
                    Ok(host) => host,
                    Err(status) => return status.into_response(),
                };
                self.misdirected_target(placement, answered, route, &host, peer)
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
        let second = match self.send(head, retry_body, target, peer, None).await {
            Ok(response) => response,
            Err(error) => return error.status().into_response(),
        };
        self.finish_response(second, on_upgrade).await
    }

    /// Recomputes one failed connection's destination from a fresh directory.
    async fn connection_retry_target(
        &self,
        placement: &SpacePlacement,
        failed_addr: SocketAddr,
        route: RouteKind,
        host: &str,
        peer: SocketAddr,
    ) -> Result<SocketAddr, StatusCode> {
        self.refresh().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
        let current = self.snapshot().map_err(|_| StatusCode::BAD_GATEWAY)?;
        let current_placement = current
            .space_by_id(placement.id)
            .ok_or(StatusCode::BAD_GATEWAY)?;
        if !current_placement.active && matches!(route, RouteKind::Public | RouteKind::PublicSingle)
        {
            return Err(StatusCode::NOT_FOUND);
        }
        let owner = current_placement
            .owner
            .filter(|addr| current.node(*addr).is_some());
        if let Some(owner) = owner {
            if owner == failed_addr {
                return Err(StatusCode::BAD_GATEWAY);
            }
            self.remember_owner(current_placement, &current, owner);
            return Ok(owner);
        }
        self.fallback_target(
            current_placement,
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
    /// read once (cooldown-limited and single-flight) before choosing the new
    /// owner or a rendezvous-selected Pod the Gateway wakes.
    async fn misdirected_target(
        &self,
        placement: &SpacePlacement,
        answered: SocketAddr,
        route: RouteKind,
        host: &str,
        peer: SocketAddr,
    ) -> Result<SocketAddr, StatusCode> {
        self.refresh_after_misdirected()
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let current = self.snapshot().map_err(|_| StatusCode::BAD_GATEWAY)?;
        let current_placement = current
            .space_by_id(placement.id)
            .ok_or(StatusCode::BAD_GATEWAY)?;
        if !current_placement.active && matches!(route, RouteKind::Public | RouteKind::PublicSingle)
        {
            return Err(StatusCode::NOT_FOUND);
        }
        if let Some(owner) = current_placement
            .owner
            .filter(|addr| current.node(*addr).is_some())
            && owner != answered
        {
            self.remember_owner(current_placement, &current, owner);
            return Ok(owner);
        }
        self.fallback_target(
            current_placement,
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
    async fn fallback_target(
        &self,
        placement: &SpacePlacement,
        current: &ClusterSnapshot,
        exclude: Option<SocketAddr>,
        route: RouteKind,
        host: &str,
        peer: SocketAddr,
    ) -> Result<SocketAddr, StatusCode> {
        match route {
            RouteKind::InternalControl => Err(StatusCode::NO_CONTENT),
            RouteKind::InternalActivation => {
                rendezvous_excluding(&placement.id.to_string(), current, exclude.as_slice())
                    .ok_or(StatusCode::SERVICE_UNAVAILABLE)
            }
            RouteKind::Public | RouteKind::PublicSingle => {
                let node =
                    rendezvous_excluding(&placement.id.to_string(), current, exclude.as_slice())
                        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
                match self.wake(node, placement.id, host, peer).await {
                    WakeOutcome::Ready(addr) => Ok(addr),
                    WakeOutcome::Owner(owner) if Some(owner) != exclude => {
                        self.remember_owner(placement, current, owner);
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
        upstream: impl ToString,
        peer: SocketAddr,
        continue_gate: Option<Arc<ContinueGate>>,
    ) -> Result<hyper::Response<Incoming>, SendError> {
        let upstream = upstream.to_string();
        let host = single_host(&head.headers)
            .map_err(|_| SendError::Other("the request has no valid Host header".to_owned()))?;
        let target = raw_target(&head.uri);
        let (client_ip, proto) = forwarded(&self.config, peer, &head.headers);
        let mut headers = end_to_end_headers(&head.headers);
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
            .scheme("http")
            .authority(upstream.as_str())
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
                    return result.map_err(|error| {
                        if error.is_connect() {
                            SendError::Connect
                        } else {
                            SendError::Other(error.to_string())
                        }
                    });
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

    fn valid_owner(&self, headers: &HeaderMap, snapshot: &ClusterSnapshot) -> Option<SocketAddr> {
        let mut values = headers.get_all(OWNER_ADDR_HEADER).iter();
        let value = values.next()?.to_str().ok()?;
        if values.next().is_some() {
            return None;
        }
        let addr = value.parse::<SocketAddr>().ok()?;
        snapshot.node(addr).map(|_| addr)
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
    /// The Pod answered `421` without naming an owner the snapshot knows.
    Misdirected,
    Failed(StatusCode),
}

#[derive(Debug)]
enum SendError {
    /// The connector failed before Hyper could write the request head or body.
    Connect,
    /// The upstream did not send response headers before the idle header deadline.
    Timeout,
    Other(String),
}

impl SendError {
    fn is_connect(&self) -> bool {
        matches!(self, Self::Connect)
    }

    fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout)
    }

    fn status(&self) -> StatusCode {
        match self {
            Self::Timeout => StatusCode::GATEWAY_TIMEOUT,
            Self::Connect | Self::Other(_) => StatusCode::BAD_GATEWAY,
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::Connect => "upstream connection failed",
            Self::Timeout => "upstream response headers timed out",
            Self::Other(message) => message,
        }
    }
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
    Some(authority.host().trim_end_matches('.').to_ascii_lowercase())
}

fn valid_address_label(address: &str) -> bool {
    !address.is_empty()
        && address.len() <= 63
        && address.as_bytes()[0].is_ascii_alphanumeric()
        && address.as_bytes()[address.len() - 1].is_ascii_alphanumeric()
        && address
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn raw_target(uri: &Uri) -> String {
    uri.path_and_query()
        .map_or_else(|| uri.path().to_owned(), |value| value.as_str().to_owned())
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
                Ok(CopyOutcome::Close) => TunnelOutcome::Shutdown,
                Err(error) => TunnelOutcome::Ended(Err(error)),
            },
        }
    };
    match outcome {
        TunnelOutcome::Ended(result) => result,
        TunnelOutcome::Shutdown => {
            // The listener is being replaced. A standard `1012` tells the
            // client to reconnect to the new Pod instead of treating the drop
            // as a failed connection.
            client_write.write_all(&WS_RESTART_CLOSE_FRAME).await?;
            client_write.flush().await
        }
    }
}

enum TunnelOutcome {
    Ended(std::io::Result<()>),
    Shutdown,
}

/// Where the Space→client byte stream sits relative to WebSocket frames.
///
/// The tunnel forwards frames as opaque bytes, but it must know where a frame
/// ends before injecting a close frame: close bytes written inside another
/// frame are read as message payload and corrupt the stream.
#[derive(Default)]
enum FrameProgress {
    /// No frame bytes are outstanding; a close frame may start now.
    #[default]
    Boundary,
    /// Collecting a frame header (up to the extended length and mask key).
    Header {
        bytes: Vec<u8>,
        needed: Option<usize>,
    },
    /// Forwarding the rest of a frame's payload.
    Payload { remaining: u64 },
}

impl FrameProgress {
    fn at_boundary(&self) -> bool {
        matches!(self, Self::Boundary)
    }

    /// Advances over one already-forwarded chunk of the Space→client stream.
    fn advance(&mut self, mut bytes: &[u8]) {
        loop {
            match std::mem::take(self) {
                Self::Boundary => {
                    if bytes.is_empty() {
                        return;
                    }
                    let first = bytes[0];
                    bytes = &bytes[1..];
                    *self = Self::Header {
                        bytes: vec![first],
                        needed: None,
                    };
                }
                Self::Header {
                    bytes: mut header,
                    needed,
                } => {
                    if bytes.is_empty() {
                        *self = Self::Header {
                            bytes: header,
                            needed,
                        };
                        return;
                    }
                    match needed {
                        None => {
                            // The second header byte carries the length form
                            // and the mask bit.
                            header.push(bytes[0]);
                            bytes = &bytes[1..];
                            let base = match header[1] & 0x7f {
                                126 => 4,
                                127 => 10,
                                _ => 2,
                            };
                            let masked = header[1] & 0x80 != 0;
                            *self = Self::Header {
                                bytes: header,
                                needed: Some(base + if masked { 4 } else { 0 }),
                            };
                        }
                        Some(needed) => {
                            let take = (needed - header.len()).min(bytes.len());
                            header.extend_from_slice(&bytes[..take]);
                            bytes = &bytes[take..];
                            if header.len() < needed {
                                *self = Self::Header {
                                    bytes: header,
                                    needed: Some(needed),
                                };
                                return;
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
                            *self = if payload == 0 {
                                Self::Boundary
                            } else {
                                Self::Payload { remaining: payload }
                            };
                        }
                    }
                }
                Self::Payload { mut remaining } => {
                    if bytes.is_empty() {
                        *self = Self::Payload { remaining };
                        return;
                    }
                    let take = usize::try_from(remaining.min(bytes.len() as u64))
                        .expect("a consumed payload chunk fits the buffer");
                    remaining -= take as u64;
                    bytes = &bytes[take..];
                    *self = if remaining == 0 {
                        Self::Boundary
                    } else {
                        Self::Payload { remaining }
                    };
                }
            }
        }
    }
}

/// How the Space→client copy ended.
enum CopyOutcome {
    /// The Space closed its side of the tunnel.
    Ended,
    /// Shutdown arrived with the copy on a WebSocket frame boundary.
    Close,
}

/// Copies the Space's bytes to the client until the connection ends, the idle
/// timeout expires, or shutdown can close the tunnel at a frame boundary.
///
/// A close frame may only start a fresh WebSocket frame. When a frame is in
/// flight the copy forwards the rest of it first; the caller bounds that wait
/// with [`TUNNEL_CLOSE_GRACE`], so a stalled or oversized frame drops the
/// connection without a close frame rather than corrupting the frame.
async fn copy_to_client<W>(
    reader: &mut BoxRead,
    writer: &mut W,
    frames: &mut FrameProgress,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
    idle_timeout: Duration,
    activity: tokio::sync::watch::Sender<Instant>,
) -> std::io::Result<CopyOutcome>
where
    W: AsyncWrite + Unpin,
{
    let mut buffer = [0_u8; TUNNEL_BUFFER];
    let mut changed = activity.subscribe();
    let mut closing = false;
    loop {
        if !closing && *shutdown.borrow() {
            closing = true;
        }
        if closing && frames.at_boundary() {
            return Ok(CopyOutcome::Close);
        }
        if closing {
            // Finish the frame in flight; the caller's join grace bounds it.
            let read = reader.read(&mut buffer).await?;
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
            _ = shutdown.changed() => {}
            _ = changed.changed() => {}
            _ = tokio::time::sleep_until(deadline) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "WebSocket idle timeout",
                ));
            }
        }
    }
}

fn upgraded_io(upgraded: Upgraded) -> std::io::Result<(BoxRead, BoxWrite)> {
    let upgraded = match hyper_util::server::conn::auto::upgrade::downcast::<
        TokioIo<tokio::net::TcpStream>,
    >(upgraded)
    {
        Ok(parts) => return split_upgraded(WithTokioIo::new(parts.io), parts.read_buf),
        Err(upgraded) => upgraded,
    };
    let parts = upgraded
        .downcast::<TokioIo<tokio::net::TcpStream>>()
        .map_err(|_| std::io::Error::other("the upgraded connection is not TCP"))?;
    split_upgraded(WithTokioIo::new(parts.io), parts.read_buf)
}

fn split_upgraded<T>(io: T, read_buf: Bytes) -> std::io::Result<(BoxRead, BoxWrite)>
where
    T: AsyncRead + AsyncWrite + Send + 'static,
{
    let (read, write) = tokio::io::split(io);
    let read = Box::pin(AsyncReadExt::chain(std::io::Cursor::new(read_buf), read));
    let write = Box::pin(write);
    Ok((read, write))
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
        Config, MAX_UNKNOWN_KEYS, NEGATIVE_CACHE_TTL, NegativeCache, Replay, ReplayBody,
        SNAPSHOT_GRACE, State, UnknownLimiter, snapshot_expired,
    };
    use crate::directory::{ClusterDirectory, ClusterSnapshot, DirectoryError};
    use axum::body::Body;
    use futures_util::future::BoxFuture;
    use http_body::Body as _;
    use neha::id::Id;
    use std::collections::HashMap;
    use std::future::poll_fn;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::task::Poll;
    use std::time::Duration;
    use tokio::time::Instant;

    struct CountingDirectory {
        snapshot: Mutex<ClusterSnapshot>,
        reads: AtomicUsize,
    }

    impl ClusterDirectory for CountingDirectory {
        fn snapshot(&self) -> BoxFuture<'_, Result<ClusterSnapshot, DirectoryError>> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            let snapshot = self.snapshot.lock().expect("directory lock").clone();
            Box::pin(async move { Ok(snapshot) })
        }
    }

    fn config() -> Config {
        Config {
            domain: "neha.example".to_owned(),
            root_upstreams: Vec::new(),
            single_space_address: None,
            secret: b"test-secret".to_vec(),
            trusted_proxies: Vec::new(),
            connect_timeout: Duration::from_millis(750),
            response_header_timeout: Duration::from_secs(30),
            refresh_interval: Duration::from_secs(1),
            websocket_idle_timeout: Duration::from_secs(300),
            unknown_rate_limit: 20,
            unknown_rate_window: Duration::from_secs(10),
        }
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
    fn negative_cache_is_bounded_expires_and_invalidates_new_active_spaces() {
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
        let snapshot = ClusterSnapshot {
            active: HashMap::from([(
                "active-space".to_owned(),
                crate::directory::SpacePlacement {
                    id: Id::new(),
                    owner: None,
                    active: true,
                },
            )]),
            ..ClusterSnapshot::default()
        };
        cache.invalidate_active(&snapshot);
        assert!(!cache.contains("active-space", now));
    }

    #[tokio::test]
    async fn a_refresh_waiter_skips_the_directory_when_the_snapshot_advanced() {
        let directory = Arc::new(CountingDirectory {
            snapshot: Mutex::new(ClusterSnapshot::default()),
            reads: AtomicUsize::new(0),
        });
        let state = Arc::new(State::new(config(), directory.clone()).await.unwrap());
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
}
