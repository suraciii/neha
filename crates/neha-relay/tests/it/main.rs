//! End-to-end relay tests: a real relay server, a real tunnel client, and a
//! local HTTP/WebSocket router standing in for `neha serve`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use axum::extract::ws::{Message as WsMessage, WebSocketUpgrade};
use axum::http::HeaderValue;
use axum::http::header::CONTENT_TYPE;
use axum::response::Response;
use axum::routing::get;
use futures_util::{SinkExt as _, StreamExt as _};
use hyper_util::rt::TokioIo;
use neha_relay::client::{
    ClientOptions, ClientOutcome, ClientStatus, RelayIdentity, StreamFuture, run_client,
};
use neha_relay::config::{AuthMode, Config, generate_token};
use neha_relay::protocol::{ERROR_PROTOCOL, HandshakeMessage};
use neha_relay::server::start;
use neha_relay::tunnel::TunnelStream;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt as _;
use url::Url;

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
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await.expect("read response");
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

fn local_router() -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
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
