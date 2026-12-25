//! Local loopback bridge tests: gate rejections happen before any tunnel is
//! opened, valid requests are rewritten, Location redirects point back at the
//! local peer URL, each ordinary local socket carries one gated request, the
//! iroh connection is reused, and WebSocket upgrades pass through.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

use anyhow::{Context as _, Result};
use axum::{
    Router,
    extract::{
        Extension, State,
        ws::{Message as AxumMessage, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::{SinkExt as _, StreamExt as _};
use neha_p2p::{
    AdmissionGate, EndpointOptions, P2pClient, P2pIdentity, P2pServer, PeerTransport,
    bridge::{BRIDGE_GATE_COOKIE, LocalBridge},
};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpStream,
    time::timeout,
};
use tokio_tungstenite::tungstenite::{Message as WsMessage, client::IntoClientRequest as _};

use crate::support::{hex, identity};

#[derive(Clone)]
struct AppState {
    slug: String,
    hits: Arc<AtomicUsize>,
}

async fn hello(
    State(state): State<AppState>,
    Extension(peer): Extension<PeerTransport>,
    headers: HeaderMap,
) -> String {
    state.hits.fetch_add(1, Ordering::Relaxed);
    let value = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("-")
            .to_string()
    };
    format!(
        "bridge-hello {} host={} cookie={} origin={}",
        hex(&peer.endpoint_id),
        value("host"),
        value("cookie"),
        value("origin")
    )
}

async fn redirect(State(state): State<AppState>) -> Response {
    state.hits.fetch_add(1, Ordering::Relaxed);
    let location = format!("https://{}.p2p.neha.invalid/next?x=1", state.slug);
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    if let Ok(value) = HeaderValue::from_str(&location) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    response
}

async fn ws_handler(ws: WebSocketUpgrade) -> impl IntoResponse {
    ws.on_upgrade(handle_ws)
}

async fn handle_ws(mut socket: WebSocket) {
    while let Some(Ok(message)) = socket.recv().await {
        match message {
            AxumMessage::Text(text) => {
                if socket
                    .send(AxumMessage::Text(format!("echo:{text}").into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            AxumMessage::Close(_) => break,
            _ => {}
        }
    }
}

fn app(state: AppState) -> Router {
    Router::new()
        .route("/hello", get(hello))
        .route("/redirect", get(redirect))
        .route("/ws", get(ws_handler))
        .with_state(state)
}

struct Fixture {
    server: P2pServer,
    client: Arc<P2pClient>,
    bridge: LocalBridge,
    slug: String,
    hits: Arc<AtomicUsize>,
    secret: String,
    port: u16,
    client_identity: P2pIdentity,
}

impl Fixture {
    async fn start(server_seed: u8, client_seed: u8) -> Result<Self> {
        let server_identity = identity(server_seed);
        let slug = server_identity.slug16();
        let hits = Arc::new(AtomicUsize::new(0));
        let state = AppState {
            slug: slug.clone(),
            hits: Arc::clone(&hits),
        };
        let options = EndpointOptions {
            loopback_only: true,
            bind_port: None,
            ..EndpointOptions::default()
        };
        let server = P2pServer::start(
            &server_identity,
            options.clone(),
            app(state),
            AdmissionGate::allow_all(),
            None,
        )
        .await?;
        let client_identity = identity(client_seed);
        let client = Arc::new(P2pClient::start(&client_identity, options).await?);
        let secret = "test-only-bridge-gate-secret".to_string();
        let bridge = LocalBridge::start(
            Arc::clone(&client),
            server.addr(),
            &slug,
            Some(secret.clone()),
            None,
        )
        .await?;
        let port = bridge
            .expected_host
            .rsplit_once(':')
            .context("bridge host has no port")?
            .1
            .parse::<u16>()?;
        Ok(Self {
            server,
            client,
            bridge,
            slug,
            hits,
            secret,
            port,
            client_identity,
        })
    }

    async fn finish(self) -> Result<()> {
        let Self {
            server,
            client,
            bridge,
            ..
        } = self;
        bridge.shutdown().await;
        client.close().await;
        server.shutdown().await?;
        Ok(())
    }
}

async fn send_raw(port: u16, request: &str) -> Result<String> {
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await?;
    tcp.write_all(request.as_bytes()).await?;
    let mut response = Vec::new();
    tcp.read_to_end(&mut response).await?;
    Ok(String::from_utf8_lossy(&response).into_owned())
}

fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|position| position + 4)
}

async fn read_http_response(tcp: &mut TcpStream, buf: &mut Vec<u8>) -> Result<Vec<u8>> {
    let mut chunk = [0_u8; 2048];
    loop {
        if let Some(end) = find_head_end(buf) {
            let head = String::from_utf8_lossy(&buf[..end]).to_string();
            let content_length = head.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            });
            if let Some(length) = content_length {
                if buf.len() >= end + length {
                    let response = buf[..end + length].to_vec();
                    buf.drain(..end + length);
                    return Ok(response);
                }
            } else {
                anyhow::bail!("unexpected response framing: {head}");
            }
        }
        let read = tcp.read(&mut chunk).await?;
        if read == 0 {
            anyhow::bail!("connection closed before the response completed");
        }
        buf.extend_from_slice(&chunk[..read]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn bridge_gate_rejects_before_opening_a_tunnel() -> Result<()> {
    let fx = Fixture::start(11, 12).await?;
    let host = fx.bridge.expected_host.clone();
    let secret = fx.secret.clone();
    let requests = [
        // Missing gate cookie.
        format!("GET /hello HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
        // Wrong Host, even with the right cookie.
        format!(
            "GET /hello HTTP/1.1\r\nHost: evil.example\r\nCookie: {BRIDGE_GATE_COOKIE}={secret}\r\nConnection: close\r\n\r\n"
        ),
        // Cross-origin Origin, even with the right cookie.
        format!(
            "GET /hello HTTP/1.1\r\nHost: {host}\r\nOrigin: http://evil.example\r\nCookie: {BRIDGE_GATE_COOKIE}={secret}\r\nConnection: close\r\n\r\n"
        ),
        // Cross-origin Referer.
        format!(
            "GET /hello HTTP/1.1\r\nHost: {host}\r\nReferer: http://evil.example/page\r\nCookie: {BRIDGE_GATE_COOKIE}={secret}\r\nConnection: close\r\n\r\n"
        ),
        // Wrong gate secret.
        format!(
            "GET /hello HTTP/1.1\r\nHost: {host}\r\nCookie: {BRIDGE_GATE_COOKIE}=wrong\r\nConnection: close\r\n\r\n"
        ),
    ];
    for request in requests {
        let response = send_raw(fx.port, &request).await?;
        assert!(
            response.starts_with("HTTP/1.1 403"),
            "expected a local 403, got: {response}"
        );
        assert!(
            !response.contains(&secret),
            "the 403 body leaked the gate secret"
        );
    }
    assert_eq!(
        fx.hits.load(Ordering::Relaxed),
        0,
        "a rejected request must not reach the peer router"
    );
    fx.finish().await
}

#[tokio::test(flavor = "multi_thread")]
async fn bridge_forwards_rewrites_location_and_reuses_one_connection() -> Result<()> {
    let fx = Fixture::start(13, 14).await?;
    let host = fx.bridge.expected_host.clone();
    let local_origin = format!("http://{host}");
    let canonical_host = format!("{}.p2p.neha.invalid", fx.slug);
    let canonical_origin = format!("https://{canonical_host}");

    // Valid request: Host/Origin/Referer rewritten, gate cookie stripped, other
    // cookies kept, and the PeerTransport marker matches the client key.
    let request = format!(
        "GET /hello HTTP/1.1\r\nHost: {host}\r\nOrigin: {local_origin}\r\nReferer: {local_origin}/app?x=1\r\nCookie: session=abc; {BRIDGE_GATE_COOKIE}={}\r\nConnection: close\r\n\r\n",
        fx.secret
    );
    let response = send_raw(fx.port, &request).await?;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        response.contains(&format!(
            "bridge-hello {}",
            hex(&fx.client_identity.public_bytes())
        )),
        "PeerTransport extension missing: {response}"
    );
    assert!(
        response.contains(&format!("host={canonical_host}")),
        "{response}"
    );
    assert!(
        response.contains(&format!("origin={canonical_origin}")),
        "{response}"
    );
    assert!(response.contains("cookie=session=abc"), "{response}");
    assert!(!response.contains(BRIDGE_GATE_COOKIE), "{response}");
    assert_eq!(fx.hits.load(Ordering::Relaxed), 1);
    assert_eq!(fx.server.registry().active_for(fx.client.id()), 1);

    // A second local request reuses the same iroh connection.
    let request = format!(
        "GET /hello HTTP/1.1\r\nHost: {host}\r\nCookie: {BRIDGE_GATE_COOKIE}={}\r\nConnection: close\r\n\r\n",
        fx.secret
    );
    let response = send_raw(fx.port, &request).await?;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert_eq!(fx.hits.load(Ordering::Relaxed), 2);
    assert_eq!(
        fx.server.registry().active_for(fx.client.id()),
        1,
        "the bridge must cache one iroh connection per peer"
    );

    // A redirect whose Location names the canonical peer origin points back at
    // the local bridge URL.
    let request = format!(
        "GET /redirect HTTP/1.1\r\nHost: {host}\r\nOrigin: {local_origin}\r\nCookie: {BRIDGE_GATE_COOKIE}={}\r\nConnection: close\r\n\r\n",
        fx.secret
    );
    let response = send_raw(fx.port, &request).await?;
    let lower = response.to_ascii_lowercase();
    assert!(lower.starts_with("http/1.1 302"), "{response}");
    assert!(
        lower.contains(&format!("location: {local_origin}/next?x=1")),
        "Location was not rewritten: {response}"
    );
    assert!(!response.contains(&canonical_origin), "{response}");

    // A browser may offer keep-alive, but each local connection carries one
    // gated request: the bridge asks the peer to close, so a later request on
    // the same socket cannot enter the raw tunnel without Host/Origin
    // rewriting or gate-cookie stripping.
    let mut tcp = TcpStream::connect(("127.0.0.1", fx.port)).await?;
    let mut buf = Vec::new();
    let request = format!(
        "GET /hello HTTP/1.1\r\nHost: {host}\r\nCookie: {BRIDGE_GATE_COOKIE}={}\r\nConnection: keep-alive\r\n\r\n",
        fx.secret
    );
    tcp.write_all(request.as_bytes()).await?;
    let first = read_http_response(&mut tcp, &mut buf).await?;
    assert!(
        String::from_utf8_lossy(&first).starts_with("HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&first)
    );
    let mut extra = [0_u8; 1];
    assert_eq!(
        tcp.read(&mut extra).await?,
        0,
        "the bridge must close a local connection after one ordinary request"
    );
    assert_eq!(fx.hits.load(Ordering::Relaxed), 4);
    // A fresh gated connection still reaches the Space.
    let request = format!(
        "GET /hello HTTP/1.1\r\nHost: {host}\r\nCookie: {BRIDGE_GATE_COOKIE}={}\r\nConnection: close\r\n\r\n",
        fx.secret
    );
    let response = send_raw(fx.port, &request).await?;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert_eq!(fx.hits.load(Ordering::Relaxed), 5);

    fx.finish().await
}

#[tokio::test(flavor = "multi_thread")]
async fn bridge_closes_a_rejected_websocket_upgrade_and_rewrites_its_redirect() -> Result<()> {
    let fx = Fixture::start(17, 18).await?;
    let host = fx.bridge.expected_host.clone();
    let local_origin = format!("http://{host}");
    let canonical_origin = format!("https://{}.p2p.neha.invalid", fx.slug);

    // A valid WebSocket handshake to an unknown path gets the Space's 404.
    // The bridge must forward that response and close the local socket, never
    // expose the raw tunnel the browser would only enter after a 101.
    let mut tcp = TcpStream::connect(("127.0.0.1", fx.port)).await?;
    let request = format!(
        "GET /missing HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nCookie: {BRIDGE_GATE_COOKIE}={}\r\n\r\n",
        fx.secret
    );
    tcp.write_all(request.as_bytes()).await?;
    let mut response = Vec::new();
    timeout(Duration::from_secs(5), tcp.read_to_end(&mut response))
        .await
        .context("404 WebSocket refusal response timed out")??;
    let text = String::from_utf8_lossy(&response);
    assert!(text.starts_with("HTTP/1.1 404"), "{text}");
    assert!(!text.contains("bridge-hello"), "{text}");
    assert_eq!(fx.hits.load(Ordering::Relaxed), 0);
    // The socket is already closed: a second request cannot ride the tunnel.
    let mut extra = [0_u8; 1];
    assert_eq!(tcp.read(&mut extra).await?, 0);

    // A non-101 redirect from a WebSocket attempt still gets Location mapped
    // back to the local bridge origin, and then closes the same way.
    let mut tcp = TcpStream::connect(("127.0.0.1", fx.port)).await?;
    let request = format!(
        "GET /redirect HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nCookie: {BRIDGE_GATE_COOKIE}={}\r\n\r\n",
        fx.secret
    );
    tcp.write_all(request.as_bytes()).await?;
    let mut response = Vec::new();
    timeout(Duration::from_secs(5), tcp.read_to_end(&mut response))
        .await
        .context("302 WebSocket redirect response timed out")??;
    let text = String::from_utf8_lossy(&response);
    assert!(text.starts_with("HTTP/1.1 302"), "{text}");
    assert!(
        text.to_ascii_lowercase()
            .contains(&format!("location: {local_origin}/next?x=1")),
        "Location was not rewritten: {text}"
    );
    assert!(!text.contains(&canonical_origin), "{text}");
    assert_eq!(fx.hits.load(Ordering::Relaxed), 1);

    fx.finish().await
}

#[tokio::test(flavor = "multi_thread")]
async fn bridge_forwards_websocket_upgrades() -> Result<()> {
    let fx = Fixture::start(15, 16).await?;
    let tcp = TcpStream::connect(("127.0.0.1", fx.port)).await?;
    let url = format!("ws://{}/ws", fx.bridge.expected_host);
    let mut ws_request = url.as_str().into_client_request()?;
    ws_request.headers_mut().insert(
        "origin",
        format!("http://{}", fx.bridge.expected_host).parse()?,
    );
    ws_request.headers_mut().insert(
        "cookie",
        format!("{BRIDGE_GATE_COOKIE}={}", fx.secret).parse()?,
    );
    let (mut socket, ws_response) = timeout(
        Duration::from_secs(10),
        tokio_tungstenite::client_async(ws_request, tcp),
    )
    .await
    .context("WebSocket upgrade timed out")??;
    assert_eq!(ws_response.status(), 101);
    socket.send(WsMessage::Text("ping".into())).await?;
    let echoed = timeout(Duration::from_secs(10), socket.next())
        .await
        .context("WebSocket echo timed out")?
        .context("WebSocket closed before the echo")??;
    match echoed {
        WsMessage::Text(text) => assert_eq!(text.as_str(), "echo:ping"),
        other => panic!("unexpected WebSocket message: {other:?}"),
    }
    socket.close(None).await?;
    fx.finish().await
}
