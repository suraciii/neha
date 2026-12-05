//! Streaming forwarding, placement, replay checks, and upgraded tunnels.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
use axum::routing::get;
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
use neha::id::Id;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::config::{Config, forwarded_address, normalize_domain, trusted_peer};
use crate::directory::{ClusterDirectory, ClusterSnapshot, DirectoryError, SpacePlacement};
use crate::rendezvous;
use crate::signature::{GatewaySignature, HEADER as SIGNATURE_HEADER};

const OWNER_ADDR_HEADER: &str = "x-neha-owner-addr";
const MAX_UNKNOWN_KEYS: usize = 4_096;
const TUNNEL_BUFFER: usize = 16 * 1024;
const SNAPSHOT_GRACE: Duration = Duration::from_secs(15);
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

    /// Stops the listener, membership refresh, and every upgraded tunnel.
    pub async fn shutdown(self) {
        self.server.abort();
        self.refresh.abort();
        let _ = self.server.await;
        let _ = self.refresh.await;
        let mut tunnels = self
            .state
            .tunnels
            .lock()
            .expect("Gateway tunnel registry")
            .take()
            .expect("the Gateway tunnel registry exists");
        tunnels.shutdown().await;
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
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(ready))
        .fallback(handle)
        .layer(Extension(state.clone()))
        .into_make_service_with_connect_info::<SocketAddr>();
    let server = tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, router).await {
            tracing::error!(
                target: "neha::gateway",
                event = "gateway.serve_failed",
                error = %error,
                "the Gateway listener stopped"
            );
        }
    });
    let refresh_state = Arc::clone(&state);
    let refresh = tokio::spawn(async move {
        let mut interval = tokio::time::interval(refresh_state.config.refresh_interval);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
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
    })
}

async fn ready(Extension(state): Extension<Arc<State>>) -> Response {
    if state.snapshot().is_ok() {
        StatusCode::OK.into_response()
    } else {
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    }
}

struct SnapshotCell {
    snapshot: Arc<ClusterSnapshot>,
    fetched_at: Instant,
}

struct CachedOwner {
    addr: SocketAddr,
    expires_at: Instant,
}

struct State {
    config: Config,
    directory: Arc<dyn ClusterDirectory>,
    signature: GatewaySignature,
    client: Client<HttpConnector, Body>,
    snapshot: std::sync::RwLock<SnapshotCell>,
    refresh_lock: tokio::sync::Mutex<()>,
    owners: Mutex<HashMap<Id, CachedOwner>>,
    root_counter: AtomicUsize,
    unknown: Mutex<UnknownLimiter>,
    tunnels: Mutex<Option<JoinSet<()>>>,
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
            owners: Mutex::new(HashMap::new()),
            root_counter: AtomicUsize::new(0),
            unknown: Mutex::new(UnknownLimiter::default()),
            tunnels: Mutex::new(Some(JoinSet::new())),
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

    async fn refresh(&self) -> Result<(), DirectoryError> {
        #[cfg(feature = "test-support")]
        if self.refresh_paused.load(Ordering::SeqCst) {
            return Ok(());
        }
        let _refresh = self.refresh_lock.lock().await;
        let snapshot = Arc::new(self.directory.snapshot().await?);
        *self.snapshot.write().expect("Gateway snapshot lock") = SnapshotCell {
            snapshot,
            fetched_at: Instant::now(),
        };
        Ok(())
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

#[derive(Default)]
struct UnknownLimiter {
    windows: HashMap<(String, std::net::IpAddr), UnknownWindow>,
}

struct UnknownWindow {
    started_at: Instant,
    count: u32,
}

impl UnknownLimiter {
    fn allow(&mut self, host: &str, peer: std::net::IpAddr, limit: u32, window: Duration) -> bool {
        let now = Instant::now();
        self.windows
            .retain(|_, entry| now.duration_since(entry.started_at) < window);
        let key = (host.to_owned(), peer);
        if !self.windows.contains_key(&key) && self.windows.len() >= MAX_UNKNOWN_KEYS {
            return false;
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
            return state
                .space(request, peer, SpaceSelector::Address(address), false)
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
        .space(request, peer, SpaceSelector::Address(address), false)
        .await
}

#[derive(Clone, Copy)]
enum SpaceSelector<'a> {
    Address(&'a str),
    Id(Id),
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
            .verifies(request.method(), &target, &host, supplied)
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
        let internal_control = action != "wake";
        self.space(request, peer, SpaceSelector::Id(id), internal_control)
            .await
    }

    async fn space(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        selector: SpaceSelector<'_>,
        internal_control: bool,
    ) -> Response {
        let mut snapshot = match self.snapshot() {
            Ok(snapshot) => snapshot,
            Err(status) => return status.into_response(),
        };
        let mut placement = match selector {
            SpaceSelector::Address(address) => snapshot.space(address).cloned(),
            SpaceSelector::Id(id) => snapshot.space_by_id(id).cloned(),
        };
        if placement.is_none() && internal_control {
            if self.refresh().await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            snapshot = match self.snapshot() {
                Ok(snapshot) => snapshot,
                Err(status) => return status.into_response(),
            };
            placement = match selector {
                SpaceSelector::Address(address) => snapshot.space(address).cloned(),
                SpaceSelector::Id(id) => snapshot.space_by_id(id).cloned(),
            };
        }
        if placement.is_none() && !internal_control {
            let client_ip = forwarded(&self.config, peer, request.headers()).0;
            if !self.unknown.lock().expect("Gateway unknown limiter").allow(
                &state_host(&request),
                client_ip,
                self.config.unknown_rate_limit,
                self.config.unknown_rate_window,
            ) {
                return rate_limited();
            }
            if self.refresh().await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            snapshot = match self.snapshot() {
                Ok(snapshot) => snapshot,
                Err(status) => return status.into_response(),
            };
            placement = match selector {
                SpaceSelector::Address(address) => snapshot.space(address).cloned(),
                SpaceSelector::Id(id) => snapshot.space_by_id(id).cloned(),
            };
        }
        let Some(mut placement) = placement else {
            if internal_control {
                return StatusCode::NOT_FOUND.into_response();
            }
            return StatusCode::NOT_FOUND.into_response();
        };
        let mut owner = self.owner(&placement, &snapshot);
        if owner.is_none() && internal_control {
            if self.refresh().await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            snapshot = match self.snapshot() {
                Ok(snapshot) => snapshot,
                Err(status) => return status.into_response(),
            };
            placement = match selector {
                SpaceSelector::Address(address) => snapshot.space(address).cloned(),
                SpaceSelector::Id(id) => snapshot.space_by_id(id).cloned(),
            }
            .unwrap_or(placement);
            owner = self.owner(&placement, &snapshot);
            if owner.is_none() {
                return StatusCode::NO_CONTENT.into_response();
            }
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
                WakeOutcome::Ready => {
                    return self
                        .forward_space(request, peer, &placement, node.addr)
                        .await;
                }
                WakeOutcome::Owner(addr) => {
                    self.remember_owner(&placement, &snapshot, addr);
                    return self.forward_space(request, peer, &placement, addr).await;
                }
                WakeOutcome::Failed(status) => return status.into_response(),
            }
        };
        self.forward_space(request, peer, &placement, owner).await
    }

    async fn wake(
        &self,
        addr: SocketAddr,
        space_id: Id,
        host: &str,
        peer: SocketAddr,
    ) -> WakeOutcome {
        let target = format!("/internal/spaces/{space_id}/wake");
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
            _ => return WakeOutcome::Failed(StatusCode::BAD_GATEWAY),
        };
        if response.status().is_success() {
            return WakeOutcome::Ready;
        }
        if response.status() == StatusCode::MISDIRECTED_REQUEST
            && let Some(addr) = self
                .snapshot()
                .ok()
                .and_then(|snapshot| self.valid_owner(response.headers(), &snapshot))
        {
            return WakeOutcome::Owner(addr);
        }
        WakeOutcome::Failed(StatusCode::BAD_GATEWAY)
    }

    async fn forward_root(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        upstream: &str,
    ) -> Response {
        let (parts, body) = request.into_parts();
        let on_upgrade = parts.extensions.get::<HyperOnUpgrade>().cloned();
        let head = RequestHead {
            method: parts.method,
            uri: parts.uri,
            headers: parts.headers,
        };
        let response = self
            .send(
                head,
                Body::from_stream(body.into_data_stream()),
                upstream,
                peer,
                None,
            )
            .await;
        match response {
            Ok(response) => self.finish_response(response, on_upgrade).await,
            Err(_) => StatusCode::BAD_GATEWAY.into_response(),
        }
    }

    async fn forward_space(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        placement: &SpacePlacement,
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
        };
        let first_body = match &replay {
            Replay::Empty => Body::empty(),
            Replay::Continue(shared) => Body::new(ReplayBody::new(Arc::clone(shared))),
            Replay::Never => Body::from_stream(body.into_data_stream()),
        };
        let continue_gate = match &replay {
            Replay::Continue(shared) => Some(Arc::clone(&shared.gate)),
            Replay::Empty | Replay::Never => None,
        };
        let first = match self
            .send(head.clone(), first_body, addr, peer, continue_gate.clone())
            .await
        {
            Ok(response) => response,
            Err(_) => return StatusCode::BAD_GATEWAY.into_response(),
        };
        if first.status() != StatusCode::MISDIRECTED_REQUEST {
            return self.finish_response(first, on_upgrade).await;
        }
        let current = match self.snapshot() {
            Ok(snapshot) => snapshot,
            Err(status) => return status.into_response(),
        };
        let Some(owner) = self.valid_owner(first.headers(), &current) else {
            return self.finish_response(first, on_upgrade).await;
        };
        self.remember_owner(placement, &current, owner);
        let retry_body = match &replay {
            Replay::Empty => Some(Body::empty()),
            Replay::Continue(shared) if !shared.started.load(Ordering::SeqCst) => {
                shared.gate.allowed.store(false, Ordering::SeqCst);
                Some(Body::new(ReplayBody::new(Arc::clone(shared))))
            }
            Replay::Continue(_) | Replay::Never => None,
        };
        let Some(retry_body) = retry_body else {
            return self.finish_response(first, on_upgrade).await;
        };
        drop(first);
        let second = match self
            .send(head, retry_body, owner, peer, continue_gate)
            .await
        {
            Ok(response) => response,
            Err(_) => return StatusCode::BAD_GATEWAY.into_response(),
        };
        self.finish_response(second, on_upgrade).await
    }

    async fn send(
        &self,
        head: RequestHead,
        body: Body,
        upstream: impl ToString,
        peer: SocketAddr,
        continue_gate: Option<Arc<ContinueGate>>,
    ) -> Result<hyper::Response<Incoming>, String> {
        let upstream = upstream.to_string();
        let host = single_host(&head.headers)
            .map_err(|_| "the request has no valid Host header".to_owned())?;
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
        let signature = self.signature.sign(&head.method, &target, &host);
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
            .map_err(|error| format!("invalid upstream target: {error}"))?;
        let mut request = hyper::Request::new(body);
        *request.method_mut() = head.method;
        *request.uri_mut() = uri;
        *request.version_mut() = Version::HTTP_11;
        *request.headers_mut() = headers;
        if let Some(gate) = continue_gate {
            hyper::ext::on_informational(&mut request, move |response| {
                if response.status() == StatusCode::CONTINUE {
                    gate.allowed.store(true, Ordering::SeqCst);
                    gate.notify.notify_one();
                }
            });
        }
        self.client
            .request(request)
            .await
            .map_err(|error| error.to_string())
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
            self.spawn_tunnel(async move {
                if let Err(error) = tunnel(on_upgrade, backend_upgrade, idle).await {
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
    Ready,
    Owner(SocketAddr),
    Failed(StatusCode),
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
                    notify: tokio::sync::Notify::new(),
                }),
            }));
        }
        Self::Never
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
    notify: tokio::sync::Notify,
}

struct ReplayBody {
    shared: Arc<SharedBody>,
}

impl ReplayBody {
    fn new(shared: Arc<SharedBody>) -> Self {
        Self { shared }
    }
}

impl HttpBody for ReplayBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        loop {
            let notified = self.shared.gate.notify.notified();
            tokio::pin!(notified);
            if self.shared.gate.allowed.load(Ordering::SeqCst) {
                break;
            }
            if notified.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
        }
        self.shared.started.store(true, Ordering::SeqCst);
        let mut stream = self.shared.stream.lock().expect("replayable request body");
        let stream = stream
            .as_mut()
            .expect("a replayable body is polled only once per attempt");
        Pin::new(stream).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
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
    let to_backend = copy_direction(
        &mut client_read,
        &mut backend_write,
        idle_timeout,
        activity.clone(),
    );
    let to_client = copy_direction(
        &mut backend_read,
        &mut client_write,
        idle_timeout,
        activity.clone(),
    );
    tokio::select! {
        result = to_backend => result,
        result = to_client => result,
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
    use super::{SNAPSHOT_GRACE, snapshot_expired};
    use std::time::Duration;
    use tokio::time::Instant;

    #[test]
    fn a_snapshot_remains_usable_through_the_heartbeat_grace_window() {
        let now = Instant::now();
        assert!(!snapshot_expired(now - Duration::from_secs(3), now));
        assert!(snapshot_expired(
            now - SNAPSHOT_GRACE - Duration::from_secs(1),
            now
        ));
    }
}
