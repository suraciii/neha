//! HTTP/1.1 + WebSocket bridging between the local loopback listener and an
//! iroh bidirectional stream.
//!
//! Server side: each accepted `neha-http/1` (or `neha-computer/1`) bi-stream is
//! one HTTP/1.1 connection. [`serve_http1`] wraps the stream in [`BiStream`],
//! runs hyper with upgrades enabled, inserts a synthetic non-loopback
//! `ConnectInfo` and the [`PeerTransport`] marker, and hands the request to the
//! application's axum router.
//!
//! Client side: [`LocalBridge`] listens on `127.0.0.1`, validates every request
//! head against [`BridgeGate`] (exact `Host`, same-origin `Origin`/`Referer`
//! and the constant-time `_neha_bridge_gate` cookie), strips the gate cookie,
//! rewrites `Host`/`Origin`/`Referer` to the canonical peer origin, and pipes
//! the raw HTTP/1.1 bytes through a reused iroh connection. Ordinary requests
//! ask the peer to close after one response, so a browser never reuses a local
//! connection whose later request would bypass the gate; WebSocket upgrades
//! pass through untouched and remain a bidirectional tunnel. The first
//! response head on each tunnel rewrites an absolute `Location` that points at
//! the canonical peer origin back to the local peer URL.

use std::{
    fmt, io,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use axum::{Router, extract::ConnectInfo};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hyper_util::rt::TokioIo;
use iroh::{
    EndpointAddr, EndpointId,
    endpoint::{RecvStream, SendStream},
};
use rand::RngExt as _;
use subtle::ConstantTimeEq as _;
use thiserror::Error;
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::watch,
    task::{JoinHandle, JoinSet},
};
use tower::ServiceExt as _;

use crate::{ALPN_HTTP, server::P2pClient};

/// The name of the per-bridge capability cookie.
pub const BRIDGE_GATE_COOKIE: &str = "_neha_bridge_gate";

/// Largest request head the local bridge accepts (32 KiB).
pub const MAX_REQUEST_HEAD_BYTES: usize = 32 * 1024;
/// Largest response head the local bridge inspects before giving up rewriting.
pub const MAX_RESPONSE_HEAD_BYTES: usize = 64 * 1024;
/// The local bridge must receive a complete request head within this time.
pub const REQUEST_HEAD_TIMEOUT: Duration = Duration::from_secs(10);
/// Time allowed for the peer to answer a WebSocket upgrade request.
const UPGRADE_RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);

/// Inserted into every request forwarded from a remote peer, so local-only
/// endpoints can reject it. Re-exported from `neha_net::peer` so the Space can
/// check the marker without depending on iroh.
pub use neha_net::peer::PeerTransport;

/// One iroh bi-stream viewed as a single `AsyncRead + AsyncWrite` object.
///
/// `iroh::endpoint::SendStream` implements `tokio::io::AsyncWrite` and
/// `RecvStream` implements `tokio::io::AsyncRead`; pairing them is all
/// hyper/TokioIo needs.
pub struct BiStream {
    send: SendStream,
    recv: RecvStream,
}

impl BiStream {
    /// Pairs the two halves of one accepted or opened bi-stream.
    pub fn new(send: SendStream, recv: RecvStream) -> Self {
        Self { send, recv }
    }

    /// Splits the stream back into its halves.
    pub fn into_split(self) -> (SendStream, RecvStream) {
        (self.send, self.recv)
    }
}

impl AsyncRead for BiStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        AsyncRead::poll_read(Pin::new(&mut self.recv), cx, buf)
    }
}

impl AsyncWrite for BiStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.send), cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(Pin::new(&mut self.send), cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_shutdown(Pin::new(&mut self.send), cx)
    }
}

/// Serves one `neha-http/1` stream as one HTTP/1.1 connection to the axum
/// router. `with_upgrades()` is required for WebSocket routes.
pub async fn serve_http1(
    router: Router,
    stream: BiStream,
    peer: EndpointId,
) -> Result<(), hyper::Error> {
    let service =
        hyper::service::service_fn(move |request: axum::http::Request<hyper::body::Incoming>| {
            let router = router.clone();
            async move {
                let (mut parts, body) = request.into_parts();
                // Remote peers are never loopback. A synthetic unspecified
                // address keeps `ConnectInfo` extractors honest and lets
                // handlers reject local-only routes with 403.
                parts
                    .extensions
                    .insert(ConnectInfo(SocketAddr::from(([0, 0, 0, 0], 0))));
                parts
                    .extensions
                    .insert(PeerTransport::new(*peer.as_bytes()));
                let request = axum::http::Request::from_parts(parts, axum::body::Body::new(body));
                let response = router
                    .oneshot(request)
                    .await
                    .unwrap_or_else(|never| match never {});
                Ok::<_, std::convert::Infallible>(response)
            }
        });
    hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await
}

/// What the local bridge accepts from a browser.
#[derive(Clone)]
pub struct BridgeGate {
    /// Exact `Host` the local listener is reached under, for example
    /// `neha-peer-<slug16>.localhost:54321`.
    pub expected_host: String,
    /// Canonical peer origin the remote router expects, for example
    /// `https://<slug16>.p2p.neha.invalid`.
    pub peer_origin: String,
    /// 256-bit in-memory capability generated at bridge start (never on disk).
    pub gate_secret: String,
}

impl fmt::Debug for BridgeGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BridgeGate")
            .field("expected_host", &self.expected_host)
            .field("peer_origin", &self.peer_origin)
            .field("gate_secret", &"<redacted>")
            .finish()
    }
}

impl BridgeGate {
    /// Derives the gate for one peer and local listener port.
    #[must_use]
    pub fn for_space(slug16: &str, local_port: u16, gate_secret: impl Into<String>) -> Self {
        Self {
            expected_host: format!("neha-peer-{slug16}.localhost:{local_port}"),
            peer_origin: format!("https://{slug16}.p2p.neha.invalid"),
            gate_secret: gate_secret.into(),
        }
    }

    /// The local browser origin, `http://<expected_host>`.
    #[must_use]
    pub fn local_origin(&self) -> String {
        format!("http://{}", self.expected_host)
    }

    /// The canonical peer host, without its `https://` scheme.
    #[must_use]
    pub fn peer_host(&self) -> &str {
        self.peer_origin
            .strip_prefix("https://")
            .or_else(|| self.peer_origin.strip_prefix("http://"))
            .unwrap_or(&self.peer_origin)
            .trim_end_matches('/')
    }
}

/// A local request head was rejected by the bridge gate.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum BridgeReject {
    /// The head exceeds [`MAX_REQUEST_HEAD_BYTES`].
    #[error("request head exceeds the bridge limit")]
    HeadTooLarge,
    /// The head is not valid UTF-8.
    #[error("request head is not valid UTF-8")]
    NonUtf8Head,
    /// The head does not end with a blank line.
    #[error("incomplete request head")]
    IncompleteHead,
    /// The request line is not `METHOD /path HTTP/1.1`.
    #[error("malformed request line")]
    MalformedRequestLine,
    /// The request uses an HTTP version other than 1.1.
    #[error("unsupported HTTP version")]
    UnsupportedHttpVersion,
    /// A header line is malformed, duplicated where it must be unique, or
    /// carries a control character.
    #[error("malformed header")]
    MalformedHeader,
    /// The request has no `Host` header.
    #[error("missing Host header")]
    MissingHost,
    /// The `Host` header does not name the bridge listener.
    #[error("Host does not match the bridge")]
    HostMismatch,
    /// The `Origin` header is not the local bridge origin.
    #[error("cross-origin request rejected")]
    CrossOrigin,
    /// The `Referer` header is not under the local bridge origin.
    #[error("cross-origin referer rejected")]
    CrossOriginReferer,
    /// The `_neha_bridge_gate` cookie is missing or does not match.
    #[error("missing or invalid bridge gate cookie")]
    InvalidGateCookie,
}

/// Errors starting the local bridge.
#[derive(Debug, Error)]
pub enum BridgeError {
    /// The loopback listener could not bind.
    #[error("cannot bind the local bridge listener: {0}")]
    Bind(#[source] io::Error),
    /// An explicitly supplied gate secret was empty.
    #[error("the local bridge gate secret must not be empty")]
    EmptyGateSecret,
    /// A local socket or tunnel read/write failed.
    #[error("local bridge I/O failed: {0}")]
    Io(#[from] io::Error),
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Returns the part of a URL after `origin` when `value` is the same origin or
/// a path/query/fragment below it.
fn same_origin_rest<'a>(value: &'a str, origin: &str) -> Option<&'a str> {
    let prefix = value.get(..origin.len())?;
    if !prefix.eq_ignore_ascii_case(origin) {
        return None;
    }
    let rest = &value[origin.len()..];
    if rest.is_empty() || rest.starts_with('/') || rest.starts_with('?') || rest.starts_with('#') {
        Some(rest)
    } else {
        None
    }
}

/// Validates the local request head and rewrites it for the peer origin.
///
/// Rules:
/// * exactly one `Host`, equal to [`BridgeGate::expected_host`];
/// * at most one `Origin`; if present it must equal the local bridge origin;
/// * any `Referer` must be the local origin or below it;
/// * at least one `_neha_bridge_gate` cookie must match the 256-bit secret in
///   constant time (`Origin` is absent on non-browser clients, so the cookie
///   is the capability that gates the tunnel);
/// * the request line must be origin-form `METHOD /... HTTP/1.1`.
///
/// On success every gate cookie is stripped, `Host`/`Origin`/`Referer` are
/// rewritten to [`BridgeGate::peer_origin`], and the head is returned with
/// lowercase header names.
pub fn check_and_rewrite_request_head(
    head: &[u8],
    gate: &BridgeGate,
) -> Result<Vec<u8>, BridgeReject> {
    check_and_rewrite_request_head_with_kind(head, gate).map(|(head, _)| head)
}

/// Validates and rewrites a request head, reporting whether it is an accepted
/// WebSocket upgrade (and therefore may become a raw bidirectional tunnel).
fn check_and_rewrite_request_head_with_kind(
    head: &[u8],
    gate: &BridgeGate,
) -> Result<(Vec<u8>, bool), BridgeReject> {
    if head.len() > MAX_REQUEST_HEAD_BYTES {
        return Err(BridgeReject::HeadTooLarge);
    }
    let text = std::str::from_utf8(head).map_err(|_| BridgeReject::NonUtf8Head)?;
    let Some(body) = text.strip_suffix("\r\n\r\n") else {
        return Err(BridgeReject::IncompleteHead);
    };
    let mut lines = body.split("\r\n");
    let request_line = lines.next().ok_or(BridgeReject::IncompleteHead)?;
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(BridgeReject::MalformedRequestLine);
    };
    if method.is_empty()
        || target.is_empty()
        || !method.bytes().all(is_token_byte)
        || !target.starts_with('/')
    {
        return Err(BridgeReject::MalformedRequestLine);
    }
    if version != "HTTP/1.1" {
        return Err(BridgeReject::UnsupportedHttpVersion);
    }

    let local_origin = gate.local_origin();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut host_seen = false;
    let mut origin_seen = false;
    let mut gate_cookie_matches = false;
    let mut connection: Option<String> = None;
    let mut upgrade: Option<String> = None;
    let mut websocket_key = false;
    let mut websocket_version = false;
    for line in lines {
        if line.is_empty() || line.contains(['\r', '\n', '\0']) {
            return Err(BridgeReject::MalformedHeader);
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(BridgeReject::MalformedHeader);
        };
        let name = name.trim();
        if name.is_empty() || !name.bytes().all(is_token_byte) {
            return Err(BridgeReject::MalformedHeader);
        }
        let name = name.to_ascii_lowercase();
        let value = value.trim();
        match name.as_str() {
            "host" => {
                if host_seen {
                    return Err(BridgeReject::MalformedHeader);
                }
                if !value.eq_ignore_ascii_case(&gate.expected_host) {
                    return Err(BridgeReject::HostMismatch);
                }
                host_seen = true;
            }
            "origin" => {
                if origin_seen {
                    return Err(BridgeReject::MalformedHeader);
                }
                if !value.eq_ignore_ascii_case(&local_origin) {
                    return Err(BridgeReject::CrossOrigin);
                }
                origin_seen = true;
            }
            "referer" => {
                if same_origin_rest(value, &local_origin).is_none() {
                    return Err(BridgeReject::CrossOriginReferer);
                }
            }
            "cookie" => {
                for pair in value.split(';') {
                    let Some((cookie_name, cookie_value)) = pair.trim().split_once('=') else {
                        continue;
                    };
                    if cookie_name.trim() == BRIDGE_GATE_COOKIE
                        && !gate.gate_secret.is_empty()
                        && bool::from(cookie_value.as_bytes().ct_eq(gate.gate_secret.as_bytes()))
                    {
                        gate_cookie_matches = true;
                    }
                }
            }
            "connection" => {
                // Replaced below: ordinary HTTP/1.1 requests are one request
                // per local connection so every request is gated and rewritten.
                if connection.replace(value.to_string()).is_some() {
                    return Err(BridgeReject::MalformedHeader);
                }
                continue;
            }
            "upgrade" => {
                if upgrade.replace(value.to_string()).is_some() {
                    return Err(BridgeReject::MalformedHeader);
                }
                continue;
            }
            "sec-websocket-key" => websocket_key = !value.is_empty(),
            "sec-websocket-version" => websocket_version = value.trim() == "13",
            _ => {}
        }
        headers.push((name, value.to_string()));
    }
    if !host_seen {
        return Err(BridgeReject::MissingHost);
    }
    if !gate_cookie_matches {
        return Err(BridgeReject::InvalidGateCookie);
    }
    // Only a real WebSocket handshake may become a bidirectional tunnel.
    // Anything else must close after this one gated request: a raw tunnel
    // would forward later requests without Host/Origin rewriting or gate
    // stripping.
    let websocket_upgrade = method == "GET"
        && connection.as_deref().is_some_and(|value| {
            value
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
        })
        && upgrade
            .as_deref()
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("websocket"))
        && websocket_key
        && websocket_version;
    if websocket_upgrade {
        if let Some(connection) = connection {
            headers.push(("connection".to_owned(), connection));
        }
        if let Some(upgrade) = upgrade {
            headers.push(("upgrade".to_owned(), upgrade));
        }
    } else {
        // A reused local connection would send its next request through the
        // raw tunnel without Host/Origin rewriting or gate-cookie stripping,
        // so the peer sees the local bridge origin and rightly refuses it.
        headers.push(("connection".to_owned(), "close".to_owned()));
    }

    let peer_host = gate.peer_host();
    let mut out = String::with_capacity(head.len() + 64);
    out.push_str(request_line);
    out.push_str("\r\n");
    for (name, value) in &headers {
        match name.as_str() {
            "host" => {
                out.push_str("host: ");
                out.push_str(peer_host);
                out.push_str("\r\n");
            }
            "origin" => {
                out.push_str("origin: ");
                out.push_str(&gate.peer_origin);
                out.push_str("\r\n");
            }
            "referer" => {
                let rest = same_origin_rest(value, &local_origin)
                    .ok_or(BridgeReject::CrossOriginReferer)?;
                out.push_str("referer: ");
                out.push_str(&gate.peer_origin);
                out.push_str(rest);
                out.push_str("\r\n");
            }
            "cookie" => {
                let kept: Vec<&str> = value
                    .split(';')
                    .map(str::trim)
                    .filter(|pair| {
                        !pair.split_once('=').is_some_and(|(cookie_name, _)| {
                            cookie_name.trim() == BRIDGE_GATE_COOKIE
                        })
                    })
                    .collect();
                if !kept.is_empty() {
                    out.push_str("cookie: ");
                    out.push_str(&kept.join("; "));
                    out.push_str("\r\n");
                }
            }
            _ => {
                out.push_str(name);
                out.push_str(": ");
                out.push_str(value);
                out.push_str("\r\n");
            }
        }
    }
    out.push_str("\r\n");
    Ok((out.into_bytes(), websocket_upgrade))
}

/// A running local loopback bridge for one peer.
pub struct LocalBridge {
    /// The URL the local browser opens, `http://<expected_host>`.
    pub url: String,
    /// Exact `Host` value the bridge accepts.
    pub expected_host: String,
    /// The capability value of the `_neha_bridge_gate` cookie.
    pub gate_secret: String,
    /// The accept loop task; it ends when [`Self::shutdown`] is called or the
    /// listener fails.
    pub task: JoinHandle<()>,
    shutdown: watch::Sender<bool>,
}

impl LocalBridge {
    /// Binds `127.0.0.1:<port>` (or an ephemeral port when `port` is `None`)
    /// and starts forwarding validated requests to `remote_addr` over the
    /// `neha-http/1` bi-streams of a cached connection.
    ///
    /// A `None` gate secret generates a fresh 256-bit capability; an explicit
    /// empty secret is rejected.
    pub async fn start(
        client: Arc<P2pClient>,
        remote_addr: EndpointAddr,
        slug16: &str,
        gate_secret: Option<String>,
        port: Option<u16>,
    ) -> Result<Self, BridgeError> {
        Self::start_with_alpn(client, remote_addr, slug16, gate_secret, port, ALPN_HTTP).await
    }

    /// Binds the bridge and serves the peer over one explicit ALPN.
    ///
    /// A Client bridge uses `neha-http/1`; a Remote Local Computer's bridge
    /// uses `neha-computer/1` so the Space admits it under the Computer kind.
    pub async fn start_with_alpn(
        client: Arc<P2pClient>,
        remote_addr: EndpointAddr,
        slug16: &str,
        gate_secret: Option<String>,
        port: Option<u16>,
        alpn: &'static [u8],
    ) -> Result<Self, BridgeError> {
        let listener = TcpListener::bind(("127.0.0.1", port.unwrap_or(0)))
            .await
            .map_err(BridgeError::Bind)?;
        let local_port = listener.local_addr().map_err(BridgeError::Bind)?.port();
        let gate_secret = match gate_secret {
            Some(secret) if secret.is_empty() => return Err(BridgeError::EmptyGateSecret),
            Some(secret) => secret,
            None => {
                let secret: [u8; 32] = rand::rng().random();
                URL_SAFE_NO_PAD.encode(secret)
            }
        };
        let gate = Arc::new(BridgeGate::for_space(slug16, local_port, gate_secret));
        let (shutdown, shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(run_bridge(
            listener,
            client,
            remote_addr,
            gate.clone(),
            shutdown_rx,
            alpn,
        ));
        Ok(Self {
            url: format!("http://{}", gate.expected_host),
            expected_host: gate.expected_host.clone(),
            gate_secret: gate.gate_secret.clone(),
            task,
            shutdown,
        })
    }

    /// The `Set-Cookie` value the desktop shell or local page sets for the
    /// bridge origin.
    #[must_use]
    pub fn cookie_header(&self) -> String {
        format!(
            "{BRIDGE_GATE_COOKIE}={}; Path=/; HttpOnly; SameSite=Strict",
            self.gate_secret
        )
    }

    /// Stops accepting connections, closes the accept loop and waits for
    /// in-flight local connections to be aborted.
    pub async fn shutdown(self) {
        let _ = self.shutdown.send(true);
        let mut task = self.task;
        if tokio::time::timeout(Duration::from_secs(5), &mut task)
            .await
            .is_err()
        {
            task.abort();
            let _ = task.await;
        }
    }
}

enum HeadReadError {
    TooLarge,
    Timeout,
    Incomplete,
}

fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|position| position + 4)
}

async fn read_request_head(
    tcp: &mut TcpStream,
) -> Result<Option<(Vec<u8>, Vec<u8>)>, HeadReadError> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0_u8; 2048];
    loop {
        if let Some(end) = find_head_end(&buf) {
            if end > MAX_REQUEST_HEAD_BYTES {
                return Err(HeadReadError::TooLarge);
            }
            let mut head = buf;
            let rest = head.split_off(end);
            return Ok(Some((head, rest)));
        }
        if buf.len() >= MAX_REQUEST_HEAD_BYTES {
            return Err(HeadReadError::TooLarge);
        }
        let read = tokio::time::timeout(REQUEST_HEAD_TIMEOUT, tcp.read(&mut chunk))
            .await
            .map_err(|_| HeadReadError::Timeout)?
            .map_err(|_| HeadReadError::Incomplete)?;
        if read == 0 {
            return if buf.is_empty() {
                Ok(None)
            } else {
                Err(HeadReadError::Incomplete)
            };
        }
        buf.extend_from_slice(&chunk[..read]);
    }
}

async fn write_http_error(tcp: &mut TcpStream, status: u16, reason: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
        body.len()
    );
    let _ = tcp.write_all(response.as_bytes()).await;
    let _ = tcp.shutdown().await;
}

async fn run_bridge(
    listener: TcpListener,
    client: Arc<P2pClient>,
    remote_addr: EndpointAddr,
    gate: Arc<BridgeGate>,
    mut shutdown: watch::Receiver<bool>,
    alpn: &'static [u8],
) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            changed = shutdown.changed() => {
                match changed {
                    Ok(()) if *shutdown.borrow() => break,
                    Ok(()) => {}
                    Err(_) => break,
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((tcp, _peer)) => {
                        let client = Arc::clone(&client);
                        let remote_addr = remote_addr.clone();
                        let gate = Arc::clone(&gate);
                        connections.spawn(async move {
                            if let Err(error) = handle_local_connection(tcp, client, remote_addr, gate, alpn).await {
                                tracing::debug!(%error, "local bridge connection ended");
                            }
                        });
                    }
                    Err(error) => {
                        tracing::warn!(%error, "local bridge accept failed");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
            }
            Some(joined) = connections.join_next(), if !connections.is_empty() => {
                if let Err(error) = joined && error.is_panic() {
                    tracing::warn!(%error, "local bridge connection task panicked");
                }
            }
        }
    }
    connections.abort_all();
    while connections.join_next().await.is_some() {}
}

async fn handle_local_connection(
    mut tcp: TcpStream,
    client: Arc<P2pClient>,
    remote_addr: EndpointAddr,
    gate: Arc<BridgeGate>,
    alpn: &'static [u8],
) -> Result<(), BridgeError> {
    let (head, leftover) = match read_request_head(&mut tcp).await {
        Ok(Some(parts)) => parts,
        Ok(None) => return Ok(()),
        Err(HeadReadError::TooLarge) => {
            write_http_error(
                &mut tcp,
                431,
                "Request Header Fields Too Large",
                "the request head exceeds the bridge limit",
            )
            .await;
            return Ok(());
        }
        Err(HeadReadError::Timeout) => {
            write_http_error(
                &mut tcp,
                408,
                "Request Timeout",
                "the request head was not received in time",
            )
            .await;
            return Ok(());
        }
        Err(HeadReadError::Incomplete) => {
            write_http_error(&mut tcp, 400, "Bad Request", "incomplete request head").await;
            return Ok(());
        }
    };
    let (rewritten, websocket_upgrade) =
        match check_and_rewrite_request_head_with_kind(&head, &gate) {
            Ok(rewritten) => rewritten,
            Err(reject) => {
                write_http_error(&mut tcp, 403, "Forbidden", &reject.to_string()).await;
                return Ok(());
            }
        };
    let (send, recv) = match client.open_bi(remote_addr, alpn).await {
        Ok(halves) => halves,
        Err(error) => {
            tracing::warn!(%error, "local bridge cannot open a P2P stream");
            write_http_error(
                &mut tcp,
                502,
                "Bad Gateway",
                "the peer could not be reached over P2P",
            )
            .await;
            return Ok(());
        }
    };
    if websocket_upgrade {
        return bridge_websocket_upgrade(&mut tcp, send, recv, &rewritten, &leftover, &gate).await;
    }
    let mut tunnel = BridgeTunnel::new(send, recv, gate);
    tunnel.write_all(&rewritten).await?;
    if !leftover.is_empty() {
        tunnel.write_all(&leftover).await?;
    }
    tunnel.flush().await?;
    tokio::io::copy_bidirectional(&mut tcp, &mut tunnel).await?;
    Ok(())
}

/// Completes a WebSocket handshake before any raw tunnel is exposed.
///
/// Only a real `101 Switching Protocols` response enters the bidirectional
/// tunnel. Any other answer (for example a 404 to an unknown path) is
/// forwarded to the browser and the local connection closes, so a client can
/// never reuse it to send a second ungated request.
async fn bridge_websocket_upgrade(
    tcp: &mut TcpStream,
    mut send: SendStream,
    mut recv: RecvStream,
    rewritten: &[u8],
    leftover: &[u8],
    gate: &BridgeGate,
) -> Result<(), BridgeError> {
    tokio::io::AsyncWriteExt::write_all(&mut send, rewritten).await?;
    if !leftover.is_empty() {
        tokio::io::AsyncWriteExt::write_all(&mut send, leftover).await?;
    }
    tokio::io::AsyncWriteExt::flush(&mut send).await?;

    let mut received = Vec::new();
    let head_end = loop {
        if let Some(end) = find_head_end(&received) {
            break end;
        }
        if received.len() > MAX_RESPONSE_HEAD_BYTES {
            return Err(BridgeError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "the peer's upgrade response head is too large",
            )));
        }
        let mut chunk = [0_u8; 4096];
        let read = tokio::time::timeout(
            UPGRADE_RESPONSE_TIMEOUT,
            tokio::io::AsyncReadExt::read(&mut recv, &mut chunk),
        )
        .await
        .map_err(|_| {
            BridgeError::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "upgrade response timed out",
            ))
        })??;
        if read == 0 {
            // The peer closed before answering; close the local side too.
            return Ok(());
        }
        received.extend_from_slice(&chunk[..read]);
    };
    let status = response_status(&received[..head_end]).ok_or_else(|| {
        BridgeError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            "the peer sent a malformed upgrade response",
        ))
    })?;
    if status == 101 {
        tcp.write_all(&received).await?;
        tcp.flush().await?;
        // `received` may already contain the first WebSocket frames; they
        // were written above, so the raw tunnel starts at the next peer bytes.
        let mut raw = RawTunnel { send, recv };
        tokio::io::copy_bidirectional(tcp, &mut raw).await?;
        return Ok(());
    }
    forward_rejected_upgrade(tcp, &mut recv, &received, head_end, gate).await
}

/// Forwards a non-101 answer to a WebSocket handshake and closes the local
/// connection; a rejected handshake is never a raw tunnel.
async fn forward_rejected_upgrade(
    tcp: &mut TcpStream,
    recv: &mut RecvStream,
    received: &[u8],
    head_end: usize,
    gate: &BridgeGate,
) -> Result<(), BridgeError> {
    let original_head = &received[..head_end];
    let rewritten_head = match rewrite_response_head(original_head, gate) {
        Some((head, _)) => head,
        None => original_head.to_vec(),
    };
    let head = String::from_utf8_lossy(original_head);
    let content_length = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case("content-length") {
            value.trim().parse::<usize>().ok()
        } else {
            None
        }
    });
    tcp.write_all(&rewritten_head).await?;
    if let Some(length) = content_length {
        let mut body = received[head_end..].to_vec();
        body.truncate(length);
        while body.len() < length {
            let mut chunk = vec![0_u8; (length - body.len()).min(4096)];
            let read = tokio::time::timeout(
                UPGRADE_RESPONSE_TIMEOUT,
                tokio::io::AsyncReadExt::read(recv, &mut chunk),
            )
            .await
            .map_err(|_| {
                BridgeError::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "rejected upgrade body timed out",
                ))
            })??;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
        }
        tcp.write_all(&body).await?;
    } else {
        // Chunked or close-delimited refusals (and any body the first read
        // already carried) are forwarded one way only, until the peer closes
        // or the response budget expires. Never pipe client bytes back into
        // the peer here: a rejected handshake must not become a raw tunnel.
        let already = &received[head_end..];
        if !already.is_empty() {
            tcp.write_all(already).await?;
        }
        let _ = tokio::time::timeout(UPGRADE_RESPONSE_TIMEOUT, tokio::io::copy(recv, tcp)).await;
    }
    tcp.flush().await?;
    let _ = tcp.shutdown().await;
    Ok(())
}

/// The final status code of one HTTP/1.x response head.
fn response_status(head: &[u8]) -> Option<u16> {
    let text = std::str::from_utf8(head).ok()?;
    let status_line = text.strip_suffix("\r\n\r\n")?.split("\r\n").next()?;
    let mut parts = status_line.split(' ');
    let version = parts.next()?;
    let status = parts.next()?.parse::<u16>().ok()?;
    (version.starts_with("HTTP/1.") && (100..600).contains(&status)).then_some(status)
}

/// The tunnel after a successful upgrade: writes go to the peer, reads come
/// straight from the peer.
struct RawTunnel {
    send: SendStream,
    recv: RecvStream,
}

impl AsyncRead for RawTunnel {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        AsyncRead::poll_read(Pin::new(&mut self.recv), cx, buf)
    }
}

impl AsyncWrite for RawTunnel {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.send), cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(Pin::new(&mut self.send), cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_shutdown(Pin::new(&mut self.send), cx)
    }
}

/// The tunnel viewed as an AsyncRead+AsyncWrite stream: writes go straight to
/// the iroh send half, reads pass through the response-head rewriter.
struct BridgeTunnel {
    send: SendStream,
    reader: ResponseHeadRewriter<RecvStream>,
}

impl BridgeTunnel {
    fn new(send: SendStream, recv: RecvStream, gate: Arc<BridgeGate>) -> Self {
        Self {
            send,
            reader: ResponseHeadRewriter::new(recv, gate),
        }
    }
}

impl AsyncRead for BridgeTunnel {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.reader).poll_read(cx, buf)
    }
}

impl AsyncWrite for BridgeTunnel {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.send), cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(Pin::new(&mut self.send), cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_shutdown(Pin::new(&mut self.send), cx)
    }
}

/// Rewrites the first final response head's `Location` from the canonical peer
/// origin to the local peer URL, then passes bytes through untouched.
struct ResponseHeadRewriter<R> {
    inner: R,
    gate: Arc<BridgeGate>,
    /// Bytes read from the peer that have not been classified yet.
    input: Vec<u8>,
    /// Rewritten bytes ready for the caller.
    pending: Vec<u8>,
    /// The first final response head has been handled; no more rewriting.
    passthrough: bool,
}

impl<R> ResponseHeadRewriter<R> {
    fn new(inner: R, gate: Arc<BridgeGate>) -> Self {
        Self {
            inner,
            gate,
            input: Vec::new(),
            pending: Vec::new(),
            passthrough: false,
        }
    }
}

fn rewrite_response_head(head: &[u8], gate: &BridgeGate) -> Option<(Vec<u8>, bool)> {
    let text = std::str::from_utf8(head).ok()?;
    let body = text.strip_suffix("\r\n\r\n")?;
    let mut lines = body.split("\r\n");
    let status_line = lines.next()?;
    let mut parts = status_line.split(' ');
    let version = parts.next()?;
    let status = parts.next()?.parse::<u16>().ok()?;
    if !version.starts_with("HTTP/1.") || status < 100 {
        return None;
    }
    let is_informational = (100..200).contains(&status) && status != 101;
    let local_origin = gate.local_origin();
    let mut out = String::with_capacity(head.len() + 32);
    out.push_str(status_line);
    out.push_str("\r\n");
    for line in lines {
        if line.is_empty() {
            return None;
        }
        let (name, value) = line.split_once(':')?;
        let name = name.trim();
        if name.eq_ignore_ascii_case("location")
            && let Some(rest) = same_origin_rest(value.trim(), &gate.peer_origin)
        {
            out.push_str(name);
            out.push_str(": ");
            out.push_str(&local_origin);
            out.push_str(rest);
            out.push_str("\r\n");
            continue;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    Some((out.into_bytes(), !is_informational))
}

impl<R: AsyncRead + Unpin> AsyncRead for ResponseHeadRewriter<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            if buf.remaining() == 0 {
                return Poll::Ready(Ok(()));
            }
            if !this.pending.is_empty() {
                let take = this.pending.len().min(buf.remaining());
                buf.put_slice(&this.pending[..take]);
                this.pending.drain(..take);
                return Poll::Ready(Ok(()));
            }
            if this.passthrough {
                if !this.input.is_empty() {
                    let take = this.input.len().min(buf.remaining());
                    buf.put_slice(&this.input[..take]);
                    this.input.drain(..take);
                    return Poll::Ready(Ok(()));
                }
                return Pin::new(&mut this.inner).poll_read(cx, buf);
            }
            if let Some(end) = find_head_end(&this.input) {
                let tail = this.input.split_off(end);
                let head = std::mem::replace(&mut this.input, tail);
                match rewrite_response_head(&head, &this.gate) {
                    Some((rewritten, is_final)) => {
                        this.pending.extend_from_slice(&rewritten);
                        if is_final {
                            this.passthrough = true;
                        }
                    }
                    None => {
                        // Not an HTTP response head: forward the bytes as-is.
                        let mut restored = head;
                        restored.extend_from_slice(&this.input);
                        this.input = restored;
                        this.passthrough = true;
                    }
                }
                continue;
            }
            if this.input.len() > MAX_RESPONSE_HEAD_BYTES {
                this.passthrough = true;
                continue;
            }
            let mut chunk = [0_u8; 4096];
            let mut read = ReadBuf::new(&mut chunk);
            match Pin::new(&mut this.inner).poll_read(cx, &mut read) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(())) => {
                    if read.filled().is_empty() {
                        // EOF: flush a partial head and stop rewriting.
                        this.pending.extend_from_slice(&this.input);
                        this.input.clear();
                        this.passthrough = true;
                    } else {
                        this.input.extend_from_slice(read.filled());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "test-only-bridge-gate-secret";

    fn gate() -> BridgeGate {
        BridgeGate::for_space("27loajpwfzhrnydt", 54321, SECRET)
    }

    fn request(headers: &str) -> Vec<u8> {
        format!("GET /hello HTTP/1.1\r\n{headers}\r\n").into_bytes()
    }

    #[test]
    fn valid_request_is_rewritten_and_gate_cookie_is_stripped() {
        let gate = gate();
        let head = request(&format!(
            "Host: {}\r\nOrigin: http://{}\r\nReferer: http://{}/app?x=1\r\nCookie: session=abc; {BRIDGE_GATE_COOKIE}={SECRET}; theme=dark\r\n",
            gate.expected_host, gate.expected_host, gate.expected_host
        ));
        let rewritten = check_and_rewrite_request_head(&head, &gate).unwrap();
        let text = String::from_utf8(rewritten).unwrap();
        assert!(text.starts_with("GET /hello HTTP/1.1\r\n"), "{text}");
        assert!(
            text.contains(&format!(
                "host: {}.p2p.neha.invalid\r\n",
                "27loajpwfzhrnydt"
            )),
            "{text}"
        );
        assert!(
            text.contains("origin: https://27loajpwfzhrnydt.p2p.neha.invalid\r\n"),
            "{text}"
        );
        assert!(
            text.contains("referer: https://27loajpwfzhrnydt.p2p.neha.invalid/app?x=1\r\n"),
            "{text}"
        );
        assert!(
            text.contains("cookie: session=abc; theme=dark\r\n"),
            "{text}"
        );
        assert!(!text.contains(BRIDGE_GATE_COOKIE), "{text}");
        assert!(!text.contains(SECRET), "{text}");
    }

    #[test]
    fn missing_gate_cookie_wrong_host_and_cross_origin_are_rejected() {
        let gate = gate();
        let no_cookie = request(&format!(
            "Host: {}\r\nCookie: other=1\r\n",
            gate.expected_host
        ));
        assert_eq!(
            check_and_rewrite_request_head(&no_cookie, &gate),
            Err(BridgeReject::InvalidGateCookie)
        );

        let wrong_secret = request(&format!(
            "Host: {}\r\nCookie: {BRIDGE_GATE_COOKIE}=wrong\r\n",
            gate.expected_host
        ));
        assert_eq!(
            check_and_rewrite_request_head(&wrong_secret, &gate),
            Err(BridgeReject::InvalidGateCookie)
        );

        let wrong_host = request(&format!(
            "Host: evil.example\r\nCookie: {BRIDGE_GATE_COOKIE}={SECRET}\r\n"
        ));
        assert_eq!(
            check_and_rewrite_request_head(&wrong_host, &gate),
            Err(BridgeReject::HostMismatch)
        );

        let cross_origin = request(&format!(
            "Host: {}\r\nOrigin: http://evil.example\r\nCookie: {BRIDGE_GATE_COOKIE}={SECRET}\r\n",
            gate.expected_host
        ));
        assert_eq!(
            check_and_rewrite_request_head(&cross_origin, &gate),
            Err(BridgeReject::CrossOrigin)
        );

        let cross_referer = request(&format!(
            "Host: {}\r\nReferer: http://{}.evil/\r\nCookie: {BRIDGE_GATE_COOKIE}={SECRET}\r\n",
            gate.expected_host, gate.expected_host
        ));
        assert_eq!(
            check_and_rewrite_request_head(&cross_referer, &gate),
            Err(BridgeReject::CrossOriginReferer)
        );

        let duplicate_host = request(&format!(
            "Host: {}\r\nHost: {}\r\nCookie: {BRIDGE_GATE_COOKIE}={SECRET}\r\n",
            gate.expected_host, gate.expected_host
        ));
        assert_eq!(
            check_and_rewrite_request_head(&duplicate_host, &gate),
            Err(BridgeReject::MalformedHeader)
        );

        let missing_host = request(&format!("Cookie: {BRIDGE_GATE_COOKIE}={SECRET}\r\n"));
        assert_eq!(
            check_and_rewrite_request_head(&missing_host, &gate),
            Err(BridgeReject::MissingHost)
        );

        let malformed = b"GET / HTTP/1.1\r\nHost";
        assert_eq!(
            check_and_rewrite_request_head(malformed, &gate),
            Err(BridgeReject::IncompleteHead)
        );

        let http10 = request(&format!(
            "Host: {}\r\nCookie: {BRIDGE_GATE_COOKIE}={SECRET}\r\n",
            gate.expected_host
        ));
        let http10 = String::from_utf8(http10)
            .unwrap()
            .replace("HTTP/1.1", "HTTP/1.0");
        assert_eq!(
            check_and_rewrite_request_head(http10.as_bytes(), &gate),
            Err(BridgeReject::UnsupportedHttpVersion)
        );
    }

    #[test]
    fn an_empty_gate_secret_never_admits_an_empty_cookie() {
        let gate = BridgeGate::for_space("27loajpwfzhrnydt", 54321, "");
        let head = request(&format!(
            "Host: {}\r\nCookie: {BRIDGE_GATE_COOKIE}=\r\n",
            gate.expected_host
        ));
        assert_eq!(
            check_and_rewrite_request_head(&head, &gate),
            Err(BridgeReject::InvalidGateCookie)
        );
    }

    #[test]
    fn debug_output_redacts_the_gate_secret() {
        let debug = format!("{:?}", gate());
        assert!(!debug.contains(SECRET), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
    }

    async fn rewrite_stream(chunks: &[&[u8]]) -> Vec<u8> {
        let (mut writer, reader) = tokio::io::duplex(64);
        let gate = Arc::new(gate());
        let mut rewriter = ResponseHeadRewriter::new(reader, gate);
        let input: Vec<u8> = chunks
            .iter()
            .flat_map(|chunk| chunk.iter().copied())
            .collect();
        let chunks: Vec<Vec<u8>> = chunks.iter().map(|chunk| chunk.to_vec()).collect();
        tokio::spawn(async move {
            for chunk in chunks {
                if writer.write_all(&chunk).await.is_err() {
                    break;
                }
            }
        });
        let mut out = Vec::with_capacity(input.len());
        rewriter.read_to_end(&mut out).await.unwrap();
        out
    }

    #[tokio::test]
    async fn first_response_location_is_rewritten_and_bodies_pass_through() {
        let body = b"line1\r\n\r\nline2";
        let response = format!(
            "HTTP/1.1 302 Found\r\nLocation: https://27loajpwfzhrnydt.p2p.neha.invalid/next?x=1\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        let head_only = response.as_bytes().to_vec();
        let out = rewrite_stream(&[head_only.as_slice(), body.as_slice()]).await;
        let text = String::from_utf8_lossy(&out);
        assert!(
            text.starts_with("HTTP/1.1 302 Found\r\n"),
            "unexpected response: {text}"
        );
        assert!(
            text.contains(
                "Location: http://neha-peer-27loajpwfzhrnydt.localhost:54321/next?x=1\r\n"
            ),
            "{text}"
        );
        assert!(text.ends_with("line1\r\n\r\nline2"), "{text}");
    }

    #[tokio::test]
    async fn informational_head_keeps_rewriting_the_final_head() {
        let interim = b"HTTP/1.1 100 Continue\r\n\r\n";
        let final_head = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
        let out = rewrite_stream(&[interim, final_head]).await;
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"
        );
    }

    #[test]
    fn ordinary_requests_close_after_one_rewritten_response() {
        let gate = gate();
        let head = request(&format!(
            "Host: {}\r\nOrigin: http://{}\r\nConnection: keep-alive\r\nCookie: {BRIDGE_GATE_COOKIE}={SECRET}\r\n",
            gate.expected_host, gate.expected_host
        ));
        let rewritten = check_and_rewrite_request_head(&head, &gate).unwrap();
        let text = String::from_utf8(rewritten).unwrap();
        assert!(text.contains("connection: close\r\n"), "{text}");
        assert!(!text.to_ascii_lowercase().contains("keep-alive"), "{text}");
        assert_eq!(text.matches("connection:").count(), 1, "{text}");
    }

    #[test]
    fn websocket_upgrade_keeps_its_upgrade_connection() {
        let gate = gate();
        let head = request(&format!(
            "Host: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nCookie: {BRIDGE_GATE_COOKIE}={SECRET}\r\n",
            gate.expected_host
        ));
        let rewritten = check_and_rewrite_request_head(&head, &gate).unwrap();
        let text = String::from_utf8(rewritten).unwrap();
        assert!(text.contains("connection: Upgrade\r\n"), "{text}");
        assert!(text.contains("upgrade: websocket\r\n"), "{text}");
        assert!(!text.contains("connection: close"), "{text}");
    }

    #[test]
    fn an_incomplete_upgrade_is_treated_as_one_closed_request() {
        let gate = gate();
        for extra in [
            "Connection: Upgrade",
            "Upgrade: websocket",
            "Connection: Upgrade\r\nUpgrade: h2c\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13",
            "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13",
            "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 8",
        ] {
            let head = request(&format!(
                "Host: {}\r\n{extra}\r\nCookie: {BRIDGE_GATE_COOKIE}={SECRET}\r\n",
                gate.expected_host
            ));
            let rewritten = check_and_rewrite_request_head(&head, &gate).unwrap();
            let text = String::from_utf8(rewritten).unwrap();
            assert!(text.contains("connection: close\r\n"), "{extra}: {text}");
            assert!(!text.contains("upgrade:"), "{extra}: {text}");
        }
    }
}
