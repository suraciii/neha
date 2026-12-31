//! The server and client endpoints around iroh 1.7.
//!
//! Both sides build their endpoint through [`endpoint_builder`]: the minimal
//! iroh preset, no address lookup (no n0 DNS or pkarr), explicit socket binds,
//! relay protocol v3, strict X25519MLKEM768 key exchange, bounded QUIC
//! windows, and no default relay. [`P2pServer`] serves the three Neha ALPNs
//! through an iroh router:
//!
//! * [`ALPN_PAIR`] calls the caller's [`PairHandler`] with
//!   one bounded request frame; no handler, a rejection, or an oversized
//!   response closes the connection with 403;
//! * [`ALPN_HTTP`] and [`ALPN_COMPUTER`] each serve their own axum router
//!   over HTTP/1.1 with WebSocket upgrades, so computer traffic can be
//!   narrowed to the routes it needs while ordinary peer HTTP keeps the full
//!   router. The [`AdmissionGate`] receives the negotiated ALPN and lets the
//!   caller admit computer traffic separately from ordinary peer HTTP traffic;
//! * [`ConnectionRegistry`] remembers weak handles for every inbound
//!   connection so [`P2pServer::kick`] closes one peer's connections with 403
//!   without restarting the endpoint.
//!
//! [`P2pClient`] dials peers and caches one iroh connection per (endpoint,
//! ALPN), opening a new bi-stream per local HTTP connection. A stale cached
//! connection is evicted and redialed once.

use std::{
    collections::HashMap,
    fmt,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::Router;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMode, RelayProtocolVersion, TransportAddr,
    endpoint::{
        AfterHandshakeOutcome, BindOpts, Connection, EndpointHooks, QuicTransportConfig,
        RecvStream, SendStream, Side, VarInt, WeakConnectionHandle, presets,
    },
    protocol::{AcceptError, ProtocolHandler, Router as IrohRouter},
    tls::CaTlsConfig,
};
use thiserror::Error;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use url::Url;

use crate::{
    ALPN_COMPUTER, ALPN_HTTP, ALPN_PAIR,
    bridge::{BiStream, serve_http1},
    codec::ConnectCodeV1,
    identity::P2pIdentity,
    tls::strict_pq_provider,
};

/// Largest `neha-pair/1` request or response frame.
pub const MAX_PAIR_FRAME_BYTES: usize = 16 * 1024;
/// How long a peer may take to open its pairing bi-stream and deliver the
/// request frame, counted once from the moment the connection is accepted.
pub const PAIR_FRAME_TIMEOUT: Duration = Duration::from_secs(15);
/// Pairing connections served at the same time. The next connection is
/// refused with 429 right after the handshake instead of queueing.
pub const MAX_PAIR_CONCURRENT: usize = 16;
/// How long a served pairing connection stays open for the peer to collect
/// its response and close on its own; after that the server closes it with
/// code 0 instead of waiting for the transport's idle timeout.
pub const PAIR_CLOSE_GRACE: Duration = Duration::from_secs(2);

/// Timing bounds for `neha-pair/1` connections served by [`P2pServer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairOptions {
    /// Deadline for opening the pairing bi-stream and delivering the request frame.
    pub frame_timeout: Duration,
    /// How long a served pairing connection stays open for the peer to collect
    /// its response before the server closes it with code 0.
    pub close_grace: Duration,
}

impl Default for PairOptions {
    fn default() -> Self {
        Self {
            frame_timeout: PAIR_FRAME_TIMEOUT,
            close_grace: PAIR_CLOSE_GRACE,
        }
    }
}

/// Endpoint-wide options shared by servers and clients.
///
/// The default is strict post-quantum key exchange, no relay (pure LAN) and
/// wildcard binds. Set `relays` to a self-hosted relay list, or
/// `loopback_only` for tests and local bridges.
#[derive(Clone)]
pub struct EndpointOptions {
    /// Relay entries. Empty selects `RelayMode::Disabled`.
    pub relays: Vec<iroh::RelayConfig>,
    /// Bind only `127.0.0.1` and `::1` instead of `0.0.0.0` and `::`.
    pub loopback_only: bool,
    /// A fixed UDP port for the IP transports, or `None` for an OS-chosen port.
    pub bind_port: Option<u16>,
    /// Restrict key exchange to X25519MLKEM768. Left enabled by default.
    pub strict_pq: bool,
    /// Custom CA pinning/roots for relay TLS.
    pub ca_tls_config: Option<CaTlsConfig>,
    /// Proxy URL to use for relay connections, computed by [`crate::proxy`].
    pub proxy_url: Option<Url>,
}

impl Default for EndpointOptions {
    fn default() -> Self {
        Self {
            relays: Vec::new(),
            loopback_only: false,
            bind_port: None,
            strict_pq: true,
            ca_tls_config: None,
            proxy_url: None,
        }
    }
}

impl EndpointOptions {
    /// Pure-loopback options for tests and local development.
    #[must_use]
    pub fn loopback() -> Self {
        Self {
            loopback_only: true,
            ..Self::default()
        }
    }
}

/// An endpoint or connection operation failed.
#[derive(Debug, Error)]
pub enum P2pError {
    /// An explicit bind address is invalid.
    #[error("invalid P2P bind address: {0}")]
    BindAddress(#[from] iroh::endpoint::InvalidSocketAddr),
    /// The endpoint could not bind its sockets.
    #[error("failed to bind the P2P endpoint: {0}")]
    Bind(#[from] iroh::endpoint::BindError),
    /// Dialing a remote endpoint failed.
    #[error("cannot connect to {remote}: {source}")]
    Connect {
        /// The peer that was dialed.
        remote: EndpointId,
        /// The underlying iroh connect error.
        #[source]
        source: iroh::endpoint::ConnectError,
    },
    /// Opening a bi-stream on an established connection failed.
    #[error("cannot open a P2P stream to {remote}: {source}")]
    OpenStream {
        /// The peer that was dialed.
        remote: EndpointId,
        /// The underlying connection error.
        #[source]
        source: iroh::endpoint::ConnectionError,
    },
    /// The server router or endpoint could not shut down cleanly.
    #[error("P2P router shutdown failed: {0}")]
    Shutdown(String),
}

/// Builds the common iroh endpoint configuration.
///
/// * `presets::Minimal` (no n0 relay, no n0 DNS publishing);
/// * `clear_address_lookup()` and `clear_ip_transports()`;
/// * relay protocol v3 only, with `RelayMode::Disabled` when no relays are
///   configured;
/// * 64 concurrent bi-streams, 16 uni-streams, 4 MiB stream window, 16 MiB
///   connection window, 30s idle timeout, 12s keep-alive;
/// * explicit loopback or wildcard UDP binds;
/// * X25519MLKEM768-only key exchange unless `strict_pq` is turned off;
/// * optional CA pinning and proxy URL.
pub fn endpoint_builder(
    identity: &P2pIdentity,
    options: &EndpointOptions,
) -> Result<iroh::endpoint::Builder, P2pError> {
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(identity.secret_key())
        .min_relay_protocol_version(RelayProtocolVersion::V3);
    if options.strict_pq {
        builder = builder.crypto_provider(strict_pq_provider());
    }
    if let Some(ca) = options.ca_tls_config.clone() {
        builder = builder.ca_tls_config(ca);
    }
    if let Some(proxy) = options.proxy_url.clone() {
        builder = builder.proxy_url(proxy);
    }

    let transport = QuicTransportConfig::builder()
        .keep_alive_interval(Duration::from_secs(12))
        .max_idle_timeout(Some(VarInt::from_u32(30_000).into()))
        .max_concurrent_bidi_streams(VarInt::from_u32(64))
        .max_concurrent_uni_streams(VarInt::from_u32(16))
        .stream_receive_window(VarInt::from_u32(4 * 1024 * 1024))
        .receive_window(VarInt::from_u32(16 * 1024 * 1024))
        .build();

    let mut reports = iroh::NetReportConfig::default();
    reports.captive_portal_check = false;

    let mut builder = builder
        .transport_config(transport)
        .net_report_config(reports)
        // No pkarr / n0 DNS publishing: Neha hands out hints inside its own
        // connect code and must never depend on iroh.link.
        .clear_address_lookup()
        // `Builder::empty` pre-adds wildcard UDP sockets; replace them with
        // explicit binds so tests and dual-stack policy are deterministic.
        .clear_ip_transports();

    builder = if options.relays.is_empty() {
        builder.relay_mode(RelayMode::Disabled)
    } else {
        builder.relay_mode(RelayMode::Custom(iroh::RelayMap::from_iter(
            options.relays.clone(),
        )))
    };

    let port = options.bind_port.unwrap_or(0);
    builder = if options.loopback_only {
        builder
            .bind_addr_with_opts(
                format!("127.0.0.1:{port}"),
                BindOpts::default().set_is_default_route(true),
            )?
            .bind_addr_with_opts(
                format!("[::1]:{port}"),
                BindOpts::default()
                    .set_is_required(false)
                    .set_is_default_route(false),
            )?
    } else {
        builder
            .bind_addr_with_opts(
                format!("0.0.0.0:{port}"),
                BindOpts::default().set_is_default_route(true),
            )?
            .bind_addr_with_opts(
                format!("[::]:{port}"),
                BindOpts::default()
                    .set_is_required(false)
                    .set_is_default_route(false),
            )?
    };
    Ok(builder)
}

/// Builds a relay entry for [`EndpointOptions::relays`].
///
/// `qad_port` must be set explicitly to use QUIC address discovery on a
/// non-default port (443 in production); passing `None` disables QUIC address
/// discovery for this relay entry.
#[must_use]
pub fn relay_entry(
    url: iroh::RelayUrl,
    qad_port: Option<u16>,
    auth_token: Option<String>,
) -> iroh::RelayConfig {
    let mut config = iroh::RelayConfig::new(url, qad_port.map(iroh_relay::RelayQuicConfig::new));
    if let Some(token) = auth_token {
        config = config.with_auth_token(token);
    }
    config
}

/// Converts a decoded connect code into the address handed to
/// [`P2pClient::dial`].
///
/// All hints become IP transports and the relay URL, when present, becomes a
/// relay transport. A malformed relay URL is skipped instead of panicking;
/// [`ConnectCodeV1::decode`] already validates it.
#[must_use]
pub fn remote_addr_from_code(code: &ConnectCodeV1) -> EndpointAddr {
    let mut addrs: Vec<TransportAddr> = code.hints.iter().copied().map(TransportAddr::Ip).collect();
    if let Some(url) = &code.relay_url
        && let Ok(relay) = url.parse::<iroh::RelayUrl>()
    {
        addrs.push(TransportAddr::Relay(relay));
    }
    EndpointAddr::from_parts(code.space_endpoint_id, addrs)
}

/// Tracks every accepted connection as a weak handle, keyed by remote id, so
/// revoking one peer closes all of its connections without touching the
/// endpoint. `after_handshake` sees both incoming and outgoing connections, so
/// only `Side::Server` connections are recorded.
#[derive(Clone, Default)]
pub struct ConnectionRegistry {
    by_peer: Arc<Mutex<HashMap<EndpointId, Vec<WeakConnectionHandle>>>>,
}

impl fmt::Debug for ConnectionRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionRegistry")
            .field("peers", &self.lock().len())
            .finish()
    }
}

impl ConnectionRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<EndpointId, Vec<WeakConnectionHandle>>> {
        self.by_peer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn record(&self, conn: &Connection) {
        if conn.side() != Side::Server {
            return;
        }
        let mut map = self.lock();
        map.retain(|_, handles| {
            handles.retain(|handle| handle.upgrade().is_some());
            !handles.is_empty()
        });
        map.entry(conn.remote_id())
            .or_default()
            .push(conn.weak_handle());
    }

    /// Number of still-open connections for `peer`.
    #[must_use]
    pub fn active_for(&self, peer: EndpointId) -> usize {
        self.lock()
            .get(&peer)
            .map(|handles| {
                handles
                    .iter()
                    .filter(|handle| handle.upgrade().is_some())
                    .count()
            })
            .unwrap_or(0)
    }

    /// Closes every open connection of `peer` with an application close code.
    /// Returns how many live connections were closed.
    pub fn kick(&self, peer: EndpointId, code: u32, reason: &[u8]) -> usize {
        let handles = self.lock().remove(&peer).unwrap_or_default();
        let mut closed = 0;
        for handle in handles {
            if let Some(conn) = handle.upgrade() {
                conn.close(VarInt::from_u32(code), reason);
                closed += 1;
            }
        }
        closed
    }
}

impl EndpointHooks for ConnectionRegistry {
    async fn after_handshake(&self, conn: &Connection) -> AfterHandshakeOutcome {
        self.record(conn);
        AfterHandshakeOutcome::Accept
    }
}

/// Dynamic per-connection admission.
///
/// The closure runs after the handshake and before any protocol handler, and
/// receives the negotiated ALPN plus the remote endpoint id. Rejecting closes
/// the connection with application code 403. In Neha the closure reads the
/// pairing window or the Space's `p2p_peers` snapshot, distinguishing
/// `neha-http/1` from `neha-computer/1` by ALPN.
type AdmissionCheck = Arc<dyn Fn(&[u8], EndpointId) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct AdmissionGate {
    check: AdmissionCheck,
}

impl fmt::Debug for AdmissionGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AdmissionGate")
    }
}

impl AdmissionGate {
    /// Builds a gate from a synchronous admission check.
    pub fn new(check: impl Fn(&[u8], EndpointId) -> bool + Send + Sync + 'static) -> Self {
        Self {
            check: Arc::new(check),
        }
    }

    /// A gate that admits every connection.
    #[must_use]
    pub fn allow_all() -> Self {
        Self::new(|_, _| true)
    }

    /// Evaluates the gate for one ALPN and peer.
    #[must_use]
    pub fn allows(&self, alpn: &[u8], peer: EndpointId) -> bool {
        (self.check)(alpn, peer)
    }
}

impl EndpointHooks for AdmissionGate {
    async fn after_handshake(&self, conn: &Connection) -> AfterHandshakeOutcome {
        if conn.side() != Side::Server {
            return AfterHandshakeOutcome::Accept;
        }
        if self.allows(conn.alpn(), conn.remote_id()) {
            AfterHandshakeOutcome::Accept
        } else {
            AfterHandshakeOutcome::Reject {
                error_code: VarInt::from_u32(403),
                reason: b"connection not allowed".to_vec(),
            }
        }
    }
}

/// Future returned by a [`PairHandler`].
pub type PairFuture = Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'static>>;

/// Handles one `neha-pair/1` request frame and returns the response frame.
pub type PairHandler = Arc<dyn Fn(EndpointId, Vec<u8>) -> PairFuture + Send + Sync + 'static>;

/// Wraps an async function as a [`PairHandler`].
pub fn pair_handler<F, Fut>(handler: F) -> PairHandler
where
    F: Fn(EndpointId, Vec<u8>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<u8>, String>> + Send + 'static,
{
    Arc::new(move |peer, frame| Box::pin(handler(peer, frame)))
}

/// `neha-pair/1`: one bi-stream, one bounded request frame.
#[derive(Clone)]
struct PairProtocol {
    handler: Option<PairHandler>,
    /// One permit per served connection, held until that connection ends.
    slots: Arc<Semaphore>,
    /// Deadline for opening the stream and delivering the frame.
    frame_timeout: Duration,
    /// Grace window before closing a served pairing connection with code 0.
    close_grace: Duration,
}

impl fmt::Debug for PairProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairProtocol")
            .field("enabled", &self.handler.is_some())
            .field("in_flight", &self.in_flight())
            .finish()
    }
}

impl PairProtocol {
    fn new(handler: Option<PairHandler>, options: PairOptions) -> Self {
        Self {
            handler,
            slots: Arc::new(Semaphore::new(MAX_PAIR_CONCURRENT)),
            frame_timeout: options.frame_timeout,
            close_grace: options.close_grace,
        }
    }

    /// Pairing connections currently holding a slot.
    fn in_flight(&self) -> usize {
        MAX_PAIR_CONCURRENT.saturating_sub(self.slots.available_permits())
    }
}

impl ProtocolHandler for PairProtocol {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let Some(handler) = self.handler.clone() else {
            conn.close(VarInt::from_u32(403), b"pairing is not enabled");
            return Ok(());
        };
        // The slot is held until this connection ends, so an idle or slow peer
        // cannot free it for the next attempt.
        let Ok(_slot) = self.slots.clone().try_acquire_owned() else {
            conn.close(
                VarInt::from_u32(429),
                b"too many concurrent pairing attempts",
            );
            return Ok(());
        };
        // Opening the stream and delivering the frame share one deadline, so
        // a single `frame_timeout` bounds the whole attempt.
        let deadline = tokio::time::Instant::now() + self.frame_timeout;
        let (mut send, mut recv) = match tokio::time::timeout_at(deadline, conn.accept_bi()).await {
            Ok(Ok(streams)) => streams,
            Ok(Err(_)) => return Ok(()),
            Err(_) => {
                conn.close(VarInt::from_u32(408), b"pair stream timed out");
                return Ok(());
            }
        };
        let frame =
            match tokio::time::timeout_at(deadline, recv.read_to_end(MAX_PAIR_FRAME_BYTES)).await {
                Ok(Ok(frame)) => frame,
                Ok(Err(error)) => {
                    conn.close(VarInt::from_u32(400), b"pair frame is too large or reset");
                    return Err(AcceptError::from_err(error));
                }
                Err(_) => {
                    conn.close(VarInt::from_u32(408), b"pair frame timed out");
                    return Ok(());
                }
            };
        let response = match handler(conn.remote_id(), frame).await {
            Ok(response) if response.len() <= MAX_PAIR_FRAME_BYTES => response,
            Ok(_) => {
                conn.close(VarInt::from_u32(403), b"pair response is too large");
                return Ok(());
            }
            Err(_) => {
                tracing::debug!(
                    peer = %conn.remote_id().fmt_short(),
                    "pairing request rejected"
                );
                conn.close(VarInt::from_u32(403), b"pairing rejected");
                return Ok(());
            }
        };
        if let Err(error) = send.write_all(&response).await {
            conn.close(VarInt::from_u32(400), b"pair response could not be sent");
            return Err(AcceptError::from_err(error));
        }
        send.finish().map_err(AcceptError::from_err)?;
        // Closing right after `finish` could discard a response the peer has
        // not read yet, so let the peer close first. Once the grace is over
        // the connection is released instead of idling until the peer or the
        // transport gives up.
        if tokio::time::timeout(self.close_grace, conn.closed())
            .await
            .is_err()
        {
            conn.close(VarInt::from_u32(0), b"pair complete");
        }
        Ok(())
    }
}

/// `neha-http/1` and `neha-computer/1`: each accepted bi-stream is one
/// HTTP/1.1 connection served by the application router.
#[derive(Clone)]
struct HttpProtocol {
    app: Router,
}

impl fmt::Debug for HttpProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HttpProtocol")
    }
}

impl ProtocolHandler for HttpProtocol {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        while let Ok((send, recv)) = conn.accept_bi().await {
            let app = self.app.clone();
            let peer = conn.remote_id();
            tokio::spawn(async move {
                if let Err(error) = serve_http1(app, BiStream::new(send, recv), peer).await {
                    tracing::debug!(%error, "P2P HTTP stream ended");
                }
            });
        }
        Ok(())
    }
}

/// Running server-side endpoint plus protocol router.
pub struct P2pServer {
    endpoint: Endpoint,
    router: IrohRouter,
    registry: ConnectionRegistry,
    admission: AdmissionGate,
    pair: PairProtocol,
}

impl P2pServer {
    /// Binds the endpoint, installs admission/registry hooks, and serves the
    /// three ALPNs through an iroh router, `app` for both HTTP ALPNs.
    ///
    /// `app` serves both `neha-http/1` and `neha-computer/1`. `admission`
    /// receives the negotiated ALPN so the caller can admit computer traffic
    /// separately. When `pair_handler` is `None`, `neha-pair/1` connections are
    /// rejected with 403 right after the handshake; a handler that returns
    /// `Err` closes its connection with 403 as well.
    /// Use [`Self::start_routed`] to give computer traffic its own router.
    pub async fn start(
        identity: &P2pIdentity,
        options: EndpointOptions,
        app: Router,
        admission: AdmissionGate,
        pair_handler: Option<PairHandler>,
    ) -> Result<Self, P2pError> {
        Self::start_routed(identity, options, app.clone(), app, admission, pair_handler).await
    }

    /// Like [`Self::start`], with explicit `neha-pair/1` timing bounds.
    pub async fn start_with_pair_options(
        identity: &P2pIdentity,
        options: EndpointOptions,
        app: Router,
        admission: AdmissionGate,
        pair_handler: Option<PairHandler>,
        pair_options: PairOptions,
    ) -> Result<Self, P2pError> {
        Self::start_routed_with_pair_options(
            identity,
            options,
            app.clone(),
            app,
            admission,
            pair_handler,
            pair_options,
        )
        .await
    }

    /// Binds the endpoint, installs admission/registry hooks, and serves the
    /// three ALPNs through an iroh router, each HTTP ALPN from its own router.
    ///
    /// `http_app` serves `neha-http/1` and `computer_app` serves
    /// `neha-computer/1`, so computer traffic can be narrowed to the routes it
    /// needs while ordinary peer HTTP keeps the full router. `admission`
    /// receives the negotiated ALPN so the caller can admit computer traffic
    /// separately. When `pair_handler` is `None`, `neha-pair/1` connections are
    /// rejected with 403 right after the handshake; a handler that returns
    /// `Err` closes its connection with 403 as well. A pairing connection
    /// beyond the first [`MAX_PAIR_CONCURRENT`] is refused with 429.
    pub async fn start_routed(
        identity: &P2pIdentity,
        options: EndpointOptions,
        http_app: Router,
        computer_app: Router,
        admission: AdmissionGate,
        pair_handler: Option<PairHandler>,
    ) -> Result<Self, P2pError> {
        Self::start_routed_with_pair_options(
            identity,
            options,
            http_app,
            computer_app,
            admission,
            pair_handler,
            PairOptions::default(),
        )
        .await
    }

    /// Like [`Self::start_routed`], with explicit `neha-pair/1` timing bounds.
    pub async fn start_routed_with_pair_options(
        identity: &P2pIdentity,
        options: EndpointOptions,
        http_app: Router,
        computer_app: Router,
        admission: AdmissionGate,
        pair_handler: Option<PairHandler>,
        pair_options: PairOptions,
    ) -> Result<Self, P2pError> {
        let registry = ConnectionRegistry::new();
        let pair_available = pair_handler.is_some();
        let user_admission = admission.clone();
        let effective_admission = AdmissionGate::new(move |alpn, peer| {
            if alpn == ALPN_PAIR && !pair_available {
                return false;
            }
            user_admission.allows(alpn, peer)
        });
        let endpoint = endpoint_builder(identity, &options)?
            .hooks(effective_admission)
            .hooks(registry.clone())
            .bind()
            .await?;
        let pair = PairProtocol::new(pair_handler, pair_options);
        let router = IrohRouter::builder(endpoint.clone())
            .accept(ALPN_PAIR, pair.clone())
            .accept(ALPN_HTTP, HttpProtocol { app: http_app })
            .accept(ALPN_COMPUTER, HttpProtocol { app: computer_app })
            .spawn();
        Ok(Self {
            endpoint,
            router,
            registry,
            admission,
            pair,
        })
    }

    /// The underlying iroh endpoint.
    #[must_use]
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// The server's endpoint id.
    #[must_use]
    pub fn id(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// The endpoint's current address (unfiltered hints plus relay URLs).
    ///
    /// Pass this through [`crate::hints::filter_hints`] before encoding hints
    /// into a connect code.
    #[must_use]
    pub fn addr(&self) -> EndpointAddr {
        self.endpoint.addr()
    }

    /// The connection registry shared with the endpoint hooks.
    #[must_use]
    pub fn registry(&self) -> &ConnectionRegistry {
        &self.registry
    }

    /// The admission gate installed on the endpoint.
    #[must_use]
    pub fn admission(&self) -> &AdmissionGate {
        &self.admission
    }

    /// Whether a pairing handler was configured.
    #[must_use]
    pub fn pair_available(&self) -> bool {
        self.pair.handler.is_some()
    }

    /// Pairing connections currently being served, at most
    /// [`MAX_PAIR_CONCURRENT`].
    #[must_use]
    pub fn pair_in_flight(&self) -> usize {
        self.pair.in_flight()
    }

    /// Closes every active connection of one peer with application code 403.
    ///
    /// Callers must also update their admission state so the peer cannot
    /// reconnect.
    pub fn kick(&self, peer: EndpointId) -> usize {
        self.registry.kick(peer, 403, b"revoked")
    }

    /// Shuts down the router, all protocol handlers, and the endpoint.
    pub async fn shutdown(self) -> Result<(), P2pError> {
        self.router
            .shutdown()
            .await
            .map_err(|error| P2pError::Shutdown(error.to_string()))
    }
}

type ConnectionKey = (EndpointId, Vec<u8>);

/// Dialing endpoint used by the CLI, Remote Local Computer, and local bridge.
pub struct P2pClient {
    endpoint: Endpoint,
    connections: AsyncMutex<HashMap<ConnectionKey, Connection>>,
    dial_locks: AsyncMutex<HashMap<ConnectionKey, Arc<AsyncMutex<()>>>>,
}

impl P2pClient {
    /// Binds a client endpoint with the same policy as the server side.
    pub async fn start(identity: &P2pIdentity, options: EndpointOptions) -> Result<Self, P2pError> {
        let endpoint = endpoint_builder(identity, &options)?.bind().await?;
        Ok(Self {
            endpoint,
            connections: AsyncMutex::new(HashMap::new()),
            dial_locks: AsyncMutex::new(HashMap::new()),
        })
    }

    /// The underlying iroh endpoint.
    #[must_use]
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// The client's endpoint id.
    #[must_use]
    pub fn id(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// The endpoint's current address (unfiltered hints plus relay URLs).
    #[must_use]
    pub fn addr(&self) -> EndpointAddr {
        self.endpoint.addr()
    }

    /// Returns the cached connection for `(remote, alpn)`, dialing a new one
    /// when absent or already closed.
    pub async fn dial(&self, remote: EndpointAddr, alpn: &[u8]) -> Result<Connection, P2pError> {
        self.connection_for(&remote, alpn).await
    }

    /// Opens one bi-stream on the cached `(remote, alpn)` connection.
    ///
    /// A failure on a stale cached connection evicts it and retries once with
    /// a fresh connection; a failure on the fresh connection is returned.
    pub async fn open_bi(
        &self,
        remote: EndpointAddr,
        alpn: &[u8],
    ) -> Result<(SendStream, RecvStream), P2pError> {
        let mut retried = false;
        loop {
            let conn = self.connection_for(&remote, alpn).await?;
            match conn.open_bi().await {
                Ok(halves) => return Ok(halves),
                Err(source) if !retried => {
                    retried = true;
                    let key: ConnectionKey = (remote.id, alpn.to_vec());
                    let mut cache = self.connections.lock().await;
                    if cache
                        .get(&key)
                        .is_some_and(|cached| cached.stable_id() == conn.stable_id())
                    {
                        cache.remove(&key);
                    }
                    drop(cache);
                    tracing::debug!(
                        peer = %remote.id.fmt_short(),
                        %source,
                        "retrying a P2P stream after a stale connection"
                    );
                }
                Err(source) => {
                    return Err(P2pError::OpenStream {
                        remote: remote.id,
                        source,
                    });
                }
            }
        }
    }

    async fn connection_for(
        &self,
        remote: &EndpointAddr,
        alpn: &[u8],
    ) -> Result<Connection, P2pError> {
        let key: ConnectionKey = (remote.id, alpn.to_vec());
        let lock = {
            let mut locks = self.dial_locks.lock().await;
            Arc::clone(
                locks
                    .entry(key.clone())
                    .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
            )
        };
        let _guard = lock.lock().await;
        {
            let mut cache = self.connections.lock().await;
            if let Some(conn) = cache.get(&key) {
                if conn.close_reason().is_none() {
                    return Ok(conn.clone());
                }
                cache.remove(&key);
            }
        }
        let conn = self
            .endpoint
            .connect(remote.clone(), alpn)
            .await
            .map_err(|source| P2pError::Connect {
                remote: remote.id,
                source,
            })?;
        self.connections.lock().await.insert(key, conn.clone());
        Ok(conn)
    }

    /// Closes the endpoint and drops every cached connection.
    pub async fn close(&self) {
        self.endpoint.close().await;
        self.connections.lock().await.clear();
        self.dial_locks.lock().await.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::endpoint::ConnectionError;

    /// Short enough to keep the test quick; production uses
    /// [`PAIR_FRAME_TIMEOUT`].
    const FRAME_TIMEOUT: Duration = Duration::from_millis(500);

    /// A loopback server that accepts only `neha-pair/1` with a short frame
    /// deadline, and a client endpoint dialing it.
    struct PairFixture {
        router: IrohRouter,
        client: Endpoint,
        server_addr: EndpointAddr,
    }

    impl PairFixture {
        async fn start() -> Self {
            let options = EndpointOptions::loopback();
            let endpoint = endpoint_builder(&P2pIdentity::from_bytes([3_u8; 32]), &options)
                .unwrap()
                .bind()
                .await
                .unwrap();
            let server_addr = endpoint.addr();
            let router = IrohRouter::builder(endpoint)
                .accept(
                    ALPN_PAIR,
                    PairProtocol {
                        handler: Some(pair_handler(|_, _| async { Ok(vec![]) })),
                        slots: Arc::new(Semaphore::new(MAX_PAIR_CONCURRENT)),
                        frame_timeout: FRAME_TIMEOUT,
                        close_grace: PAIR_CLOSE_GRACE,
                    },
                )
                .spawn();
            let client = endpoint_builder(&P2pIdentity::from_bytes([4_u8; 32]), &options)
                .unwrap()
                .bind()
                .await
                .unwrap();
            Self {
                router,
                client,
                server_addr,
            }
        }

        async fn connect(&self) -> Connection {
            self.client
                .connect(self.server_addr.clone(), ALPN_PAIR)
                .await
                .unwrap()
        }
    }

    async fn expect_closed_408(conn: &Connection) {
        let error = tokio::time::timeout(Duration::from_secs(5), conn.closed())
            .await
            .expect("the pairing connection was never closed");
        match error {
            ConnectionError::ApplicationClosed(close) if close.error_code.into_inner() == 408 => {}
            other => panic!("expected an application close with 408, got {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_pair_connection_that_never_delivers_a_frame_is_closed_with_408() {
        let fx = PairFixture::start().await;

        // No stream at all.
        let conn = fx.connect().await;
        expect_closed_408(&conn).await;

        // A stream that opens but never finishes its frame shares the same
        // deadline instead of starting a second one.
        let conn = fx.connect().await;
        let (mut send, _recv) = conn.open_bi().await.unwrap();
        send.write_all(b"{").await.unwrap();
        expect_closed_408(&conn).await;

        fx.router.shutdown().await.unwrap();
    }
}
