//! Streaming forwarding, placement, replay checks, and upgraded tunnels.

mod cache;
mod forward;
mod http;
mod resolution;
#[cfg(test)]
mod tests;
mod tunnel;

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Extension;
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use hyper_rustls::{ConfigBuilderExt as _, HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioTimer};
use neha::cluster::GatewaySignature;
use neha::id::Id;
use neha::routing::{
    RequestTarget, RoutingTopology, classify_request, is_space_webhook_namespace,
    is_space_webhook_path, normalize_domain,
};
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::config::{Config, GatewayDatabaseConfig};
use crate::directory::{ClusterDirectory, DirectoryError};

use cache::{
    CachedOwner, MisdirectedCooldown, NegativeCache, NodeSnapshot, OwnerRefreshState, SnapshotCell,
    SpaceCache, UnknownLimiter,
};

use forward::{RouteKind, SpaceSelector};

use http::{
    authority_host, forwarded, is_websocket_upgrade, single_host, state_host, webhook_not_found,
    webhook_rate_limited,
};

use resolution::{MISDIRECTED_REFRESH_COOLDOWN, OWNER_REFRESH_COOLDOWN};

use tunnel::TUNNEL_CLOSE_GRACE;

/// Static reason returned by [`RunningGateway::wait_fatal`] when the listener
/// task ends unexpectedly.
const LISTENER_EXIT_REASON: &str = "the Gateway listener task exited unexpectedly";
/// Static reason returned by [`RunningGateway::wait_fatal`] when the refresh
/// task ends unexpectedly.
const REFRESH_EXIT_REASON: &str = "the Gateway refresh task exited unexpectedly";

/// How long shutdown waits for short in-flight HTTP before closing tunnels.
const SHUTDOWN_HTTP_GRACE: Duration = Duration::from_secs(5);

/// How many Webhook deliveries one client address may send one Space host
/// per [`WEBHOOK_RATE_WINDOW`] before the Gateway answers `429` without
/// routing them. A well-formed delivery may wake a cold Space, so this
/// budget sits ahead of the routing directory, not behind it.
const WEBHOOK_RATE_LIMIT: u32 = 60;

/// The window the Webhook delivery budget resets over.
const WEBHOOK_RATE_WINDOW: Duration = Duration::from_secs(60);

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
        self.state.tunnel_shutdown.send_replace(true);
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

/// Returns the current Unix time in whole seconds for Gateway signatures.
///
/// The Gateway keeps its own reading because it does not depend on `neha-net`.
fn unix_seconds_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or_default()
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
        use axum::serve::ListenerExt as _;
        let listener = listener.tap_io(|stream| {
            let _ = stream.set_nodelay(true);
        });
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
    /// The Webhook delivery budget, kept apart from `unknown` so a flood of
    /// hook probes cannot spend the budget unknown-Space routing shares.
    hooks: Mutex<UnknownLimiter>,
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
        let signature =
            GatewaySignature::with_clock_fn(config.secret.clone(), Arc::new(unix_seconds_now));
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
            hooks: Mutex::new(UnknownLimiter::default()),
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

    /// Applies the Webhook ingress gate that runs before request
    /// classification, returning the response the Gateway answers itself.
    ///
    /// A `/hooks/v1/` path naming no canonical Automation is the uniform
    /// JSON 404 without a routing-directory read, so a probe never wakes a
    /// cold Space. A well-formed path counts against the per-address budget
    /// first; only a delivery inside the budget continues to normal Space
    /// routing.
    fn webhook_gate(&self, request: &Request<Body>, peer: SocketAddr) -> Option<Response> {
        let path = request.uri().path();
        if !is_space_webhook_path(path) {
            return is_space_webhook_namespace(path).then(webhook_not_found);
        }
        let client_ip = forwarded(&self.config, peer, request.headers()).0;
        let allowed = self.hooks.lock().expect("Gateway webhook limiter").allow(
            &state_host(request),
            client_ip,
            WEBHOOK_RATE_LIMIT,
            WEBHOOK_RATE_WINDOW,
        );
        (!allowed).then(|| webhook_rate_limited(WEBHOOK_RATE_WINDOW.as_secs()))
    }
}

fn duration_millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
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
    if let Some(response) = state.webhook_gate(&request, peer) {
        return response;
    }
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
                RequestTarget::UnknownHost => {
                    if state.config.allow_custom_space_domains
                        && matches!(topology, RoutingTopology::Subdomain { .. })
                        && let Some(custom_host) = hostname.as_deref()
                    {
                        state
                            .space(
                                request,
                                peer,
                                SpaceSelector::CustomHost(custom_host),
                                RouteKind::Public,
                                None,
                            )
                            .await
                    } else {
                        StatusCode::NOT_FOUND.into_response()
                    }
                }
                RequestTarget::Internal | RequestTarget::Probe { .. } => {
                    unreachable!("internal and probe targets are handled above")
                }
            }
        }
    }
}
