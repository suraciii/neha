//! The standalone relay server: public HTTP/WebSocket entry, the signed
//! WebSocket tunnel handshake, and the internal TLS-ask endpoint.

mod forward;
mod limits;
mod push;
mod registry;
mod timed_io;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Query, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::{SinkExt as _, StreamExt as _};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use thiserror::Error;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::compat::TokioAsyncReadCompatExt as _;
use tower::ServiceExt as _;

use timed_io::TimedIo;

use crate::config::{Config, ConfigError, TokenAuthError, TokenIdentity, TokenStore};
use crate::protocol::{
    ERROR_AUTH_FAILED, ERROR_CAPACITY, ERROR_PROTOCOL, HandshakeMessage, PROTOCOL_VERSION,
    encode_b64, fresh_nonce, verify_auth,
};
use crate::server::registry::RegisterError;
use crate::tunnel::{MAX_WS_MESSAGE_BYTES, yamux_config};
use neha_push_relay::{MemoryPushRelay, PUSH_RELAY_PATH, PushRelay};

/// How long the control handshake waits for the client's auth message.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a public request waits for the tunnel to open a stream.
pub(super) const OPEN_STREAM_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a forwarded request waits for response headers after the last
/// request-body progress.
pub(super) const RESPONSE_HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// The total time one forwarded request may spend uploading and waiting for
/// response headers, so trickle uploads cannot hold tunnel slots indefinitely.
pub(super) const MAX_REQUEST_HEADER_WAIT: Duration = Duration::from_secs(15 * 60);
/// How long one write to an upgraded connection may block.
pub(super) const SLOW_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long an upgraded tunnel may stay idle in both directions.
pub(super) const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// How long the upgrade handshake may take after the 101 response.
pub(super) const UPGRADE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long graceful shutdown waits for open tunnels and listeners.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
/// The base interval between tunnel heartbeats.
const HEARTBEAT_BASE: Duration = Duration::from_secs(20);
/// The random extra delay added to each heartbeat.
const HEARTBEAT_JITTER_SECS: u64 = 10;
/// How long a tunnel reader waits for any peer frame.
const READ_IDLE_TIMEOUT: Duration = Duration::from_secs(75);
/// The buffer between one WebSocket and its Yamux multiplexer.
const BRIDGE_BUFFER_BYTES: usize = 256 * 1024;
/// How often the standalone Push Relay sweeps idle channels and expired
/// ciphertexts.
const PUSH_GC_INTERVAL: Duration = Duration::from_secs(60);
/// How often the background task checks `tokens.toml` for changes.
const TOKEN_REFRESH_INTERVAL: Duration = Duration::from_secs(5);
/// The relay could not start.
#[derive(Debug, Error)]
pub enum RelayError {
    /// The configuration or token store was invalid.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// One configured listener could not bind.
    #[error("the {field} listener cannot bind {addr}: {source}")]
    Bind {
        /// Which listener failed.
        field: &'static str,
        /// The configured address.
        addr: SocketAddr,
        /// The bind error.
        #[source]
        source: std::io::Error,
    },
    /// A bound listener did not report its local address.
    #[error("the listener address cannot be read: {0}")]
    LocalAddr(#[source] std::io::Error),
}

/// A running relay server.
pub struct RunningRelay {
    public_addr: SocketAddr,
    internal_addr: SocketAddr,
    state: Arc<ServerState>,
    public_task: JoinHandle<()>,
    internal_task: JoinHandle<()>,
    token_task: JoinHandle<()>,
}

impl RunningRelay {
    /// The address the public listener actually bound.
    #[must_use]
    pub fn public_addr(&self) -> SocketAddr {
        self.public_addr
    }

    /// The address the internal TLS-ask listener actually bound.
    #[must_use]
    pub fn internal_addr(&self) -> SocketAddr {
        self.internal_addr
    }

    /// Stops accepting, closes open tunnels within the grace period, and
    /// returns once both listeners stop.
    pub async fn shutdown(self) {
        let Self {
            state,
            mut public_task,
            mut internal_task,
            mut token_task,
            ..
        } = self;
        // Mark shutdown in the registry before waking tasks: a reconnect
        // handshake racing this moment must refuse without replacing the live
        // session whose active request is still draining.
        state
            .registry
            .lock()
            .expect("the registry lock is not poisoned")
            .begin_shutdown();
        state.push_relay.notify_shutdown();
        state.shutdown.send_replace(true);
        let drained = tokio::time::timeout(SHUTDOWN_GRACE, async {
            let _ = tokio::join!(&mut public_task, &mut internal_task, &mut token_task);
            while state.active_tunnels.load(Ordering::Acquire) > 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        // Tunnels stay connected while public connections drain so active
        // streams finish; they are cancelled once drained or after the grace.
        state
            .registry
            .lock()
            .expect("the registry lock is not poisoned")
            .cancel_all();
        if drained.is_err() {
            public_task.abort();
            internal_task.abort();
            token_task.abort();
        }
    }
}

struct ServerState {
    config: Config,
    tokens: Arc<TokenStore>,
    push_relay: Arc<PushRelay>,
    push_backend: push::RelayPushBackend,
    registry: Mutex<registry::Registry>,
    limiter: limits::TrafficLimiter,
    shutdown: watch::Sender<bool>,
    /// Upgraded public tunnels still streaming, drained during shutdown.
    active_tunnels: AtomicUsize,
}

impl ServerState {
    fn is_shutting_down(&self) -> bool {
        *self.shutdown.borrow()
            || self
                .registry
                .lock()
                .expect("the registry lock is not poisoned")
                .is_shutting_down()
    }

    fn response_header_timeout(&self) -> Duration {
        self.config
            .response_header_timeout()
            .unwrap_or(RESPONSE_HEADER_TIMEOUT)
    }

    fn max_request_header_wait(&self) -> Duration {
        self.config
            .max_request_header_wait()
            .unwrap_or(MAX_REQUEST_HEADER_WAIT)
    }

    fn track_tunnel(self: &Arc<Self>) -> ActiveTunnelGuard {
        self.active_tunnels.fetch_add(1, Ordering::AcqRel);
        ActiveTunnelGuard {
            state: Arc::clone(self),
        }
    }
}

struct ActiveTunnelGuard {
    state: Arc<ServerState>,
}

impl Drop for ActiveTunnelGuard {
    fn drop(&mut self) {
        self.state.active_tunnels.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Binds both listeners and starts serving.
pub async fn start(config: Config) -> Result<RunningRelay, RelayError> {
    crate::config::validate_push_mode(&config)?;
    let tokens = Arc::new(TokenStore::new(&config)?);
    let push_origin = format!("https://{}", config.domain.authority());
    let push_relay_url = format!("{push_origin}{PUSH_RELAY_PATH}");
    let push_relay = Arc::new(PushRelay::with_enabled(config.push_enabled));
    let mut config = config;
    config.token = None;
    let limiter = limits::TrafficLimiter::new(config.limits.max_mb_per_address_per_hour);
    let public_listener =
        TcpListener::bind(config.listen)
            .await
            .map_err(|source| RelayError::Bind {
                field: "public",
                addr: config.listen,
                source,
            })?;
    let public_addr = public_listener
        .local_addr()
        .map_err(RelayError::LocalAddr)?;
    let internal_listen = config.internal_listen;
    let internal_listener =
        TcpListener::bind(internal_listen)
            .await
            .map_err(|source| RelayError::Bind {
                field: "internal",
                addr: internal_listen,
                source,
            })?;
    let internal_addr = internal_listener
        .local_addr()
        .map_err(RelayError::LocalAddr)?;
    let (shutdown, _) = watch::channel(false);
    let push_backend = push::RelayPushBackend::new(
        push_origin,
        push_relay_url,
        Arc::clone(&tokens),
        Arc::new(MemoryPushRelay::new()),
        Arc::clone(&push_relay),
    );
    let state = Arc::new(ServerState {
        config,
        tokens,
        push_relay: Arc::clone(&push_relay),
        push_backend: push_backend.clone(),
        registry: Mutex::new(registry::Registry::default()),
        limiter,
        shutdown,
        active_tunnels: AtomicUsize::new(0),
    });
    let push_router =
        neha_push_relay::router::<Arc<ServerState>, _>(Arc::clone(&push_relay), push_backend)
            .layer(axum::middleware::from_fn_with_state(
                Arc::clone(&state),
                require_relay_authority,
            ));
    let public_router = Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/auth-info", get(auth_info))
        .route("/v1/tunnel", get(tunnel))
        .merge(push_router)
        .fallback(public_fallback)
        .with_state(Arc::clone(&state));
    let internal_router = Router::new()
        .route("/internal/allow-tls", get(allow_tls))
        .with_state(Arc::clone(&state));
    let public_shutdown = state.shutdown.subscribe();
    let public_task = tokio::spawn(serve_public(
        public_listener,
        public_router,
        Arc::clone(&state),
        public_shutdown,
    ));
    let mut internal_shutdown = state.shutdown.subscribe();
    let internal_task = tokio::spawn(async move {
        let _ = axum::serve(internal_listener, internal_router)
            .with_graceful_shutdown(async move {
                wait_flag(&mut internal_shutdown).await;
            })
            .await;
    });
    let token_shutdown = state.shutdown.subscribe();
    let token_task = tokio::spawn(refresh_tokens(Arc::clone(&state), token_shutdown));
    Ok(RunningRelay {
        public_addr,
        internal_addr,
        state,
        public_task,
        internal_task,
        token_task,
    })
}

/// Refreshes `tokens.toml` away from the request path and prunes Push Relay
/// channels whose invite tokens were removed.
async fn refresh_tokens(state: Arc<ServerState>, mut shutdown: watch::Receiver<bool>) {
    if state.config.tokens_file.is_none() {
        return;
    }
    let interval = state
        .config
        .token_refresh_interval()
        .unwrap_or(TOKEN_REFRESH_INTERVAL);
    let mut tick = tokio::time::interval(interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tick.tick().await;
    loop {
        tokio::select! {
            () = wait_flag(&mut shutdown) => break,
            _ = tick.tick() => refresh_tokens_once(Arc::clone(&state)).await,
        }
    }
}

async fn refresh_tokens_once(state: Arc<ServerState>) {
    let tokens = Arc::clone(&state.tokens);
    let refreshed = tokio::task::spawn_blocking(move || tokens.refresh()).await;
    match refreshed {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::warn!(
                target: "neha::relay",
                event = "relay.tokens.refresh_failed",
                error = %error,
                "could not refresh tokens.toml"
            );
            return;
        }
        Err(error) => {
            tracing::warn!(
                target: "neha::relay",
                event = "relay.tokens.refresh_failed",
                error = %error,
                "the tokens.toml refresh task did not complete"
            );
            return;
        }
    }
    if state.config.push_enabled
        && let Err(error) = state.push_backend.prune_revoked_channels()
    {
        tracing::warn!(
            target: "neha::relay",
            event = "relay.push.token_prune_failed",
            error = %error,
            "could not prune Push Relay channels after refreshing tokens.toml"
        );
    }
}

/// Accepts public connections and serves each with the public router.
///
/// Every accepted socket is wrapped in [`TimedIo`] before hyper drives it,
/// so the slow-write and idle guards cover ordinary HTTP bodies as well as
/// upgraded WebSockets. The visitor address reaches handlers through the
/// same `ConnectInfo` extension axum's listener used to install.
async fn serve_public(
    listener: TcpListener,
    router: Router,
    state: Arc<ServerState>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut connections = tokio::task::JoinSet::new();
    let mut gc_tick = tokio::time::interval(PUSH_GC_INTERVAL);
    gc_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    gc_tick.tick().await;
    loop {
        tokio::select! {
            () = wait_flag(&mut shutdown) => break,
            _ = gc_tick.tick(), if state.config.push_enabled => {
                state.push_backend.gc(neha_push_relay::relay_now());
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept() => match accepted {
                Ok((stream, peer)) => {
                    let _ = stream.set_nodelay(true);
                    let router = router.clone();
                    let connection_shutdown = shutdown.clone();
                    connections.spawn(serve_connection(
                        stream,
                        peer,
                        router,
                        Arc::clone(&state),
                        connection_shutdown,
                    ));
                }
                Err(error) => {
                    tracing::warn!(
                        target: "neha::relay",
                        event = "relay.public.accept_failed",
                        error = %error,
                        "the public listener could not accept a connection"
                    );
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }
    drop(listener);
    while connections.join_next().await.is_some() {}
}

async fn serve_connection(
    stream: TcpStream,
    peer: SocketAddr,
    router: Router,
    state: Arc<ServerState>,
    mut shutdown: watch::Receiver<bool>,
) {
    let service = service_fn(move |request: axum::http::Request<Incoming>| {
        let router = router.clone();
        let state = Arc::clone(&state);
        async move {
            let (mut parts, body) = request.into_parts();
            parts.extensions.insert(ConnectInfo(peer));
            let request = axum::http::Request::from_parts(parts, Body::new(body));
            let response = dispatch_public(state, peer, router, request).await;
            Ok::<_, std::convert::Infallible>(response)
        }
    });
    let connection = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(TimedIo::new(stream)), service)
        .with_upgrades();
    tokio::pin!(connection);
    tokio::select! {
        result = &mut connection => log_public_connection(result),
        () = wait_flag(&mut shutdown) => {
            connection.as_mut().graceful_shutdown();
            let result = (&mut connection).await;
            log_public_connection(result);
        }
    }
}

fn log_public_connection(result: Result<(), hyper::Error>) {
    if let Err(error) = result {
        tracing::debug!(
            target: "neha::relay",
            event = "relay.public.connection_failed",
            error = %error,
            "a public connection ended with an error"
        );
    }
}

/// Dispatches by `Host` before any path routing.
///
/// Every path on a `<slug>.<domain>` authority belongs to that tunnel,
/// including `/healthz` and `/v1/*`; only non-tunnel hosts reach the relay's
/// own endpoints.
async fn dispatch_public(
    state: Arc<ServerState>,
    peer: SocketAddr,
    router: Router,
    request: axum::http::Request<Body>,
) -> Response {
    let tunnel_host = match forward::single_host(request.headers()) {
        Ok(Some(host)) => {
            let host = host.to_str().expect("single_host checks ASCII");
            state.config.domain.slug_from_authority(host).is_some()
        }
        Ok(None) => false,
        Err(()) => return StatusCode::BAD_REQUEST.into_response(),
    };
    if tunnel_host {
        return forward::proxy_request(state, peer, request).await;
    }
    router
        .oneshot(request)
        .await
        .unwrap_or_else(|never| match never {})
}

async fn wait_flag(receiver: &mut watch::Receiver<bool>) {
    loop {
        if *receiver.borrow() {
            return;
        }
        if receiver.changed().await.is_err() {
            return;
        }
    }
}

async fn healthz(State(state): State<Arc<ServerState>>, headers: HeaderMap) -> Response {
    match forward::single_host(&headers) {
        Ok(Some(host)) => {
            if host
                .to_str()
                .is_ok_and(|host| state.config.domain.is_relay_authority(host))
            {
                "ok".into_response()
            } else {
                StatusCode::NOT_FOUND.into_response()
            }
        }
        Ok(None) => "ok".into_response(),
        Err(()) => StatusCode::BAD_REQUEST.into_response(),
    }
}

fn relay_authority_request(state: &ServerState, headers: &HeaderMap) -> bool {
    matches!(
        forward::single_host(headers),
        Ok(Some(host))
            if host
                .to_str()
                .is_ok_and(|host| state.config.domain.is_relay_authority(host))
    )
}

async fn require_relay_authority(
    State(state): State<Arc<ServerState>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if !relay_authority_request(&state, request.headers()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    next.run(request).await
}

async fn auth_info(State(state): State<Arc<ServerState>>, headers: HeaderMap) -> Response {
    if !relay_authority_request(&state, &headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let body = serde_json::json!({
        "protocol": PROTOCOL_VERSION,
        "auth_mode": state.config.auth_mode.as_str(),
        "relay_domain": state.config.domain.authority(),
    })
    .to_string();
    let mut response = Response::new(Body::from(body));
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(serde::Deserialize)]
struct AllowTlsQuery {
    domain: Option<String>,
}

async fn allow_tls(
    State(state): State<Arc<ServerState>>,
    Query(query): Query<AllowTlsQuery>,
) -> Response {
    let Some(domain) = query.domain else {
        return (StatusCode::FORBIDDEN, "forbidden").into_response();
    };
    let Some(slug) = state.config.domain.slug_from_ask_domain(&domain) else {
        return (StatusCode::FORBIDDEN, "forbidden").into_response();
    };
    let online = state
        .registry
        .lock()
        .expect("the registry lock is not poisoned")
        .is_online(&slug);
    if online {
        (StatusCode::OK, "ok").into_response()
    } else {
        (StatusCode::FORBIDDEN, "forbidden").into_response()
    }
}

async fn public_fallback(
    State(state): State<Arc<ServerState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::http::Request<Body>,
) -> Response {
    forward::proxy_request(state, peer, request).await
}

async fn tunnel(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !relay_authority_request(&state, &headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let presented = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(bearer_token);
    let identity = match state.tokens.authenticate(presented) {
        Ok(identity) => identity,
        Err(TokenAuthError::Missing) => {
            return (StatusCode::UNAUTHORIZED, "an invite token is required").into_response();
        }
        Err(TokenAuthError::Invalid) => {
            return (StatusCode::FORBIDDEN, "the invite token is not valid").into_response();
        }
        Err(TokenAuthError::Unavailable(message)) => {
            tracing::warn!(
                target: "neha::relay",
                event = "relay.tokens.unavailable",
                error = %message,
                "the token store could not be read"
            );
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "the token store is unavailable",
            )
                .into_response();
        }
    };
    ws.max_message_size(MAX_WS_MESSAGE_BYTES)
        .max_frame_size(MAX_WS_MESSAGE_BYTES)
        .on_upgrade(move |socket| session(socket, state, identity))
}

fn bearer_token(value: &str) -> Option<&str> {
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

async fn send_ws(socket: &mut WebSocket, message: &HandshakeMessage) -> Result<(), ()> {
    let text = serde_json::to_string(message).map_err(|_| ())?;
    socket
        .send(WsMessage::Text(text.into()))
        .await
        .map_err(|_| ())
}

async fn recv_ws(socket: &mut WebSocket) -> Result<HandshakeMessage, ()> {
    loop {
        match socket.recv().await {
            Some(Ok(WsMessage::Text(text))) => {
                return serde_json::from_str(text.as_str()).map_err(|_| ());
            }
            Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_))) => {}
            Some(Ok(WsMessage::Close(_))) | Some(Err(_)) | None => return Err(()),
            Some(Ok(_)) => return Err(()),
        }
    }
}

async fn refuse(socket: &mut WebSocket, message: &HandshakeMessage) {
    let _ = send_ws(socket, message).await;
    let _ = socket.send(WsMessage::Close(None)).await;
}

/// Runs one tunnel after the HTTP upgrade.
async fn session(mut socket: WebSocket, state: Arc<ServerState>, identity: Option<TokenIdentity>) {
    let nonce = fresh_nonce();
    let relay_domain = state.config.domain.authority();
    let challenge = HandshakeMessage::Challenge {
        nonce: encode_b64(&nonce),
        relay_domain: relay_domain.clone(),
        protocol: PROTOCOL_VERSION,
    };
    if send_ws(&mut socket, &challenge).await.is_err() {
        return;
    }
    let auth = match tokio::time::timeout(HANDSHAKE_TIMEOUT, recv_ws(&mut socket)).await {
        Ok(Ok(message)) => message,
        _ => {
            refuse(
                &mut socket,
                &HandshakeMessage::Error {
                    code: ERROR_PROTOCOL.to_owned(),
                    message: "the auth message did not arrive in time".to_owned(),
                },
            )
            .await;
            return;
        }
    };
    let (pubkey, signature, protocol) = match auth {
        HandshakeMessage::Auth {
            pubkey,
            signature,
            protocol,
        } => (pubkey, signature, protocol),
        _ => {
            refuse(
                &mut socket,
                &HandshakeMessage::Error {
                    code: ERROR_PROTOCOL.to_owned(),
                    message: "the first message must be auth".to_owned(),
                },
            )
            .await;
            return;
        }
    };
    if protocol != PROTOCOL_VERSION {
        refuse(
            &mut socket,
            &HandshakeMessage::Error {
                code: ERROR_PROTOCOL.to_owned(),
                message: format!("protocol {protocol} is not supported"),
            },
        )
        .await;
        return;
    }
    let verified = match verify_auth(&pubkey, &signature, &nonce, &relay_domain) {
        Ok(verified) => verified,
        Err(_) => {
            refuse(
                &mut socket,
                &HandshakeMessage::Error {
                    code: ERROR_AUTH_FAILED.to_owned(),
                    message: "the auth signature is not valid".to_owned(),
                },
            )
            .await;
            return;
        }
    };
    let slug = verified.slug;
    let external_origin = state.config.domain.external_origin(&slug);
    let max_streams = state.config.limits.max_streams_per_tunnel;
    let (open_tx, open_rx) = mpsc::channel(max_streams);
    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    let token = identity.map(|identity| (identity.key, identity.max_active_tunnels));
    let registered = state
        .registry
        .lock()
        .expect("the registry lock is not poisoned")
        .register(
            slug.clone(),
            token,
            state.config.limits.max_tunnels,
            max_streams,
            open_tx,
            cancel_tx,
        );
    let (session_id, replaced) = match registered {
        Ok(registered) => registered,
        Err(RegisterError::TokenLimit) => {
            refuse(
                &mut socket,
                &HandshakeMessage::Error {
                    code: ERROR_CAPACITY.to_owned(),
                    message: "this invite token already holds its active tunnels".to_owned(),
                },
            )
            .await;
            return;
        }
        Err(RegisterError::GlobalLimit) => {
            refuse(
                &mut socket,
                &HandshakeMessage::Error {
                    code: ERROR_CAPACITY.to_owned(),
                    message: "the relay is at its tunnel limit".to_owned(),
                },
            )
            .await;
            return;
        }
        Err(RegisterError::ShuttingDown) => {
            refuse(
                &mut socket,
                &HandshakeMessage::Error {
                    code: ERROR_CAPACITY.to_owned(),
                    message: "the relay is shutting down".to_owned(),
                },
            )
            .await;
            return;
        }
    };
    if let Some(old) = replaced {
        let _ = old.cancel.send(true);
    }
    let welcome = HandshakeMessage::Welcome {
        slug: slug.clone(),
        external_origin,
        max_streams,
    };
    if send_ws(&mut socket, &welcome).await.is_err() {
        state
            .registry
            .lock()
            .expect("the registry lock is not poisoned")
            .remove_if_current(&slug, session_id);
        return;
    }
    let guard = SessionGuard {
        state: Arc::clone(&state),
        slug,
        id: session_id,
    };
    let duplex = spawn_bridge(socket);
    let connection = yamux::Connection::new(
        duplex.compat(),
        yamux_config(max_streams),
        yamux::Mode::Server,
    );
    tokio::select! {
        () = wait_flag(&mut cancel_rx) => {}
        () = drive_server(connection, open_rx) => {}
    }
    drop(guard);
}

/// Removes this session's registry entry when the session task ends.
struct SessionGuard {
    state: Arc<ServerState>,
    slug: String,
    id: u64,
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.state
            .registry
            .lock()
            .expect("the registry lock is not poisoned")
            .remove_if_current(&self.slug, self.id);
    }
}

enum DriverEvent {
    Inbound(yamux::Stream),
    OpenClosed,
    Ended,
}

/// The most inbound streams one batch may reclaim before servicing outbound
/// requests, so a client flooding stream opens cannot starve new streams.
const MAX_INBOUND_BURST: usize = 8;

/// Drives Yamux and serves outbound stream requests until either side ends.
///
/// At most one request waits for yamux's acknowledgement backlog, and the
/// channel is bounded by the tunnel's stream limit, so slow or unresponsive
/// tunnels cannot grow an unbounded queue of streams to open. A request whose
/// caller gave up is dropped without opening a stream. Inbound streams are
/// reclaimed in bounded batches so ongoing inbound opens cannot starve
/// outbound stream requests.
async fn drive_server(
    mut connection: yamux::Connection<tokio_util::compat::Compat<tokio::io::DuplexStream>>,
    mut open_rx: mpsc::Receiver<registry::OpenRequest>,
) {
    let mut pending: Option<registry::OpenRequest> = None;
    let mut inbound_burst = 0_usize;
    loop {
        let event = std::future::poll_fn(|cx| -> std::task::Poll<DriverEvent> {
            let mut polled_inbound = false;
            loop {
                // Reclaim inbound and closed streams before opening a new one
                // so Yamux frees their slots instead of reporting a fatal
                // `TooManyStreams` during concurrent closes. The burst limit
                // yields to outbound work after a bounded batch.
                if inbound_burst < MAX_INBOUND_BURST {
                    polled_inbound = true;
                    match connection.poll_next_inbound(cx) {
                        std::task::Poll::Ready(Some(Ok(stream))) => {
                            inbound_burst += 1;
                            return std::task::Poll::Ready(DriverEvent::Inbound(stream));
                        }
                        std::task::Poll::Ready(Some(Err(_))) | std::task::Poll::Ready(None) => {
                            return std::task::Poll::Ready(DriverEvent::Ended);
                        }
                        std::task::Poll::Pending => {}
                    }
                }
                if let Some(request) = pending.take() {
                    if request.reply.is_closed() {
                        continue;
                    }
                    match connection.poll_new_outbound(cx) {
                        std::task::Poll::Ready(result) => {
                            inbound_burst = 0;
                            let _ = request
                                .reply
                                .send(result.map_err(|error| error.to_string()));
                            continue;
                        }
                        std::task::Poll::Pending => {
                            pending = Some(request);
                            if !polled_inbound {
                                match connection.poll_next_inbound(cx) {
                                    std::task::Poll::Ready(Some(Ok(stream))) => {
                                        inbound_burst += 1;
                                        return std::task::Poll::Ready(DriverEvent::Inbound(
                                            stream,
                                        ));
                                    }
                                    std::task::Poll::Ready(Some(Err(_)))
                                    | std::task::Poll::Ready(None) => {
                                        return std::task::Poll::Ready(DriverEvent::Ended);
                                    }
                                    std::task::Poll::Pending => {}
                                }
                            }
                            return std::task::Poll::Pending;
                        }
                    }
                }
                match open_rx.poll_recv(cx) {
                    std::task::Poll::Ready(Some(request)) => {
                        if !request.reply.is_closed() {
                            pending = Some(request);
                        }
                        continue;
                    }
                    std::task::Poll::Ready(None) => {
                        return std::task::Poll::Ready(DriverEvent::OpenClosed);
                    }
                    std::task::Poll::Pending => {
                        // Register the inbound waker even after an exhausted
                        // burst so a later inbound stream cannot be missed.
                        if !polled_inbound {
                            match connection.poll_next_inbound(cx) {
                                std::task::Poll::Ready(Some(Ok(stream))) => {
                                    inbound_burst += 1;
                                    return std::task::Poll::Ready(DriverEvent::Inbound(stream));
                                }
                                std::task::Poll::Ready(Some(Err(_)))
                                | std::task::Poll::Ready(None) => {
                                    return std::task::Poll::Ready(DriverEvent::Ended);
                                }
                                std::task::Poll::Pending => {}
                            }
                        }
                        return std::task::Poll::Pending;
                    }
                }
            }
        })
        .await;
        match event {
            DriverEvent::Inbound(stream) => {
                // The relay server opens every stream; a client-initiated one
                // is dropped so it cannot reach anything.
                drop(stream);
            }
            DriverEvent::OpenClosed | DriverEvent::Ended => break,
        }
    }
}

/// Adapts one server WebSocket into a Tokio byte stream for Yamux.
fn spawn_bridge(ws: WebSocket) -> tokio::io::DuplexStream {
    let (sink, stream) = ws.split();
    let (yamux_side, local) = tokio::io::duplex(BRIDGE_BUFFER_BYTES);
    let (mut local_read, mut local_write) = tokio::io::split(local);
    let (flush_tx, mut flush_rx) = mpsc::channel::<()>(1);
    let writer = async move {
        let mut sink = sink;
        let mut buffer = vec![0_u8; 64 * 1024];
        let mut next_heartbeat = Instant::now() + heartbeat_delay();
        loop {
            tokio::select! {
                read = tokio::io::AsyncReadExt::read(&mut local_read, &mut buffer) => match read {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        if sink
                            .send(WsMessage::Binary(bytes::Bytes::copy_from_slice(&buffer[..read])))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                },
                Some(()) = flush_rx.recv() => {
                    if sink.flush().await.is_err() {
                        break;
                    }
                }
                () = tokio::time::sleep_until(next_heartbeat) => {
                    next_heartbeat = Instant::now() + heartbeat_delay();
                    if sink
                        .send(WsMessage::Ping(bytes::Bytes::from_static(b"neha")))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
        let _ = sink.close().await;
    };
    let reader = async move {
        let mut stream = stream;
        loop {
            let next = match tokio::time::timeout(READ_IDLE_TIMEOUT, stream.next()).await {
                Ok(Some(Ok(message))) => message,
                _ => break,
            };
            match next {
                WsMessage::Binary(data) => {
                    if tokio::io::AsyncWriteExt::write_all(&mut local_write, &data)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                WsMessage::Ping(_) | WsMessage::Pong(_) => {
                    let _ = flush_tx.try_send(());
                }
                WsMessage::Close(_) => break,
                WsMessage::Text(_) => {}
            }
        }
        let _ = tokio::io::AsyncWriteExt::shutdown(&mut local_write).await;
    };
    tokio::spawn(async move {
        tokio::select! {
            () = writer => {}
            () = reader => {}
        }
    });
    yamux_side
}

fn heartbeat_delay() -> Duration {
    use rand::RngExt as _;
    let mut rng = rand::rng();
    let jitter = rng.random_range(0..=HEARTBEAT_JITTER_SECS);
    HEARTBEAT_BASE + Duration::from_secs(jitter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_tokens_are_case_insensitive_and_need_one() {
        assert_eq!(bearer_token("Bearer abc"), Some("abc"));
        assert_eq!(bearer_token("bearer abc"), Some("abc"));
        assert_eq!(bearer_token("Basic abc"), None);
        assert_eq!(bearer_token("Bearer "), None);
        assert_eq!(bearer_token("abc"), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn drive_server_services_outbound_during_an_inbound_stream_flood() {
        let (client_io, server_io) = tokio::io::duplex(256 * 1024);
        let client =
            yamux::Connection::new(client_io.compat(), yamux_config(64), yamux::Mode::Client);
        let server =
            yamux::Connection::new(server_io.compat(), yamux_config(64), yamux::Mode::Server);
        let (open_tx, open_rx) = mpsc::channel(8);
        let server_task = tokio::spawn(drive_server(server, open_rx));
        let (flood_tx, mut flood_rx) = mpsc::unbounded_channel::<()>();
        let client_task = tokio::spawn(async move {
            let mut client = client;
            let mut opened = 0_usize;
            let mut notified = false;
            let _ = std::future::poll_fn(|cx| -> std::task::Poll<()> {
                let mut opened_this_poll = 0_usize;
                loop {
                    let mut progressed = false;
                    loop {
                        match client.poll_next_inbound(cx) {
                            std::task::Poll::Ready(Some(Ok(stream))) => {
                                drop(stream);
                                progressed = true;
                            }
                            std::task::Poll::Ready(Some(Err(_))) | std::task::Poll::Ready(None) => {
                                return std::task::Poll::Ready(());
                            }
                            std::task::Poll::Pending => break,
                        }
                    }
                    match client.poll_new_outbound(cx) {
                        std::task::Poll::Ready(Ok(stream)) => {
                            drop(stream);
                            opened += 1;
                            opened_this_poll += 1;
                            if !notified && opened >= 16 {
                                notified = true;
                                let _ = flood_tx.send(());
                            }
                            progressed = true;
                        }
                        std::task::Poll::Ready(Err(_)) => {
                            return std::task::Poll::Ready(());
                        }
                        std::task::Poll::Pending => {}
                    }
                    if !progressed {
                        return std::task::Poll::Pending;
                    }
                    if opened_this_poll >= 32 {
                        cx.waker().wake_by_ref();
                        return std::task::Poll::Pending;
                    }
                }
            })
            .await;
        });
        tokio::time::timeout(Duration::from_secs(5), flood_rx.recv())
            .await
            .expect("the inbound flood starts")
            .expect("the flood signal arrives");
        for _ in 0..16 {
            let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
            open_tx
                .try_send(registry::OpenRequest { reply: reply_tx })
                .expect("the open queue has room");
            let result = tokio::time::timeout(Duration::from_secs(5), reply_rx)
                .await
                .expect("outbound is serviced during the inbound flood")
                .expect("the reply channel stays open");
            assert!(result.is_ok(), "the outbound stream opens: {result:?}");
        }
        assert!(
            !client_task.is_finished(),
            "the inbound flood is still active while outbound succeeds"
        );
        client_task.abort();
        server_task.abort();
    }
}
