//! End-to-end relay tests: a real relay server, a real tunnel client, and a
//! local HTTP/WebSocket router standing in for `neha serve`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::ConnectInfo;
use axum::extract::ws::{Message as WsMessage, WebSocketUpgrade};
use axum::http::HeaderValue;
use axum::http::header::CONTENT_TYPE;
use axum::http::header::HOST;
use axum::response::Response;
use axum::routing::{get, post};
use futures_util::{SinkExt as _, StreamExt as _};
use hyper_util::rt::TokioIo;
use neha_relay::client::{
    ClientOptions, ClientOutcome, ClientStatus, RelayIdentity, StreamFuture, run_client,
};
use neha_relay::config::{AuthMode, Config, generate_token};
use neha_relay::protocol::{
    ERROR_CAPACITY, ERROR_PROTOCOL, HandshakeMessage, NONCE_BYTES, PROTOCOL_VERSION, decode_b64,
    encode_b64, sign_auth,
};
use neha_relay::server::start;
use neha_relay::tunnel::TunnelStream;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt as _;
use url::Url;

mod push;

fn relay_url(addr: SocketAddr) -> Url {
    Url::parse(&format!("http://{addr}")).expect("a loopback relay URL")
}

fn base_config() -> Config {
    let mut config = Config::new("relay.test").expect("relay.test is a valid domain");
    config.listen = "127.0.0.1:0".parse().expect("an ephemeral public listener");
    config.internal_listen = "127.0.0.1:0"
        .parse()
        .expect("an ephemeral internal listener");
    config
}

fn static_router(body: &'static str) -> Router {
    Router::new().route("/", get(move || async move { body }))
}

async fn serve_local(router: Router, stream: TunnelStream, peer: Option<SocketAddr>) {
    let address = peer.unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], 0)));
    let service =
        hyper::service::service_fn(move |request: axum::http::Request<hyper::body::Incoming>| {
            let router = router.clone();
            async move {
                let (mut parts, body) = request.into_parts();
                parts.extensions.insert(ConnectInfo(address));
                let request = axum::http::Request::from_parts(parts, axum::body::Body::new(body));
                let response = router
                    .oneshot(request)
                    .await
                    .unwrap_or_else(|never| match never {});
                Ok::<_, std::convert::Infallible>(response)
            }
        });
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await;
}

struct ClientHandle {
    task: tokio::task::JoinHandle<Result<ClientOutcome, neha_relay::client::IdentityError>>,
    statuses: mpsc::UnboundedReceiver<ClientStatus>,
    slug: String,
}

fn spawn_client(
    key_path: PathBuf,
    relay_url: Url,
    token: Option<&str>,
    router: Router,
) -> ClientHandle {
    let slug = RelayIdentity::load_or_create(&key_path)
        .expect("the identity can be created")
        .slug;
    let (status_tx, status_rx) = mpsc::unbounded_channel();
    let on_status: Arc<dyn Fn(ClientStatus) + Send + Sync> = Arc::new(move |status| {
        let _ = status_tx.send(status);
    });
    let on_stream: Arc<dyn Fn(TunnelStream, Option<SocketAddr>) -> StreamFuture + Send + Sync> =
        Arc::new(move |stream, peer| {
            let router = router.clone();
            Box::pin(async move { serve_local(router, stream, peer).await })
        });
    let options = ClientOptions {
        relay_url,
        token: token.map(str::to_owned),
        key_path,
        on_status,
        on_stream,
    };
    ClientHandle {
        task: tokio::spawn(run_client(options)),
        statuses: status_rx,
        slug,
    }
}

async fn wait_status(receiver: &mut mpsc::UnboundedReceiver<ClientStatus>, expected: ClientStatus) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(status) = receiver.recv().await {
            if status == expected {
                return;
            }
        }
        panic!("the client ended before reporting {expected:?}");
    })
    .await
    .unwrap_or_else(|_| panic!("the client did not report {expected:?}"));
}

struct RawResponse {
    status: u16,
    headers: String,
    body: String,
}

async fn raw_http(addr: SocketAddr, request: &str) -> RawResponse {
    let mut stream = TcpStream::connect(addr).await.expect("connect to relay");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    read_raw_response(stream).await
}

async fn read_raw_response<R: AsyncRead + Unpin>(mut stream: R) -> RawResponse {
    let mut bytes = Vec::new();
    match stream.read_to_end(&mut bytes).await {
        Ok(_) => {}
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ) && !bytes.is_empty() => {}
        Err(error) => panic!("read response: {error}"),
    }
    let text = String::from_utf8_lossy(&bytes);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("the response has headers: {text:?}"));
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("a status line");
    RawResponse {
        status,
        headers: lines.collect::<Vec<_>>().join("\n").to_ascii_lowercase(),
        body: body.to_owned(),
    }
}

async fn slow_upload(
    addr: SocketAddr,
    host: &str,
    payload: &[u8],
    chunk_size: usize,
    pause: Duration,
) -> RawResponse {
    let mut stream = TcpStream::connect(addr).await.expect("connect to relay");
    let (reader, mut writer) = stream.split();
    let head = format!(
        "POST /upload HTTP/1.1\r\nHost: {host}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    let send = async {
        if writer.write_all(head.as_bytes()).await.is_ok() {
            for (index, chunk) in payload.chunks(chunk_size).enumerate() {
                if index > 0 {
                    tokio::time::sleep(pause).await;
                }
                if writer.write_all(chunk).await.is_err() {
                    break;
                }
            }
        }
        std::future::pending::<()>().await;
    };
    tokio::select! {
        response = read_raw_response(reader) => response,
        () = send => unreachable!("pending never resolves"),
    }
}

async fn stalled_upload(addr: SocketAddr, host: &str) -> RawResponse {
    let mut stream = TcpStream::connect(addr).await.expect("connect to relay");
    let head = format!(
        "POST /upload HTTP/1.1\r\nHost: {host}\r\nContent-Length: 16\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(head.as_bytes())
        .await
        .expect("write request head");
    stream
        .write_all(b"partial")
        .await
        .expect("write the first body chunk");
    read_raw_response(stream).await
}

async fn get_root(addr: SocketAddr, host: &str) -> RawResponse {
    raw_http(
        addr,
        &format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
    )
    .await
}

async fn ws_echo(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(|mut socket| async move {
        while let Some(Ok(message)) = socket.recv().await {
            match message {
                WsMessage::Text(text) => {
                    if socket
                        .send(WsMessage::Text(format!("echo:{}", text.as_str()).into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                WsMessage::Close(_) => break,
                _ => {}
            }
        }
    })
}

async fn upload(body: Bytes) -> String {
    format!("uploaded:{}", body.len())
}

async fn echo_request(headers: axum::http::HeaderMap, uri: axum::http::Uri) -> String {
    let host = headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    format!("host={host}\nuri={uri}")
}

fn local_router() -> Router {
    Router::new()
        .route("/healthz", get(|| async { "space-healthz" }))
        .route("/v1/auth-info", get(|| async { "space-auth-info" }))
        .route("/upload", post(upload))
        .route("/echo-request", get(echo_request))
        .route(
            "/api/host/config",
            get(|| async {
                (
                    [(CONTENT_TYPE, "application/json")],
                    r#"{"deployment_mode":"local"}"#,
                )
            }),
        )
        .route(
            "/peer",
            get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.ip().to_string() }),
        )
        .route("/socket", get(ws_echo))
}

#[tokio::test]
async fn a_tunnel_serves_http_websocket_and_offline_answers() {
    let mut config = base_config();
    config.token = Some("secret".to_owned());
    config.trust_proxy = true;
    let relay = start(config).await.expect("the relay starts");
    let dir = tempfile::tempdir().expect("tempdir");
    let mut client = spawn_client(
        dir.path().join("relay.key"),
        relay_url(relay.public_addr()),
        Some("secret"),
        local_router(),
    );
    wait_status(&mut client.statuses, ClientStatus::Connected).await;
    let host = format!("{}.relay.test", client.slug);

    let health = raw_http(
        relay.public_addr(),
        "GET /healthz HTTP/1.1\r\nHost: relay.test\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(health.status, 200);
    assert_eq!(health.body, "ok");

    let auth = raw_http(
        relay.public_addr(),
        "GET /v1/auth-info HTTP/1.1\r\nHost: relay.test\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(auth.status, 200);
    assert!(auth.headers.contains("cache-control: no-store"));
    let body: serde_json::Value = serde_json::from_str(&auth.body).expect("auth info is JSON");
    assert_eq!(body["protocol"].as_u64(), Some(1));
    assert_eq!(body["auth_mode"].as_str(), Some("token"));
    assert_eq!(body["relay_domain"].as_str(), Some("relay.test"));

    // Every path on a tunnel host belongs to that tunnel, including the
    // relay's own `/healthz` and `/v1/*` paths.
    let tunnel_health = raw_http(
        relay.public_addr(),
        &format!("GET /healthz HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(tunnel_health.status, 200);
    assert_eq!(tunnel_health.body, "space-healthz");
    let tunnel_auth = raw_http(
        relay.public_addr(),
        &format!("GET /v1/auth-info HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(tunnel_auth.status, 200);
    assert_eq!(tunnel_auth.body, "space-auth-info");

    // Relay endpoints stay on the relay's own authority, not a tunnel or
    // foreign host.
    let direct_auth = raw_http(
        relay.public_addr(),
        "GET /v1/auth-info HTTP/1.1\r\nHost: other.example.com\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(direct_auth.status, 404);
    let other_health = raw_http(
        relay.public_addr(),
        "GET /healthz HTTP/1.1\r\nHost: other.example.com\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(other_health.status, 404);

    let config = raw_http(
        relay.public_addr(),
        &format!("GET /api/host/config HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(config.status, 200);
    assert!(config.headers.contains("content-type: application/json"));
    assert!(config.body.contains("local"));

    let peer = raw_http(
        relay.public_addr(),
        &format!(
            "GET /peer HTTP/1.1\r\nHost: {host}\r\nX-Forwarded-For: 203.0.113.9\r\n\
             Connection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(peer.status, 200);
    assert_eq!(peer.body, "203.0.113.9");

    let mapped_peer = raw_http(
        relay.public_addr(),
        &format!(
            "GET /peer HTTP/1.1\r\nHost: {host}\r\nX-Forwarded-For: ::ffff:203.0.113.10\r\n\
             Connection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(mapped_peer.status, 200);
    assert_eq!(mapped_peer.body, "203.0.113.10");

    // The upstream sees an origin-form URI and keeps Host even when the
    // client names it in `Connection`.
    let echoed = raw_http(
        relay.public_addr(),
        &format!(
            "GET /echo-request?x=1 HTTP/1.1\r\nHost: {host}\r\n\
             Connection: host, close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(echoed.status, 200);
    assert!(
        echoed.body.contains(&format!("host={host}")),
        "{:?}",
        echoed.body
    );
    assert!(
        echoed.body.contains("uri=/echo-request?x=1"),
        "{:?}",
        echoed.body
    );

    let duplicate_host = raw_http(
        relay.public_addr(),
        &format!("GET / HTTP/1.1\r\nHost: {host}\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(duplicate_host.status, 400);

    let allowed = raw_http(
        relay.internal_addr(),
        &format!(
            "GET /internal/allow-tls?domain={host} HTTP/1.1\r\nHost: relay\r\n\
             Connection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(allowed.status, 200);
    assert_eq!(allowed.body, "ok");
    let refused = raw_http(
        relay.internal_addr(),
        "GET /internal/allow-tls?domain=aaaaaaaaaaaaaaaa.relay.test HTTP/1.1\r\n\
         Host: relay\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(refused.status, 403);

    let ws_url = format!("ws://{}/socket", relay.public_addr());
    let mut request = ws_url.as_str().into_client_request().expect("a ws request");
    request
        .headers_mut()
        .insert("Host", HeaderValue::from_str(&host).expect("a host header"));
    let (mut socket, response) = tokio::time::timeout(
        Duration::from_secs(5),
        tokio_tungstenite::connect_async(request),
    )
    .await
    .expect("the upgrade answers")
    .expect("the upgrade succeeds");
    assert_eq!(response.status(), 101);
    socket
        .send(Message::Text("hello".into()))
        .await
        .expect("send over the websocket");
    let reply = tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .expect("the echo answers")
        .expect("a message arrives")
        .expect("the message is readable");
    assert_eq!(reply, Message::Text("echo:hello".into()));
    let _ = socket.close(None).await;

    let missing = get_root(relay.public_addr(), "other.example.com").await;
    assert_eq!(missing.status, 404);

    // Once the laptop disconnects, the same address answers a friendly
    // offline JSON or HTML page until it reconnects.
    client.task.abort();
    let offline = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let response = raw_http(
                relay.public_addr(),
                &format!(
                    "GET /api/host/config HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
                ),
            )
            .await;
            if response.status == 503 {
                break response;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the offline JSON answer arrives");
    assert!(offline.headers.contains("content-type: application/json"));
    let body: serde_json::Value = serde_json::from_str(&offline.body).expect("offline JSON");
    assert_eq!(body["error"].as_str(), Some("offline"));

    let offline_health = raw_http(
        relay.public_addr(),
        &format!("GET /healthz HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(offline_health.status, 503);
    assert_ne!(offline_health.body, "ok");
    let offline_auth = raw_http(
        relay.public_addr(),
        &format!("GET /v1/auth-info HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(offline_auth.status, 503);

    let page = raw_http(
        relay.public_addr(),
        &format!(
            "GET / HTTP/1.1\r\nHost: {host}\r\nAccept: text/html\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(page.status, 503);
    assert!(page.headers.contains("text/html"));
    assert!(page.body.contains("Your computer is offline"));
    assert!(page.body.contains("你的电脑当前离线"));

    relay.shutdown().await;
}

#[tokio::test]
async fn replacement_and_token_limits_are_honoured() {
    let dir = tempfile::tempdir().expect("tempdir");
    let generated = generate_token("alice", 1).expect("a token is generated");
    let tokens_path = dir.path().join("tokens.toml");
    std::fs::write(&tokens_path, &generated.entry).expect("write tokens.toml");
    let mut config = base_config();
    config.token = None;
    config.tokens_file = Some(tokens_path);
    let relay = start(config).await.expect("the relay starts");

    let key_a = dir.path().join("a.key");
    let mut one = spawn_client(
        key_a.clone(),
        relay_url(relay.public_addr()),
        Some(&generated.token),
        static_router("one"),
    );
    wait_status(&mut one.statuses, ClientStatus::Connected).await;
    let host_a = format!("{}.relay.test", one.slug);
    assert_eq!(get_root(relay.public_addr(), &host_a).await.body, "one");

    // The same laptop reconnecting replaces its old tunnel; a token capped at
    // one active tunnel must not count the replaced session twice.
    let mut two = spawn_client(
        key_a.clone(),
        relay_url(relay.public_addr()),
        Some(&generated.token),
        static_router("two"),
    );
    wait_status(&mut two.statuses, ClientStatus::Connected).await;
    one.task.abort();
    assert_eq!(get_root(relay.public_addr(), &host_a).await.body, "two");

    // A different laptop using the same single-tunnel token is refused.
    let key_b = dir.path().join("b.key");
    let slug_b = RelayIdentity::load_or_create(&key_b)
        .expect("the second identity is created")
        .slug;
    let mut other = spawn_client(
        key_b,
        relay_url(relay.public_addr()),
        Some(&generated.token),
        static_router("other"),
    );
    wait_status(&mut other.statuses, ClientStatus::Disconnected).await;
    let refused = raw_http(
        relay.internal_addr(),
        &format!(
            "GET /internal/allow-tls?domain={slug_b}.relay.test HTTP/1.1\r\nHost: relay\r\n\
             Connection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(refused.status, 403);
    other.task.abort();

    // A wrong token stops the client for good instead of retrying.
    let mut wrong = spawn_client(
        dir.path().join("c.key"),
        relay_url(relay.public_addr()),
        Some("wrong-token"),
        static_router("never"),
    );
    wait_status(&mut wrong.statuses, ClientStatus::AuthFailed).await;
    let outcome = tokio::time::timeout(Duration::from_secs(5), wrong.task)
        .await
        .expect("the auth failure returns promptly")
        .expect("the client task joins")
        .expect("an auth failure is not an identity error");
    assert_eq!(outcome, ClientOutcome::AuthFailed);

    two.task.abort();
    relay.shutdown().await;
}

#[tokio::test]
async fn auth_mode_off_accepts_a_tokenless_tunnel() {
    let mut config = base_config();
    config.auth_mode = AuthMode::Off;
    config.token = None;
    let relay = start(config).await.expect("the relay starts");
    let dir = tempfile::tempdir().expect("tempdir");
    let mut client = spawn_client(
        dir.path().join("relay.key"),
        relay_url(relay.public_addr()),
        None,
        static_router("open"),
    );
    wait_status(&mut client.statuses, ClientStatus::Connected).await;
    let host = format!("{}.relay.test", client.slug);
    assert_eq!(get_root(relay.public_addr(), &host).await.body, "open");
    client.task.abort();
    relay.shutdown().await;
}

#[tokio::test]
async fn a_handshake_protocol_error_retries_instead_of_stopping() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a fake relay listener");
    let addr = listener.local_addr().expect("a fake relay address");
    let router = Router::new().route(
        "/v1/tunnel",
        get(|ws: WebSocketUpgrade| async move {
            ws.on_upgrade(|mut socket| async move {
                let refused = HandshakeMessage::Error {
                    code: ERROR_PROTOCOL.to_owned(),
                    message: "the auth message did not arrive in time".to_owned(),
                };
                let text = serde_json::to_string(&refused).expect("an error frame");
                let _ = socket.send(WsMessage::Text(text.into())).await;
                let _ = socket.send(WsMessage::Close(None)).await;
            })
        }),
    );
    let fake = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let mut client = spawn_client(
        dir.path().join("relay.key"),
        relay_url(addr),
        None,
        Router::new(),
    );
    wait_status(&mut client.statuses, ClientStatus::Disconnected).await;
    tokio::task::yield_now().await;
    assert!(
        !client.task.is_finished(),
        "a transient protocol error keeps the client retrying instead of stopping"
    );
    client.task.abort();
    fake.abort();
}

#[tokio::test]
async fn a_slow_upload_is_not_cut_off_while_it_makes_progress() {
    let mut config = base_config();
    config.auth_mode = AuthMode::Off;
    config.token = None;
    config.set_response_header_timeout_for_test(Duration::from_millis(400));
    let relay = start(config).await.expect("the relay starts");
    let dir = tempfile::tempdir().expect("tempdir");
    let mut client = spawn_client(
        dir.path().join("relay.key"),
        relay_url(relay.public_addr()),
        None,
        local_router(),
    );
    wait_status(&mut client.statuses, ClientStatus::Connected).await;
    let host = format!("{}.relay.test", client.slug);

    // Chunks arrive every 50ms; the upload takes ~600ms, longer than the 400ms
    // stall limit, so a fixed total-upload timeout would still cut it off.
    let payload = vec![b'x'; 13 * 1024];
    let uploaded = slow_upload(
        relay.public_addr(),
        &host,
        &payload,
        1024,
        Duration::from_millis(50),
    )
    .await;
    assert_eq!(uploaded.status, 200, "{:?}", uploaded.body);
    assert_eq!(uploaded.body, format!("uploaded:{}", payload.len()));

    // A regression to the previous 30s fixed timeout fails here after 5s
    // instead of hanging the suite for 30 seconds.
    let stalled = tokio::time::timeout(
        Duration::from_secs(5),
        stalled_upload(relay.public_addr(), &host),
    )
    .await
    .expect("the stalled upload answers within 5 seconds");
    assert_eq!(stalled.status, 504, "{:?}", stalled.body);

    client.task.abort();
    relay.shutdown().await;
}

#[tokio::test]
async fn a_trickle_upload_is_cut_off_at_the_total_header_wait_ceiling() {
    let mut config = base_config();
    config.auth_mode = AuthMode::Off;
    config.token = None;
    config.set_response_header_timeout_for_test(Duration::from_millis(500));
    config.set_max_request_header_wait_for_test(Duration::from_millis(900));
    let relay = start(config).await.expect("the relay starts");
    let dir = tempfile::tempdir().expect("tempdir");
    let mut client = spawn_client(
        dir.path().join("relay.key"),
        relay_url(relay.public_addr()),
        None,
        local_router(),
    );
    wait_status(&mut client.statuses, ClientStatus::Connected).await;
    let host = format!("{}.relay.test", client.slug);

    // Chunks keep arriving every 50ms (well inside the 500ms stall timeout so
    // CI scheduler jitter cannot trip it early), yet the total upload exceeds
    // the 900ms ceiling and is cut off.
    let payload = vec![b't'; 40 * 1024];
    let started = tokio::time::Instant::now();
    let trickle = tokio::time::timeout(
        Duration::from_secs(5),
        slow_upload(
            relay.public_addr(),
            &host,
            &payload,
            1024,
            Duration::from_millis(50),
        ),
    )
    .await
    .expect("the trickle upload is cut off promptly");
    assert_eq!(trickle.status, 504, "{:?}", trickle.body);
    assert!(
        started.elapsed() >= Duration::from_millis(750),
        "the stall timeout should renew before the total upload ceiling trips: {:?}",
        started.elapsed()
    );

    client.task.abort();
    relay.shutdown().await;
}

#[tokio::test]
async fn concurrent_full_load_streams_close_without_breaking_the_tunnel() {
    let mut config = base_config();
    config.auth_mode = AuthMode::Off;
    config.token = None;
    config.limits.max_streams_per_tunnel = 2;
    let relay = start(config).await.expect("the relay starts");
    let dir = tempfile::tempdir().expect("tempdir");

    let (started_tx, mut started_rx) = mpsc::unbounded_channel::<()>();
    let (gate_tx, gate_rx) = watch::channel(false);
    let router = Router::new().route(
        "/gated",
        get(move || {
            let started = started_tx.clone();
            let mut gate = gate_rx.clone();
            async move {
                let _ = started.send(());
                let _ = gate.wait_for(|released| *released).await;
                "released"
            }
        }),
    );
    let mut client = spawn_client(
        dir.path().join("relay.key"),
        relay_url(relay.public_addr()),
        None,
        router,
    );
    wait_status(&mut client.statuses, ClientStatus::Connected).await;
    let host = format!("{}.relay.test", client.slug);
    let addr = relay.public_addr();
    let request = format!("GET /gated HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    let spawn_request =
        |request: String| tokio::spawn(async move { raw_http(addr, &request).await });
    let first = spawn_request(request.clone());
    let second = spawn_request(request.clone());
    tokio::time::timeout(Duration::from_secs(5), async {
        started_rx.recv().await.expect("the first stream starts");
        started_rx.recv().await.expect("the second stream starts");
    })
    .await
    .expect("both full-load streams reach the tunnel");

    let busy = raw_http(addr, &request).await;
    assert_eq!(busy.status, 503);
    assert!(busy.headers.contains("retry-after"));

    gate_tx.send(true).expect("the gate opens");
    for handle in [first, second] {
        let response = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("a gated stream finishes")
            .expect("the request task joins");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, "released");
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let response = raw_http(addr, &request).await;
        if response.status == 200 {
            assert_eq!(response.body, "released");
            break;
        }
        assert_eq!(response.status, 503);
        assert!(
            tokio::time::Instant::now() < deadline,
            "the tunnel never freed a stream slot"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        client.statuses.try_recv().is_err(),
        "the tunnel stayed connected across concurrent closes"
    );
    client.task.abort();
    relay.shutdown().await;
}

async fn fake_challenge_relay(
    relay_domain: impl FnOnce(SocketAddr) -> String,
) -> (
    SocketAddr,
    tokio::task::JoinHandle<()>,
    mpsc::UnboundedReceiver<String>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a fake relay listener");
    let addr = listener.local_addr().expect("a fake relay address");
    let relay_domain = relay_domain(addr);
    let (outcome_tx, outcome_rx) = mpsc::unbounded_channel();
    let router = Router::new().route(
        "/v1/tunnel",
        get(move |ws: WebSocketUpgrade| {
            let outcome_tx = outcome_tx.clone();
            let relay_domain = relay_domain.clone();
            async move {
                ws.on_upgrade(move |mut socket| async move {
                    let challenge = HandshakeMessage::Challenge {
                        nonce: encode_b64(&[7_u8; NONCE_BYTES]),
                        relay_domain,
                        protocol: PROTOCOL_VERSION,
                    };
                    let text = serde_json::to_string(&challenge).expect("an encoded challenge");
                    // A relay may send keepalive frames before its challenge;
                    // the client must skip them instead of failing the handshake.
                    let _ = socket
                        .send(WsMessage::Ping(Bytes::from_static(b"hi")))
                        .await;
                    let _ = socket
                        .send(WsMessage::Pong(Bytes::from_static(b"hi")))
                        .await;
                    if socket.send(WsMessage::Text(text.into())).await.is_err() {
                        return;
                    }
                    let outcome = loop {
                        match socket.next().await {
                            Some(Ok(WsMessage::Text(_))) => break "signed",
                            Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_))) => {}
                            _ => break "closed",
                        }
                    };
                    let _ = outcome_tx.send(outcome.to_owned());
                })
            }
        }),
    );
    let fake = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (addr, fake, outcome_rx)
}

#[tokio::test]
async fn a_client_refuses_to_sign_a_challenge_for_another_relay_domain() {
    let (addr, fake, mut outcomes) = fake_challenge_relay(|_| "other.example.com".to_owned()).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let relay_url =
        Url::parse(&format!("http://localhost:{}/", addr.port())).expect("a localhost relay URL");
    let client = spawn_client(dir.path().join("relay.key"), relay_url, None, Router::new());
    let outcome = tokio::time::timeout(Duration::from_secs(5), outcomes.recv())
        .await
        .expect("the fake relay sees the first attempt")
        .expect("an outcome");
    assert_eq!(
        outcome, "closed",
        "the client closes without signing a foreign challenge"
    );
    client.task.abort();
    fake.abort();
}

#[tokio::test]
async fn a_client_signs_a_challenge_for_its_configured_relay_host() {
    let (addr, fake, mut outcomes) =
        fake_challenge_relay(|addr| format!("localhost:{}", addr.port())).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let relay_url =
        Url::parse(&format!("http://localhost:{}/", addr.port())).expect("a localhost relay URL");
    let client = spawn_client(dir.path().join("relay.key"), relay_url, None, Router::new());
    let outcome = tokio::time::timeout(Duration::from_secs(5), outcomes.recv())
        .await
        .expect("the fake relay sees the first attempt")
        .expect("an outcome");
    assert_eq!(
        outcome, "signed",
        "the client signs a challenge for its configured relay host"
    );
    client.task.abort();
    fake.abort();
}

#[tokio::test]
async fn shutdown_does_not_wait_on_idle_keep_alive_connections() {
    let mut config = base_config();
    config.auth_mode = AuthMode::Off;
    config.token = None;
    let relay = start(config).await.expect("the relay starts");
    let mut stream = TcpStream::connect(relay.public_addr())
        .await
        .expect("connect to relay");
    stream
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: relay.test\r\n\r\n")
        .await
        .expect("write request");
    let mut seen = Vec::new();
    let mut buffer = [0_u8; 256];
    while !seen.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut buffer).await.expect("read response");
        assert!(read > 0, "the response head arrives");
        seen.extend_from_slice(&buffer[..read]);
    }
    assert!(seen.windows(15).any(|window| window == b"HTTP/1.1 200 OK"));

    // The keep-alive socket stays open; graceful shutdown closes the idle
    // connection immediately instead of waiting out the 5-second grace.
    tokio::time::timeout(Duration::from_secs(2), relay.shutdown())
        .await
        .expect("shutdown does not wait for the full grace on idle keep-alives");
}

#[tokio::test]
async fn shutdown_drains_an_active_request_before_closing_tunnels() {
    let mut config = base_config();
    config.auth_mode = AuthMode::Off;
    config.token = None;
    let relay = start(config).await.expect("the relay starts");
    let dir = tempfile::tempdir().expect("tempdir");
    let (started_tx, mut started_rx) = mpsc::unbounded_channel::<()>();
    let router = Router::new().route(
        "/delayed",
        get(move || {
            let started = started_tx.clone();
            async move {
                let _ = started.send(());
                tokio::time::sleep(Duration::from_millis(200)).await;
                "done"
            }
        }),
    );
    let mut client = spawn_client(
        dir.path().join("relay.key"),
        relay_url(relay.public_addr()),
        None,
        router,
    );
    wait_status(&mut client.statuses, ClientStatus::Connected).await;
    let host = format!("{}.relay.test", client.slug);
    let addr = relay.public_addr();
    let request = format!("GET /delayed HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    let response = tokio::spawn(async move { raw_http(addr, &request).await });
    started_rx
        .recv()
        .await
        .expect("the active request reaches the local router");
    let shutting_down = tokio::spawn(relay.shutdown());

    let response = tokio::time::timeout(Duration::from_secs(3), response)
        .await
        .expect("the active request finishes during shutdown")
        .expect("the request task joins");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, "done");
    tokio::time::timeout(Duration::from_secs(3), shutting_down)
        .await
        .expect("shutdown returns after the request drains")
        .expect("the shutdown task joins");
    client.task.abort();
}

fn signing_key_from_file(path: &std::path::Path) -> ed25519_dalek::SigningKey {
    let text = std::fs::read_to_string(path).expect("read the relay key");
    let secret: [u8; 32] = decode_b64(text.trim())
        .expect("decode the relay key")
        .try_into()
        .expect("a 32-byte relay key");
    ed25519_dalek::SigningKey::from_bytes(&secret)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_refuses_a_same_slug_reconnect_without_disturbing_an_active_request() {
    let mut config = base_config();
    config.auth_mode = AuthMode::Off;
    config.token = None;
    let relay = start(config).await.expect("the relay starts");
    let dir = tempfile::tempdir().expect("tempdir");
    let key_path = dir.path().join("relay.key");
    let slug = RelayIdentity::load_or_create(&key_path)
        .expect("the identity is created")
        .slug;
    let (started_tx, mut started_rx) = mpsc::unbounded_channel::<()>();
    let (gate_tx, gate_rx) = watch::channel(false);
    let router = Router::new().route(
        "/delayed",
        get(move || {
            let started = started_tx.clone();
            let mut gate = gate_rx.clone();
            async move {
                let _ = started.send(());
                let _ = gate.wait_for(|released| *released).await;
                "done"
            }
        }),
    );
    let mut client = spawn_client(
        key_path.clone(),
        relay_url(relay.public_addr()),
        None,
        router,
    );
    wait_status(&mut client.statuses, ClientStatus::Connected).await;
    let host = format!("{slug}.relay.test");
    let addr = relay.public_addr();
    let request = format!("GET /delayed HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    let active = tokio::spawn(async move { raw_http(addr, &request).await });
    started_rx
        .recv()
        .await
        .expect("the active request reaches the local router");

    // A same-slug reconnect starts its tunnel handshake before shutdown and
    // sends Auth only after the relay is already draining.
    let (mut second, response) = tokio::time::timeout(
        Duration::from_secs(5),
        tokio_tungstenite::connect_async(format!("ws://{addr}/v1/tunnel")),
    )
    .await
    .expect("the second tunnel connects")
    .expect("the second tunnel upgrades");
    assert_eq!(response.status(), 101);
    let challenge = tokio::time::timeout(Duration::from_secs(5), second.next())
        .await
        .expect("the challenge arrives")
        .expect("a challenge frame")
        .expect("a readable challenge");
    let (nonce, relay_domain) = match match challenge {
        Message::Text(text) => {
            serde_json::from_str::<HandshakeMessage>(text.as_str()).expect("challenge JSON")
        }
        other => panic!("unexpected challenge frame: {other:?}"),
    } {
        HandshakeMessage::Challenge {
            nonce,
            relay_domain,
            ..
        } => (nonce, relay_domain),
        other => panic!("unexpected handshake message: {other:?}"),
    };
    let nonce = decode_b64(&nonce).expect("the nonce is base64url");
    let signing_key = signing_key_from_file(&key_path);

    let shutting_down = tokio::spawn(relay.shutdown());
    // The public listener closes only after shutdown has marked the registry.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if TcpStream::connect(addr).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the public listener stops accepting during shutdown");

    let (pubkey, signature) = sign_auth(&signing_key, &nonce, &relay_domain);
    let auth = HandshakeMessage::Auth {
        pubkey,
        signature,
        protocol: PROTOCOL_VERSION,
    };
    second
        .send(Message::Text(
            serde_json::to_string(&auth).expect("auth JSON").into(),
        ))
        .await
        .expect("send the pending auth");
    let answer = tokio::time::timeout(Duration::from_secs(5), second.next())
        .await
        .expect("the reconnect answer arrives")
        .expect("an answer frame")
        .expect("a readable answer");
    let answer: HandshakeMessage = match answer {
        Message::Text(text) => serde_json::from_str(text.as_str()).expect("answer JSON"),
        other => panic!("unexpected answer frame: {other:?}"),
    };
    assert!(
        matches!(answer, HandshakeMessage::Error { ref code, .. } if code == ERROR_CAPACITY),
        "the reconnect is refused during shutdown: {answer:?}"
    );
    let _ = second.close(None).await;

    gate_tx.send(true).expect("the active request gate opens");
    let active = tokio::time::timeout(Duration::from_secs(3), active)
        .await
        .expect("the active request completes during the shutdown grace")
        .expect("the request task joins");
    assert_eq!(active.status, 200);
    assert_eq!(active.body, "done");
    tokio::time::timeout(Duration::from_secs(3), shutting_down)
        .await
        .expect("shutdown returns after draining")
        .expect("the shutdown task joins");
    client.task.abort();
}
