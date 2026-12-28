//! Routing, signing, replay, cache, and cold-Space behavior through real TCP.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::IntoResponse;
use axum::response::Response;
use futures_util::StreamExt as _;
use neha::cluster::GatewaySignature;
use neha::id::Id;
use neha_gateway::{ClusterNode, ClusterSnapshot, SpacePlacement};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::{Message as ClientMessage, Role};
use uuid::Uuid;

use crate::support::*;

#[derive(Clone, Debug)]
struct Recorded {
    method: String,
    target: String,
    headers: HeaderMap,
    body: Vec<u8>,
}

async fn record(requests: &Arc<Mutex<Vec<Recorded>>>, request: Request<Body>) -> Recorded {
    let method = request.method().to_string();
    let target = request.uri().path_and_query().map_or_else(
        || request.uri().path().to_owned(),
        |value| value.as_str().to_owned(),
    );
    let headers = request.headers().clone();
    let body = axum::body::to_bytes(request.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap()
        .to_vec();
    let recorded = Recorded {
        method,
        target,
        headers,
        body,
    };
    requests.lock().unwrap().push(recorded.clone());
    recorded
}

fn misdirected(owner: &str) -> Response {
    Response::builder()
        .status(StatusCode::MISDIRECTED_REQUEST)
        .header(OWNER_HEADER, owner)
        .body(Body::empty())
        .unwrap()
}

/// Reserves a port that no other test can take and that refuses connections.
///
/// Dropping a bound `TcpListener` leaves the port free: another routing test
/// starting its own server between the drop and the gateway's connect would
/// turn the expected connection failure into a request served by a stranger.
/// A bound socket that never listens keeps the port reserved for this test and
/// still answers every connect attempt with `ECONNREFUSED`.
fn refused_addr() -> (socket2::Socket, SocketAddr) {
    let socket =
        reserve_refused(SocketAddr::from(([127, 0, 0, 1], 0))).expect("a free ephemeral port");
    let address = socket.local_addr().unwrap().as_socket().unwrap();
    (socket, address)
}

/// Binds `address` without listening, so connects are refused and no other
/// listener can take the port.
fn reserve_refused(address: SocketAddr) -> std::io::Result<socket2::Socket> {
    let domain = if address.is_ipv4() {
        socket2::Domain::IPV4
    } else {
        socket2::Domain::IPV6
    };
    let socket = socket2::Socket::new(domain, socket2::Type::STREAM, Some(socket2::Protocol::TCP))?;
    socket.bind(&address.into())?;
    Ok(socket)
}

async fn get_response(gateway: SocketAddr, host: &str, path: &str) -> (StatusCode, String) {
    let response = crate::http_client()
        .get(format!("http://{gateway}{path}"))
        .header("host", host)
        .send()
        .await
        .unwrap();
    (response.status(), response.text().await.unwrap())
}

fn single_origin_config(root_upstream: SocketAddr) -> neha_gateway::Config {
    neha_gateway::Config {
        domain: DOMAIN.to_owned(),
        root_upstreams: vec![root_upstream.to_string()],
        single_space_address: Some("default".to_owned()),
        public_pages_origin: None,
        local_compute_pools: vec!["default".to_owned()],
        compute_pool_gateways: HashMap::new(),
        pool_only: false,
        allow_custom_space_domains: false,
        secret: SECRET.to_vec(),
        trusted_proxies: Vec::new(),
        connect_timeout: Duration::from_millis(750),
        response_header_timeout: Duration::from_secs(30),
        refresh_interval: Duration::from_secs(300),
        websocket_idle_timeout: Duration::from_secs(300),
        unknown_rate_limit: 2,
        unknown_rate_window: Duration::from_secs(10),
        cold_wake_timeout: Duration::from_secs(2),
    }
}

const OWNER_HEADER: &str = "x-neha-owner-addr";

#[tokio::test(flavor = "multi_thread")]
async fn a_bodyless_421_validates_the_owner_and_retries_once() {
    let old_requests = Arc::new(Mutex::new(Vec::new()));
    let new_requests = Arc::new(Mutex::new(Vec::new()));
    let old_handle = Arc::clone(&old_requests);
    let new_state = Arc::clone(&new_requests);
    let new = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&new_state);
        async move {
            record(&state, request).await;
            (StatusCode::OK, "new owner")
        }
    }))
    .await;
    let new_addr = new.addr.to_string();
    let old = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&old_handle);
        let owner = new_addr.clone();
        async move {
            record(&state, request).await;
            misdirected(&owner)
        }
    }))
    .await;
    let snapshot = snapshot(
        vec![node(old.addr, false), node(new.addr, false)],
        vec![placement(SPACE.parse().unwrap(), Some(old.addr))],
    );
    let (gateway, _directory, _roots) = gateway(vec![], snapshot).await;
    let client = crate::http_client();
    let response = client
        .get(format!("http://{}/api/socket?x=1&x=2", gateway.addr))
        .header("host", "Space.Neha.Example:7337")
        .header("x-neha-gateway-signature", "forged")
        .header("x-neha-owner-addr", "127.0.0.1:9")
        .header("x-forwarded-for", "203.0.113.9")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get(OWNER_HEADER).is_none());
    assert_eq!(response.text().await.unwrap(), "new owner");
    assert_eq!(old_requests.lock().unwrap().len(), 1);
    assert_eq!(new_requests.lock().unwrap().len(), 1);
    let forwarded = new_requests.lock().unwrap()[0].clone();
    assert_eq!(forwarded.method, "GET");
    assert_eq!(forwarded.target, "/api/socket?x=1&x=2");
    assert_eq!(
        forwarded.headers.get("host").unwrap(),
        "Space.Neha.Example:7337"
    );
    assert_eq!(
        forwarded.headers.get("x-forwarded-for").unwrap(),
        "127.0.0.1"
    );
    assert!(forwarded.headers.get(OWNER_HEADER).is_none());
    let signature = GatewaySignature::new(SECRET);
    assert!(
        signature.verify(
            "GET",
            "/api/socket?x=1&x=2",
            "Space.Neha.Example:7337",
            forwarded
                .headers
                .get("x-neha-gateway-signature")
                .unwrap()
                .to_str()
                .unwrap()
        )
    );

    // The validated owner is cached, so the stale directory is not used again.
    client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(old_requests.lock().unwrap().len(), 1);
    assert_eq!(new_requests.lock().unwrap().len(), 2);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forged_owner_address_is_never_contacted() {
    let evil_requests = Arc::new(Mutex::new(Vec::new()));
    let evil_state = Arc::clone(&evil_requests);
    let _evil = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&evil_state);
        async move {
            record(&state, request).await;
            StatusCode::OK.into_response()
        }
    }))
    .await;
    let owner = server(Router::new().fallback(|request: Request<Body>| async move {
        let _ = request;
        (
            StatusCode::MISDIRECTED_REQUEST,
            [(OWNER_HEADER, "127.0.0.1:9")],
        )
            .into_response()
    }))
    .await;
    let new_requests = Arc::new(Mutex::new(Vec::new()));
    let new_state = Arc::clone(&new_requests);
    let new_owner = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&new_state);
        async move {
            record(&state, request).await;
            (StatusCode::OK, "new owner")
        }
    }))
    .await;
    let id: Id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(owner.addr, false)],
        vec![placement(id, Some(owner.addr))],
    );
    let (gateway, directory, _roots) = gateway(vec![], initial).await;
    gateway.set_misdirected_refresh_cooldown_for_test(Duration::ZERO);
    // The owner has already lost the Space, so it answers before the routing
    // snapshot catches up. The forged address is never a live Pod.
    directory.set(snapshot(
        vec![node(owner.addr, false), node(new_owner.addr, false)],
        vec![placement(id, Some(new_owner.addr))],
    ));
    let response = crate::http_client()
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "new owner");
    assert!(evil_requests.lock().unwrap().is_empty());
    assert_eq!(new_requests.lock().unwrap().len(), 1);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_streamed_post_body_is_not_replayed_after_421() {
    let old_requests = Arc::new(Mutex::new(Vec::new()));
    let new_requests = Arc::new(Mutex::new(Vec::new()));
    let old_state = Arc::clone(&old_requests);
    let new_state = Arc::clone(&new_requests);
    let new = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&new_state);
        async move {
            record(&state, request).await;
            StatusCode::OK.into_response()
        }
    }))
    .await;
    let new_addr = new.addr.to_string();
    let old = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&old_state);
        let owner = new_addr.clone();
        async move {
            record(&state, request).await;
            misdirected(&owner)
        }
    }))
    .await;
    let snapshot = snapshot(
        vec![node(old.addr, false), node(new.addr, false)],
        vec![placement(SPACE.parse().unwrap(), Some(old.addr))],
    );
    let (gateway, _directory, _roots) = gateway(vec![], snapshot).await;
    let response = crate::http_client()
        .post(format!("http://{}/api/chats/chat/files", gateway.addr))
        .header("host", "space.neha.example")
        .body(vec![7_u8; 1024 * 1024])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    assert_eq!(old_requests.lock().unwrap().len(), 1);
    assert_eq!(old_requests.lock().unwrap()[0].body.len(), 1024 * 1024);
    assert!(new_requests.lock().unwrap().is_empty());
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn expect_continue_can_retry_before_the_body_is_sent() {
    let old_requests = Arc::new(Mutex::new(Vec::new()));
    let new_requests = Arc::new(Mutex::new(Vec::new()));
    let old_state = Arc::clone(&old_requests);
    let new_state = Arc::clone(&new_requests);
    let new = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&new_state);
        async move {
            let recorded = record(&state, request).await;
            assert_eq!(recorded.body, vec![9_u8; 128 * 1024]);
            StatusCode::OK.into_response()
        }
    }))
    .await;
    let new_addr = new.addr.to_string();
    let old = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&old_state);
        let owner = new_addr.clone();
        async move {
            state.lock().unwrap().push(Recorded {
                method: request.method().to_string(),
                target: request.uri().to_string(),
                headers: request.headers().clone(),
                body: Vec::new(),
            });
            misdirected(&owner)
        }
    }))
    .await;
    let snapshot = snapshot(
        vec![node(old.addr, false), node(new.addr, false)],
        vec![placement(SPACE.parse().unwrap(), Some(old.addr))],
    );
    let (gateway, _directory, _roots) = gateway(vec![], snapshot).await;
    let response = crate::http_client()
        .post(format!("http://{}/api/chats/chat/files", gateway.addr))
        .header("host", "space.neha.example")
        .header("expect", "100-continue")
        .body(vec![9_u8; 128 * 1024])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(old_requests.lock().unwrap().len(), 1);
    assert!(old_requests.lock().unwrap()[0].body.is_empty());
    assert!(
        old_requests.lock().unwrap()[0]
            .headers
            .contains_key(axum::http::header::EXPECT)
    );
    assert_eq!(new_requests.lock().unwrap().len(), 1);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn expect_continue_retry_does_not_require_a_second_backend_handshake() {
    let new_requests = Arc::new(Mutex::new(Vec::new()));
    let new_state = Arc::clone(&new_requests);
    let new = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&new_state);
        async move {
            if request.headers().contains_key(axum::http::header::EXPECT) {
                return StatusCode::EXPECTATION_FAILED.into_response();
            }
            let recorded = record(&state, request).await;
            assert_eq!(recorded.body, vec![9_u8; 128 * 1024]);
            StatusCode::OK.into_response()
        }
    }))
    .await;
    let new_addr = new.addr.to_string();
    let old = server(Router::new().fallback(move |request: Request<Body>| {
        let owner = new_addr.clone();
        async move {
            let _ = request;
            misdirected(&owner)
        }
    }))
    .await;
    let snapshot = snapshot(
        vec![node(old.addr, false), node(new.addr, false)],
        vec![placement(SPACE.parse().unwrap(), Some(old.addr))],
    );
    let (gateway, _directory, _roots) = gateway(vec![], snapshot).await;
    let response = crate::http_client()
        .post(format!("http://{}/api/chats/chat/files", gateway.addr))
        .header("host", "space.neha.example")
        .header("expect", "100-continue")
        .body(vec![9_u8; 128 * 1024])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(new_requests.lock().unwrap().len(), 1);
    assert!(
        new_requests.lock().unwrap()[0]
            .headers
            .get(axum::http::header::EXPECT)
            .is_none()
    );
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn upstream_100_continue_then_421_is_not_replayed() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let new_requests = Arc::new(AtomicUsize::new(0));
    let new_state = Arc::clone(&new_requests);
    let new = server(Router::new().fallback(move |_request: Request<Body>| {
        let state = Arc::clone(&new_state);
        async move {
            state.fetch_add(1, Ordering::SeqCst);
            StatusCode::OK
        }
    }))
    .await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let old_addr = listener.local_addr().unwrap();
    let old_requests = Arc::new(AtomicUsize::new(0));
    let old_state = Arc::clone(&old_requests);
    let new_addr = new.addr.to_string();
    let old_task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        old_state.fetch_add(1, Ordering::SeqCst);
        let mut request = Vec::new();
        let mut buffer = [0_u8; 1024];
        while !request.ends_with(b"\r\n\r\n") {
            let read = socket.read(&mut buffer).await.unwrap();
            assert!(read > 0, "the Gateway sends a request head");
            request.extend_from_slice(&buffer[..read]);
        }
        let response = format!(
            "HTTP/1.1 100 Continue\r\n\r\n\
             HTTP/1.1 421 Misdirected Request\r\n\
             X-Neha-Owner-Addr: {new_addr}\r\n\
             Content-Length: 0\r\nConnection: close\r\n\r\n"
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
        let _ = socket.read(&mut [0_u8; 1]).await;
    });
    let snapshot = snapshot(
        vec![node(old_addr, false), node(new.addr, false)],
        vec![placement(SPACE.parse().unwrap(), Some(old_addr))],
    );
    let (gateway, _directory, _roots) = gateway(Vec::new(), snapshot).await;
    let mut client = tokio::net::TcpStream::connect(gateway.addr).await.unwrap();
    client
        .write_all(
            b"POST /api/upload HTTP/1.1\r\n\
              Host: space.neha.example\r\n\
              Expect: 100-continue\r\n\
              Content-Length: 128\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(5), async {
        let mut response = Vec::new();
        client.read_to_end(&mut response).await.unwrap();
        String::from_utf8(response).unwrap()
    })
    .await
    .expect("the Gateway answers the original 421");
    let final_response = response
        .strip_prefix("HTTP/1.1 100 Continue\r\n\r\n")
        .unwrap_or(&response);
    assert!(final_response.starts_with("HTTP/1.1 421"), "{response}");
    assert_eq!(old_requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        new_requests.load(Ordering::SeqCst),
        0,
        "an upstream 100 Continue closes the replay window"
    );
    tokio::time::timeout(Duration::from_secs(5), old_task)
        .await
        .expect("the original backend finishes")
        .unwrap();
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn root_requests_rotate_and_unknown_subdomains_expire_on_refresh() {
    let first = server(Router::new().fallback(|| async { "first" })).await;
    let second = server(Router::new().fallback(|| async { "second" })).await;
    let space = server(Router::new().fallback(|| async { "space" })).await;
    let (gateway, directory, _roots) = gateway(
        vec![first, second],
        snapshot(vec![node(space.addr, false)], Vec::new()),
    )
    .await;
    let client = crate::http_client();
    for expected in ["first", "second", "first", "second"] {
        let text = client
            .get(format!("http://{}/", gateway.addr))
            .header("host", DOMAIN)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(text, expected);
    }
    for _ in 0..2 {
        let status = client
            .get(format!("http://{}/", gateway.addr))
            .header("host", "space.neha.example")
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let status = client
        .get(format!("http://{}/", gateway.addr))
        .header("host", "SPACE.NEHA.EXAMPLE:7337")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    directory.set(snapshot(
        vec![node(space.addr, false)],
        vec![placement(Id::new(), Some(space.addr))],
    ));
    gateway.refresh().await.unwrap();
    let status = client
        .get(format!("http://{}/", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::OK);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unplaced_single_origin_default_is_unavailable() {
    let host = server(Router::new().fallback(|| async { "host" })).await;
    let snapshot = snapshot_at(
        "default",
        Vec::new(),
        vec![placement(SPACE.parse().unwrap(), None)],
    );
    let (gateway, _directory, _roots) = single_space_gateway(vec![host], snapshot).await;
    let status = crate::http_client()
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_single_origin_owner_move_retries_the_default_with_the_validated_owner() {
    let old_requests = Arc::new(Mutex::new(Vec::new()));
    let new_requests = Arc::new(Mutex::new(Vec::new()));
    let old_state = Arc::clone(&old_requests);
    let new_state = Arc::clone(&new_requests);
    let new = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&new_state);
        async move {
            record(&state, request).await;
            "new owner"
        }
    }))
    .await;
    let new_addr = new.addr.to_string();
    let old = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&old_state);
        let owner = new_addr.clone();
        async move {
            record(&state, request).await;
            misdirected(&owner)
        }
    }))
    .await;
    let snapshot = snapshot_at(
        "default",
        vec![node(old.addr, false), node(new.addr, false)],
        vec![placement(SPACE.parse().unwrap(), Some(old.addr))],
    );
    let host = server(Router::new().fallback(|| async { "host" })).await;
    let (gateway, _directory, _roots) = single_space_gateway(vec![host], snapshot).await;
    let text = crate::http_client()
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(text, "new owner");
    assert_eq!(old_requests.lock().unwrap().len(), 1);
    assert_eq!(new_requests.lock().unwrap().len(), 1);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cold_space_wakes_the_hrw_node_and_cold_control_does_not_activate_it() {
    let first_count = Arc::new(Mutex::new(0_u32));
    let second_count = Arc::new(Mutex::new(0_u32));
    let first_state = Arc::clone(&first_count);
    let second_state = Arc::clone(&second_count);
    let first = server(Router::new().fallback(move |request: Request<Body>| {
        let count = Arc::clone(&first_state);
        async move {
            *count.lock().unwrap() += 1;
            if request.uri().path().ends_with("/wake") {
                StatusCode::NO_CONTENT.into_response()
            } else {
                StatusCode::OK.into_response()
            }
        }
    }))
    .await;
    let second = server(Router::new().fallback(move |request: Request<Body>| {
        let count = Arc::clone(&second_state);
        async move {
            *count.lock().unwrap() += 1;
            if request.uri().path().ends_with("/wake") {
                StatusCode::NO_CONTENT.into_response()
            } else {
                StatusCode::OK.into_response()
            }
        }
    }))
    .await;
    let nodes = vec![node(first.addr, false), node(second.addr, false)];
    let selected = neha_gateway::rendezvous::select(SPACE, "default", &nodes)
        .unwrap()
        .addr;
    let snapshot = snapshot(nodes, vec![placement(SPACE.parse().unwrap(), None)]);
    let (gateway, _directory, _roots) = gateway_with_options(
        vec![],
        snapshot,
        vec!["127.0.0.1/32".parse().unwrap()],
        std::time::Duration::from_secs(300),
    )
    .await;
    let target = format!("/internal/spaces/{SPACE}/freeze");
    let signature = GatewaySignature::new(SECRET).sign("POST", &target, "gateway.internal:7337");
    let status = crate::http_client()
        .post(format!("http://{}{target}", gateway.addr))
        .header("host", "gateway.internal:7337")
        .header("x-neha-gateway-signature", signature)
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::NO_CONTENT);
    let total = *first_count.lock().unwrap() + *second_count.lock().unwrap();
    assert_eq!(total, 0, "cold control must not wake or forward");

    let status = crate::http_client()
        .post(format!("http://{}{target}", gateway.addr))
        .header("host", "gateway.internal:7337")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::FORBIDDEN);

    crate::http_client()
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    let total = *first_count.lock().unwrap() + *second_count.lock().unwrap();
    assert_eq!(total, 2, "one wake and one forwarded request");
    assert_eq!(
        if selected == first.addr {
            *first_count.lock().unwrap()
        } else {
            *second_count.lock().unwrap()
        },
        2
    );

    // A successful cold wake caches the owner so the next request skips wake.
    let status = crate::http_client()
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::OK);
    let total = *first_count.lock().unwrap() + *second_count.lock().unwrap();
    assert_eq!(
        total, 3,
        "cached wake owner serves follow-up without re-waking"
    );
    gateway.shutdown().await;
}

/// A Gateway that started before its Space Pod registered membership must
/// refresh the node snapshot before waking a cold Space instead of returning
/// 503.
#[tokio::test(flavor = "multi_thread")]
async fn a_cold_public_space_refreshes_membership_for_a_newly_registered_pod() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let request_state = Arc::clone(&requests);
    let backend = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&request_state);
        async move {
            let recorded = record(&state, request).await;
            if recorded.target.ends_with("/wake") {
                StatusCode::NO_CONTENT.into_response()
            } else {
                (StatusCode::OK, "cold owner").into_response()
            }
        }
    }))
    .await;
    let id: Id = SPACE.parse().unwrap();
    let initial = snapshot(Vec::new(), vec![placement(id, None)]);
    let (gateway, directory, _roots) = gateway(vec![], initial).await;
    directory.set(snapshot(
        vec![node(backend.addr, false)],
        vec![placement(id, None)],
    ));

    assert_eq!(
        get_response(gateway.addr, "space.neha.example", "/api/me").await,
        (StatusCode::OK, "cold owner".to_owned())
    );
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2, "one wake and one forwarded request");
        assert!(requests[0].target.ends_with("/wake"));
        assert_eq!(requests[1].target, "/api/me");
    }
    assert_eq!(directory.reads(), 2, "startup plus one owner refresh");
    assert_eq!(
        directory.address_reads(),
        2,
        "one lookup plus one fresh lookup"
    );
    gateway.shutdown().await;
}

/// When the placement already names an Owner Pod that the startup snapshot
/// missed, resolving it refreshes membership and forwards directly to it.
#[tokio::test(flavor = "multi_thread")]
async fn a_public_space_resolves_a_new_pod_owner_after_membership_refresh() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let request_state = Arc::clone(&requests);
    let backend = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&request_state);
        async move {
            record(&state, request).await;
            (StatusCode::OK, "owner").into_response()
        }
    }))
    .await;
    let id: Id = SPACE.parse().unwrap();
    let (gateway, directory, _roots) = gateway(vec![], snapshot(Vec::new(), Vec::new())).await;
    directory.set(snapshot(
        vec![node(backend.addr, false)],
        vec![placement(id, Some(backend.addr))],
    ));

    assert_eq!(
        get_response(gateway.addr, "space.neha.example", "/api/me").await,
        (StatusCode::OK, "owner".to_owned())
    );
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1, "the resolved owner needs no wake");
        assert_eq!(requests[0].target, "/api/me");
    }
    assert_eq!(directory.reads(), 2, "startup plus one owner refresh");
    assert_eq!(
        directory.address_reads(),
        2,
        "one lookup plus one fresh lookup"
    );
    gateway.shutdown().await;
}

/// If membership stays empty after the owner refresh, the request still fails
/// with 503 and the owner-refresh cooldown prevents a directory-read storm.
#[tokio::test(flavor = "multi_thread")]
async fn a_cold_public_space_without_any_pod_returns_503_without_a_refresh_storm() {
    let id: Id = SPACE.parse().unwrap();
    let (gateway, directory, _roots) =
        gateway(vec![], snapshot(Vec::new(), vec![placement(id, None)])).await;
    gateway.set_owner_refresh_cooldown_for_test(Duration::from_secs(300));

    for _ in 0..2 {
        assert_eq!(
            get_response(gateway.addr, "space.neha.example", "/api/me")
                .await
                .0,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    assert_eq!(directory.reads(), 2, "startup plus one owner refresh");
    assert_eq!(
        directory.address_reads(),
        2,
        "one lookup plus one fresh lookup"
    );
    gateway.shutdown().await;
}

/// Internal control still finds a disabled Space by id, refreshes missing
/// membership for its owner, and keeps cold control from waking anything.
#[tokio::test(flavor = "multi_thread")]
async fn internal_control_by_id_refreshes_missing_nodes_for_a_disabled_space() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let request_state = Arc::clone(&requests);
    let backend = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&request_state);
        async move {
            record(&state, request).await;
            StatusCode::OK.into_response()
        }
    }))
    .await;
    let disabled = Id::new();
    let cold = ClusterSnapshot {
        active: HashMap::new(),
        by_id: HashMap::from([(
            disabled,
            SpacePlacement {
                id: disabled,
                owner: None,
                owner_pod: None,
                active: false,
                compute_pool: "default".to_owned(),
            },
        )]),
        nodes: Vec::new(),
    };
    let (gateway, directory, _roots) = gateway_with_options(
        vec![],
        cold,
        vec!["127.0.0.1/32".parse().unwrap()],
        Duration::from_secs(300),
    )
    .await;
    let client = crate::http_client();
    let target = format!("/internal/spaces/{disabled}/freeze");
    let signed = GatewaySignature::new(SECRET).sign("POST", &target, "gateway.internal:7337");
    let status = client
        .post(format!("http://{}{target}", gateway.addr))
        .header("host", "gateway.internal:7337")
        .header("x-neha-gateway-signature", signed.clone())
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "cold disabled Space stays drainable without waking a Pod"
    );
    assert!(requests.lock().unwrap().is_empty());
    assert_eq!(directory.id_reads(), 2, "lookup plus fresh lookup");

    directory.set(ClusterSnapshot {
        active: HashMap::new(),
        by_id: HashMap::from([(
            disabled,
            SpacePlacement {
                id: disabled,
                owner: Some(backend.addr),
                owner_pod: None,
                active: false,
                compute_pool: "default".to_owned(),
            },
        )]),
        nodes: vec![node(backend.addr, false)],
    });
    let status = client
        .post(format!("http://{}{target}", gateway.addr))
        .header("host", "gateway.internal:7337")
        .header("x-neha-gateway-signature", signed)
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::OK);
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, target);
    }
    assert_eq!(
        directory.id_reads(),
        3,
        "the stale by-id placement is refreshed"
    );
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_failure_refreshes_once_and_retries_only_a_changed_owner() {
    let new_requests = Arc::new(Mutex::new(Vec::new()));
    let new_state = Arc::clone(&new_requests);
    let new = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&new_state);
        async move {
            record(&state, request).await;
            (StatusCode::OK, "new owner")
        }
    }))
    .await;
    let (_refused, dead_addr) = refused_addr();
    let id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(dead_addr, false), node(new.addr, false)],
        vec![placement(id, Some(dead_addr))],
    );
    let (gateway, directory, _roots) = gateway(Vec::new(), initial).await;
    let client = crate::http_client();
    let reads = directory.reads();

    let response = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(directory.reads(), reads + 1, "refresh once per failure");
    assert!(new_requests.lock().unwrap().is_empty());

    directory.set(snapshot(
        vec![node(dead_addr, false), node(new.addr, false)],
        vec![placement(id, Some(new.addr))],
    ));
    let response = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "new owner");
    assert_eq!(directory.reads(), reads + 2, "one refresh for each failure");
    {
        let requests = new_requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            1,
            "replay the original request exactly once"
        );
        assert_eq!(requests[0].target, "/api/me");
    }
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_failure_refreshes_to_a_cold_space_and_wakes_once() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let request_state = Arc::clone(&requests);
    let backend = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&request_state);
        async move {
            let recorded = record(&state, request).await;
            if recorded.target.ends_with("/wake") {
                StatusCode::NO_CONTENT.into_response()
            } else {
                (StatusCode::OK, "cold owner").into_response()
            }
        }
    }))
    .await;
    let (_refused, dead_addr) = refused_addr();
    let id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(dead_addr, false), node(backend.addr, false)],
        vec![placement(id, Some(dead_addr))],
    );
    let (gateway, directory, _roots) = gateway(Vec::new(), initial).await;
    let client = crate::http_client();
    // Prime the address cache with the dead owner so the measured request
    // still exercises the connection-failure refresh before waking cold.
    let priming = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(priming.status(), StatusCode::BAD_GATEWAY);
    directory.set(snapshot(
        vec![node(backend.addr, false)],
        vec![placement(id, None)],
    ));
    let reads = directory.reads();

    let response = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "cold owner");
    assert_eq!(directory.reads(), reads + 1, "refresh once per failure");
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2, "one wake and one replayed request");
        assert_eq!(requests[0].target, format!("/internal/spaces/{id}/wake"));
        assert_eq!(requests[1].target, "/api/me");
    }
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_retry_keeps_the_single_421_retry() {
    let final_requests = Arc::new(Mutex::new(Vec::new()));
    let final_state = Arc::clone(&final_requests);
    let final_owner = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&final_state);
        async move {
            record(&state, request).await;
            (StatusCode::OK, "final owner")
        }
    }))
    .await;
    let final_addr = final_owner.addr.to_string();
    let middle_requests = Arc::new(Mutex::new(Vec::new()));
    let middle_state = Arc::clone(&middle_requests);
    let middle = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&middle_state);
        let owner = final_addr.clone();
        async move {
            record(&state, request).await;
            misdirected(&owner)
        }
    }))
    .await;
    let (_refused, dead_addr) = refused_addr();
    let id = SPACE.parse().unwrap();
    let nodes = vec![
        node(dead_addr, false),
        node(middle.addr, false),
        node(final_owner.addr, false),
    ];
    let initial = snapshot(nodes.clone(), vec![placement(id, Some(dead_addr))]);
    let (gateway, directory, _roots) = gateway(Vec::new(), initial).await;
    let client = crate::http_client();
    // Prime the address cache with the dead owner so the measured request
    // fails over through the connection retry before its single 421 retry.
    let priming = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(priming.status(), StatusCode::BAD_GATEWAY);
    directory.set(snapshot(nodes, vec![placement(id, Some(middle.addr))]));
    let reads = directory.reads();

    let response = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "final owner");
    assert_eq!(
        directory.reads(),
        reads + 1,
        "a 421 naming a live Pod is the zero-read fast path"
    );
    assert_eq!(middle_requests.lock().unwrap().len(), 1);
    assert_eq!(final_requests.lock().unwrap().len(), 1);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_retry_does_not_replay_a_forged_421_owner() {
    let final_requests = Arc::new(Mutex::new(Vec::new()));
    let final_state = Arc::clone(&final_requests);
    let final_owner = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&final_state);
        async move {
            record(&state, request).await;
            (StatusCode::OK, "final owner")
        }
    }))
    .await;
    let (_refused, dead_addr) = refused_addr();
    let id: Id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(dead_addr, false)],
        vec![placement(id, Some(dead_addr))],
    );
    let (gateway, directory, _roots) = gateway(Vec::new(), initial).await;
    gateway.set_misdirected_refresh_cooldown_for_test(Duration::ZERO);
    let client = crate::http_client();
    // Prime the address cache with the dead owner so the measured request
    // still starts with a connection failure before the replayed 421.
    let priming = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(priming.status(), StatusCode::BAD_GATEWAY);

    // The Pod that answers the replayed request has already lost the Space and
    // reports a forged owner; the directory knows the real new owner.
    let directory_for_middle = Arc::clone(&directory);
    let replacement = snapshot(
        vec![node(final_owner.addr, false)],
        vec![placement(id, Some(final_owner.addr))],
    );
    let middle = server(Router::new().fallback(move |request: Request<Body>| {
        let directory = Arc::clone(&directory_for_middle);
        let replacement = replacement.clone();
        async move {
            let _ = request;
            directory.set(replacement);
            misdirected("127.0.0.1:9")
        }
    }))
    .await;
    directory.set(snapshot(
        vec![node(middle.addr, false)],
        vec![placement(id, Some(middle.addr))],
    ));
    let reads = directory.reads();

    let response = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "final owner");
    assert_eq!(
        directory.reads(),
        reads + 2,
        "one read re-routes the dead owner, one read resolves the forged 421"
    );
    {
        let requests = final_requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, "/api/me");
    }
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_retry_replays_expect_continue_without_a_second_handshake() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let request_state = Arc::clone(&requests);
    let backend = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&request_state);
        async move {
            let recorded = record(&state, request).await;
            if recorded.headers.contains_key(axum::http::header::EXPECT) {
                StatusCode::EXPECTATION_FAILED.into_response()
            } else {
                (StatusCode::OK, "uploaded").into_response()
            }
        }
    }))
    .await;
    let (_refused, dead_addr) = refused_addr();
    let id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(dead_addr, false), node(backend.addr, false)],
        vec![placement(id, Some(dead_addr))],
    );
    let (gateway, directory, _roots) = gateway(Vec::new(), initial).await;
    let client = crate::http_client();
    // Prime the address cache with the dead owner so the measured request
    // replays the 100-continue body after a connection refresh.
    let priming = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(priming.status(), StatusCode::BAD_GATEWAY);
    directory.set(snapshot(
        vec![node(backend.addr, false)],
        vec![placement(id, Some(backend.addr))],
    ));
    let reads = directory.reads();
    let body = vec![9_u8; 128 * 1024];

    let response = client
        .post(format!("http://{}/api/upload", gateway.addr))
        .header("host", "space.neha.example")
        .header("expect", "100-continue")
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "uploaded");
    assert_eq!(directory.reads(), reads + 1);
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, "/api/upload");
        assert_eq!(requests[0].body, body);
        assert!(!requests[0].headers.contains_key(axum::http::header::EXPECT));
    }
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_http_error_does_not_refresh_or_replay() {
    let requests = Arc::new(Mutex::new(0_u32));
    let request_state = Arc::clone(&requests);
    let owner = server(Router::new().fallback(move |_request: Request<Body>| {
        let state = Arc::clone(&request_state);
        async move {
            *state.lock().unwrap() += 1;
            StatusCode::SERVICE_UNAVAILABLE
        }
    }))
    .await;
    let id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(owner.addr, false)],
        vec![placement(id, Some(owner.addr))],
    );
    let (gateway, directory, _roots) = gateway(Vec::new(), initial).await;
    let client = crate::http_client();
    let reads = directory.reads();
    // Prime the address cache while the owner still answers HTTP errors;
    // neither that response nor the measured one may refresh the directory.
    let priming = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(priming.status(), StatusCode::SERVICE_UNAVAILABLE);
    *requests.lock().unwrap() = 0;
    directory.set(snapshot(Vec::new(), vec![placement(id, None)]));

    let response = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        directory.reads(),
        reads,
        "an HTTP response is not a dead connection"
    );
    assert_eq!(*requests.lock().unwrap(), 1, "do not replay an Owner error");
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_subdomain_limits_use_the_forwarded_client_address() {
    let (gateway, _directory, _roots) = gateway_with_options(
        vec![],
        snapshot(Vec::new(), Vec::new()),
        vec!["127.0.0.1/32".parse().unwrap()],
        std::time::Duration::from_secs(300),
    )
    .await;
    let client = crate::http_client();
    for client_ip in ["203.0.113.1", "203.0.113.1", "203.0.113.2", "203.0.113.2"] {
        let status = client
            .get(format!("http://{}/", gateway.addr))
            .header("host", "missing.neha.example")
            .header("x-forwarded-for", client_ip)
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, StatusCode::NOT_FOUND, "{client_ip}");
    }
    let status = client
        .get(format!("http://{}/", gateway.addr))
        .header("host", "missing.neha.example")
        .header("x-forwarded-for", "203.0.113.1")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subdomain_miss_refreshes_before_it_returns_not_found() {
    let backend = server(Router::new().fallback(|| async { "new space" })).await;
    let (gateway, directory, _roots) = gateway(vec![], snapshot(Vec::new(), Vec::new())).await;
    let client = crate::http_client();
    let status = client
        .get(format!("http://{}/", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::NOT_FOUND);
    directory.set(snapshot(
        vec![node(backend.addr, false)],
        vec![placement(Id::new(), Some(backend.addr))],
    ));
    gateway.refresh().await.unwrap();
    let text = client
        .get(format!("http://{}/", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(text, "new space");
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_subdomain_is_negatively_cached_until_refresh_finds_it() {
    let backend = server(Router::new().fallback(|| async { "new space" })).await;
    let (gateway, directory, _roots) = gateway(vec![], snapshot(Vec::new(), Vec::new())).await;
    let client = crate::http_client();
    for _ in 0..2 {
        let status = client
            .get(format!("http://{}/", gateway.addr))
            .header("host", "space.neha.example")
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    assert_eq!(
        directory.address_reads(),
        1,
        "the negative hit must not read PostgreSQL"
    );
    assert_eq!(
        directory.reads(),
        1,
        "a negative public miss does not refresh the membership snapshot"
    );
    directory.set(snapshot(
        vec![node(backend.addr, false)],
        vec![placement(Id::new(), Some(backend.addr))],
    ));
    gateway.refresh().await.unwrap();
    assert_eq!(directory.reads(), 2);
    let text = client
        .get(format!("http://{}/", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(text, "new space");
    assert_eq!(directory.address_reads(), 2);
    gateway.shutdown().await;
}

/// Public address lookups are served from the placement cache until their TTL
/// expires, then read from the directory again.
#[tokio::test(flavor = "multi_thread")]
async fn address_lookups_are_cached_until_the_placement_ttl_expires() {
    let first = server(Router::new().fallback(|| async { "first" })).await;
    let second = server(Router::new().fallback(|| async { "second" })).await;
    let id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(first.addr, false), node(second.addr, false)],
        vec![placement(id, Some(first.addr))],
    );
    let (gateway, directory, _roots) = gateway(vec![], initial).await;
    for _ in 0..3 {
        assert_eq!(
            get_response(gateway.addr, "space.neha.example", "/api/me").await,
            (StatusCode::OK, "first".to_owned())
        );
    }
    assert_eq!(
        directory.address_reads(),
        1,
        "a single address lookup serves repeated requests"
    );

    directory.set(snapshot(
        vec![node(first.addr, false), node(second.addr, false)],
        vec![placement(id, Some(second.addr))],
    ));
    assert_eq!(
        get_response(gateway.addr, "space.neha.example", "/api/me").await,
        (StatusCode::OK, "first".to_owned()),
        "the cached placement survives a directory update inside the TTL"
    );
    assert_eq!(directory.address_reads(), 1);

    gateway.age_space_cache_for_test(Duration::from_secs(31));
    assert_eq!(
        get_response(gateway.addr, "space.neha.example", "/api/me").await,
        (StatusCode::OK, "second".to_owned())
    );
    assert_eq!(
        directory.address_reads(),
        2,
        "an expired placement is read from the directory again"
    );
    gateway.shutdown().await;
}

/// SingleOrigin routes through the same address lookup cache using the
/// configured `"default"` address.
#[tokio::test(flavor = "multi_thread")]
async fn single_origin_default_uses_the_address_lookup_cache() {
    let first = server(Router::new().fallback(|| async { "first" })).await;
    let second = server(Router::new().fallback(|| async { "second" })).await;
    let host = server(Router::new().fallback(|| async { "host" })).await;
    let id = SPACE.parse().unwrap();
    let initial = snapshot_at(
        "default",
        vec![node(first.addr, false), node(second.addr, false)],
        vec![placement(id, Some(first.addr))],
    );
    let (gateway, directory, _roots) = single_space_gateway(vec![host], initial).await;
    gateway.pause_refresh_for_test();
    assert_eq!(
        get_response(gateway.addr, DOMAIN, "/api/me").await,
        (StatusCode::OK, "first".to_owned())
    );
    assert_eq!(directory.address_reads(), 1);
    assert_eq!(
        get_response(gateway.addr, DOMAIN, "/api/me").await,
        (StatusCode::OK, "first".to_owned())
    );
    assert_eq!(directory.address_reads(), 1);

    directory.set(snapshot_at(
        "default",
        vec![node(first.addr, false), node(second.addr, false)],
        vec![placement(id, Some(second.addr))],
    ));
    assert_eq!(
        get_response(gateway.addr, DOMAIN, "/api/me").await,
        (StatusCode::OK, "first".to_owned()),
        "the default placement is cached until it expires"
    );
    gateway.age_space_cache_for_test(Duration::from_secs(31));
    assert_eq!(
        get_response(gateway.addr, DOMAIN, "/api/me").await,
        (StatusCode::OK, "second".to_owned())
    );
    assert_eq!(directory.address_reads(), 2);
    gateway.shutdown().await;
}

/// The SingleOrigin browser shell stays on the Host root until the default
/// Space has an owner, then routes to that owner.
#[tokio::test(flavor = "multi_thread")]
async fn single_origin_shell_falls_back_to_the_host_until_the_default_has_an_owner() {
    let host = server(Router::new().fallback(|| async { "host shell" })).await;
    let owner = server(Router::new().fallback(|| async { "space shell" })).await;
    let id = SPACE.parse().unwrap();
    let initial = snapshot_at(
        "default",
        vec![node(owner.addr, false)],
        vec![placement(id, None)],
    );
    let (gateway, directory, _roots) = single_space_gateway(vec![host], initial).await;
    assert_eq!(
        get_response(gateway.addr, DOMAIN, "/").await,
        (StatusCode::OK, "host shell".to_owned())
    );
    directory.set(snapshot_at(
        "default",
        vec![node(owner.addr, false)],
        vec![placement(id, Some(owner.addr))],
    ));
    gateway.age_space_cache_for_test(Duration::from_secs(31));
    assert_eq!(
        get_response(gateway.addr, DOMAIN, "/").await,
        (StatusCode::OK, "space shell".to_owned())
    );
    gateway.shutdown().await;
}

/// The OAuth client metadata document is a Space protocol path, so a cold
/// default Space is woken and answers it instead of the Host root returning
/// 404.
#[tokio::test(flavor = "multi_thread")]
async fn single_origin_cold_default_serves_the_space_oauth_client_metadata() {
    let host_hits = Arc::new(AtomicUsize::new(0));
    let host_state = Arc::clone(&host_hits);
    let host = server(Router::new().fallback(move || {
        let state = Arc::clone(&host_state);
        async move {
            state.fetch_add(1, Ordering::SeqCst);
            (StatusCode::NOT_FOUND, "host 404")
        }
    }))
    .await;
    let metadata_path = "/.well-known/neha-oauth-client/0123456789abcdef.json";
    let space_requests = Arc::new(Mutex::new(Vec::new()));
    let space_state = Arc::clone(&space_requests);
    let space = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&space_state);
        async move {
            let path = request.uri().path().to_owned();
            if path.ends_with("/wake") {
                return StatusCode::NO_CONTENT.into_response();
            }
            state.lock().unwrap().push(path);
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"client_name":"Neha"}"#))
                .unwrap()
        }
    }))
    .await;
    let id = SPACE.parse().unwrap();
    let initial = snapshot_at(
        "default",
        vec![node(space.addr, false)],
        vec![placement(id, None)],
    );
    let (gateway, _directory, _roots) = single_space_gateway(vec![host], initial).await;
    let response = crate::http_client()
        .get(format!(
            "http://{gateway}{metadata_path}",
            gateway = gateway.addr
        ))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "application/json"
    );
    assert_eq!(response.text().await.unwrap(), r#"{"client_name":"Neha"}"#);
    assert_eq!(
        *space_requests.lock().unwrap(),
        vec![metadata_path.to_owned()],
        "the accessed default Space serves the metadata document"
    );
    assert_eq!(
        host_hits.load(Ordering::SeqCst),
        0,
        "the Host root never receives the metadata request"
    );
    gateway.shutdown().await;
}

/// A directory whose first membership refresh blocks until the test releases it.
struct GatedDirectory {
    placement: SpacePlacement,
    nodes_reads: AtomicUsize,
    address_reads: AtomicUsize,
    started: Notify,
    release: tokio::sync::watch::Sender<bool>,
}

impl GatedDirectory {
    fn new(placement: SpacePlacement) -> (Arc<Self>, tokio::sync::watch::Receiver<bool>) {
        let (release, receiver) = tokio::sync::watch::channel(false);
        let directory = Arc::new(Self {
            placement,
            nodes_reads: AtomicUsize::new(0),
            address_reads: AtomicUsize::new(0),
            started: Notify::new(),
            release,
        });
        (directory, receiver)
    }

    fn nodes_reads(&self) -> usize {
        self.nodes_reads.load(Ordering::SeqCst)
    }

    fn address_reads(&self) -> usize {
        self.address_reads.load(Ordering::SeqCst)
    }
}

impl neha_gateway::ClusterDirectory for GatedDirectory {
    fn nodes_snapshot(
        &self,
    ) -> futures_util::future::BoxFuture<
        '_,
        Result<Vec<neha_gateway::ClusterNode>, neha_gateway::DirectoryError>,
    > {
        let read = self.nodes_reads.fetch_add(1, Ordering::SeqCst);
        let started = &self.started;
        let mut release = self.release.subscribe();
        Box::pin(async move {
            if read > 0 {
                started.notify_one();
                let _ = release.wait_for(|released| *released).await;
            }
            Ok(Vec::new())
        })
    }

    fn lookup_space_by_address<'a>(
        &'a self,
        _address: &'a str,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<Option<SpacePlacement>, neha_gateway::DirectoryError>,
    > {
        self.address_reads.fetch_add(1, Ordering::SeqCst);
        let placement = self.placement.clone();
        Box::pin(async move { Ok(Some(placement)) })
    }

    fn lookup_space_by_id(
        &self,
        _id: Id,
    ) -> futures_util::future::BoxFuture<
        '_,
        Result<Option<SpacePlacement>, neha_gateway::DirectoryError>,
    > {
        let placement = self.placement.clone();
        Box::pin(async move { Ok(Some(placement)) })
    }
}

/// A slow membership refresh is single-flight for concurrent waiters and is
/// not repeated inside the completion-based owner-refresh cooldown, even when
/// the first read outlives a zero cooldown.
#[tokio::test(flavor = "multi_thread")]
async fn slow_membership_refresh_is_single_flight_and_cooled_down() {
    let host = server(Router::new().fallback(|| async { "host shell" })).await;
    let id: Id = SPACE.parse().unwrap();
    let (directory, _release) = GatedDirectory::new(placement(id, None));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = neha_gateway::serve_with_directory(
        single_origin_config(host.addr),
        listener,
        directory.clone(),
    )
    .await
    .unwrap();
    // Zero cooldown makes the completed-at single-flight check observable: any
    // waiter that queries again after the slow read can never be hidden by the
    // cooldown window.
    gateway.set_owner_refresh_cooldown_for_test(Duration::ZERO);
    let client = crate::http_client();
    let requests: Vec<_> = (0..4)
        .map(|_| {
            let client = client.clone();
            let gateway_addr = gateway.addr;
            tokio::spawn(async move {
                client
                    .get(format!("http://{gateway_addr}/"))
                    .header("host", DOMAIN)
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap()
            })
        })
        .collect();
    tokio::time::timeout(Duration::from_secs(5), directory.started.notified())
        .await
        .expect("the first request enters nodes_snapshot");
    tokio::time::timeout(Duration::from_secs(5), async {
        while gateway.refresh_waiters_for_test() != requests.len() - 1 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the remaining requests wait for the membership refresh");
    directory.release.send_replace(true);
    for request in requests {
        assert_eq!(request.await.unwrap(), "host shell");
    }
    assert_eq!(
        directory.nodes_reads(),
        2,
        "startup plus one membership refresh for the whole concurrent wave"
    );
    assert_eq!(directory.address_reads(), 1, "one fresh placement lookup");

    gateway.set_owner_refresh_cooldown_for_test(Duration::from_secs(300));
    assert_eq!(
        get_response(gateway.addr, DOMAIN, "/").await,
        (StatusCode::OK, "host shell".to_owned())
    );
    assert_eq!(
        directory.nodes_reads(),
        2,
        "a request inside the completion cooldown reuses the refresh"
    );
    assert_eq!(directory.address_reads(), 1);
    gateway.shutdown().await;
}

/// A missing default Space goes through the same owner-refresh cooldown as a
/// cold one, so root shell requests cannot amplify into one refresh per hit.
#[tokio::test(flavor = "multi_thread")]
async fn single_origin_shell_missing_default_uses_the_owner_refresh_cooldown() {
    let host = server(Router::new().fallback(|| async { "host shell" })).await;
    let directory = Arc::new(neha_gateway::MemoryDirectory::default());
    directory.set(snapshot_at("default", Vec::new(), Vec::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = neha_gateway::serve_with_directory(
        single_origin_config(host.addr),
        listener,
        directory.clone(),
    )
    .await
    .unwrap();
    gateway.set_owner_refresh_cooldown_for_test(Duration::from_secs(300));
    for _ in 0..2 {
        assert_eq!(
            get_response(gateway.addr, DOMAIN, "/").await,
            (StatusCode::OK, "host shell".to_owned())
        );
    }
    assert_eq!(directory.reads(), 2, "startup plus one owner refresh");
    assert_eq!(directory.address_reads(), 1, "one fresh lookup");
    gateway.shutdown().await;
}

/// A cached Owner that is absent from the current membership snapshot must
/// fall back to the Host root instead of routing toward a missing Pod.
#[tokio::test(flavor = "multi_thread")]
async fn single_origin_shell_falls_back_to_host_for_an_owner_missing_from_membership() {
    let host = server(Router::new().fallback(|| async { "host shell" })).await;
    let owner_requests = Arc::new(AtomicUsize::new(0));
    let owner_state = Arc::clone(&owner_requests);
    let owner = server(Router::new().fallback(move || {
        let state = Arc::clone(&owner_state);
        async move {
            state.fetch_add(1, Ordering::SeqCst);
            "space shell"
        }
    }))
    .await;
    let id = SPACE.parse().unwrap();
    let directory = Arc::new(neha_gateway::MemoryDirectory::default());
    directory.set(snapshot_at(
        "default",
        Vec::new(),
        vec![placement(id, Some(owner.addr))],
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = neha_gateway::serve_with_directory(
        single_origin_config(host.addr),
        listener,
        directory.clone(),
    )
    .await
    .unwrap();
    assert_eq!(
        get_response(gateway.addr, DOMAIN, "/").await,
        (StatusCode::OK, "host shell".to_owned())
    );
    assert_eq!(owner_requests.load(Ordering::SeqCst), 0);
    assert_eq!(directory.reads(), 2, "startup plus one owner refresh");
    assert_eq!(directory.address_reads(), 1, "one fresh lookup");
    gateway.shutdown().await;
}

/// A `421` refreshes exactly the misdirected Space's address entry; another
/// cached Space keeps being served without a directory read.
#[tokio::test(flavor = "multi_thread")]
async fn a_421_refreshes_only_the_misdirected_space() {
    let old = server(Router::new().fallback(|request: Request<Body>| async move {
        if request.uri().path() == "/warm" {
            return (StatusCode::OK, "warm").into_response();
        }
        StatusCode::MISDIRECTED_REQUEST.into_response()
    }))
    .await;
    let moved = server(Router::new().fallback(|| async { "moved" })).await;
    let other = server(Router::new().fallback(|request: Request<Body>| async move {
        if request.uri().path() == "/warm" {
            return (StatusCode::OK, "warm").into_response();
        }
        (StatusCode::OK, "other").into_response()
    }))
    .await;
    let first = Id::new();
    let second = Id::new();
    let make_snapshot = |first_owner: SocketAddr, second_owner: SocketAddr| {
        let first_placement = placement(first, Some(first_owner));
        let second_placement = placement(second, Some(second_owner));
        ClusterSnapshot {
            active: HashMap::from([
                ("alpha".to_owned(), first_placement.clone()),
                ("beta".to_owned(), second_placement.clone()),
            ]),
            by_id: HashMap::from([(first, first_placement), (second, second_placement)]),
            nodes: vec![
                node(old.addr, false),
                node(moved.addr, false),
                node(other.addr, false),
            ],
        }
    };
    let (gateway, directory, _roots) = gateway(vec![], make_snapshot(old.addr, other.addr)).await;
    for host in ["alpha.neha.example", "beta.neha.example"] {
        assert_eq!(
            get_response(gateway.addr, host, "/warm").await,
            (StatusCode::OK, "warm".to_owned())
        );
    }
    assert_eq!(directory.address_reads(), 2);
    directory.set(make_snapshot(moved.addr, other.addr));
    let address_reads = directory.address_reads();

    assert_eq!(
        get_response(gateway.addr, "alpha.neha.example", "/api/me").await,
        (StatusCode::OK, "moved".to_owned())
    );
    assert_eq!(
        directory.address_reads(),
        address_reads + 1,
        "the misdirected Space is read again"
    );
    assert_eq!(
        get_response(gateway.addr, "beta.neha.example", "/api/me").await,
        (StatusCode::OK, "other".to_owned())
    );
    assert_eq!(
        directory.address_reads(),
        address_reads + 1,
        "an unrelated cached Space is not evicted or read again"
    );
    assert_eq!(
        get_response(gateway.addr, "alpha.neha.example", "/api/me").await,
        (StatusCode::OK, "moved".to_owned()),
        "the refreshed placement is cached"
    );
    assert_eq!(directory.address_reads(), address_reads + 1);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn inactive_spaces_allow_internal_control_without_public_routing() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let request_state = Arc::clone(&requests);
    let backend = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&request_state);
        async move {
            record(&state, request).await;
            StatusCode::OK
        }
    }))
    .await;
    let disabled = Id::new();
    let deleted = Id::new();
    let cold = ClusterSnapshot {
        active: HashMap::new(),
        by_id: HashMap::from([
            (
                disabled,
                SpacePlacement {
                    id: disabled,
                    owner: None,
                    owner_pod: None,
                    active: false,
                    compute_pool: "default".to_owned(),
                },
            ),
            (
                deleted,
                SpacePlacement {
                    id: deleted,
                    owner: None,
                    owner_pod: None,
                    active: false,
                    compute_pool: "default".to_owned(),
                },
            ),
        ]),
        nodes: vec![node(backend.addr, false)],
    };
    let (gateway, directory, _roots) = gateway_with_options(
        vec![],
        cold,
        vec!["127.0.0.1/32".parse().unwrap()],
        std::time::Duration::from_secs(300),
    )
    .await;
    let client = crate::http_client();
    let signature = GatewaySignature::new(SECRET);
    for id in [disabled, deleted] {
        let target = format!("/internal/spaces/{id}/freeze");
        let signed = signature.sign("POST", &target, "gateway.internal:7337");
        let status = client
            .post(format!("http://{}{target}", gateway.addr))
            .header("host", "gateway.internal:7337")
            .header("x-neha-gateway-signature", signed)
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    assert!(requests.lock().unwrap().is_empty());
    assert_eq!(
        client
            .get(format!("http://{}/", gateway.addr))
            .header("host", "space.neha.example")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );

    let hot = ClusterSnapshot {
        active: HashMap::new(),
        by_id: HashMap::from([
            (
                disabled,
                SpacePlacement {
                    id: disabled,
                    owner: Some(backend.addr),
                    owner_pod: None,
                    active: false,
                    compute_pool: "default".to_owned(),
                },
            ),
            (
                deleted,
                SpacePlacement {
                    id: deleted,
                    owner: Some(backend.addr),
                    owner_pod: None,
                    active: false,
                    compute_pool: "default".to_owned(),
                },
            ),
        ]),
        nodes: vec![node(backend.addr, false)],
    };
    directory.set(hot);
    gateway.refresh().await.unwrap();
    for id in [disabled, deleted] {
        let target = format!("/internal/spaces/{id}/freeze");
        let signed = signature.sign("POST", &target, "gateway.internal:7337");
        let status = client
            .post(format!("http://{}{target}", gateway.addr))
            .header("host", "gateway.internal:7337")
            .header("x-neha-gateway-signature", signed)
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, StatusCode::OK);
    }
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].target.ends_with("/freeze"));
        assert!(requests[1].target.ends_with("/freeze"));
    }
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cold_internal_activation_forwards_the_original_request_once() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let request_state = Arc::clone(&requests);
    let backend = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&request_state);
        async move {
            record(&state, request).await;
            StatusCode::NO_CONTENT
        }
    }))
    .await;
    let id = Id::new();
    let cold = ClusterSnapshot {
        active: HashMap::new(),
        by_id: HashMap::from([(
            id,
            SpacePlacement {
                id,
                owner: None,
                owner_pod: None,
                active: false,
                compute_pool: "default".to_owned(),
            },
        )]),
        nodes: vec![node(backend.addr, false)],
    };
    let (gateway, _directory, _roots) = gateway_with_options(
        vec![],
        cold,
        vec!["127.0.0.1/32".parse().unwrap()],
        std::time::Duration::from_secs(300),
    )
    .await;
    let client = crate::http_client();
    let signature = GatewaySignature::new(SECRET);
    for action in ["wake", "unfreeze"] {
        let target = format!("/internal/spaces/{id}/{action}");
        let signed = signature.sign("POST", &target, "gateway.internal:7337");
        let status = client
            .post(format!("http://{}{target}", gateway.addr))
            .header("host", "gateway.internal:7337")
            .header("x-neha-gateway-signature", signed)
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    {
        let requests = requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            2,
            "each activation request is forwarded once"
        );
        assert!(requests[0].target.ends_with("/wake"));
        assert!(requests[1].target.ends_with("/unfreeze"));
    }
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_three_second_directory_pause_still_serves_the_cached_snapshot() {
    let backend = server(Router::new().fallback(|| async { "cached owner" })).await;
    let snapshot = snapshot(
        vec![node(backend.addr, false)],
        vec![placement(SPACE.parse().unwrap(), Some(backend.addr))],
    );
    let (gateway, _directory, _roots) = gateway(vec![], snapshot).await;
    gateway.pause_refresh_for_test();
    gateway.age_snapshot_for_test(std::time::Duration::from_secs(3));
    let client = crate::http_client();
    let response = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        client
            .get(format!("http://{}/readyz", gateway.addr))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    gateway.age_snapshot_for_test(std::time::Duration::from_secs(16));
    assert_eq!(
        client
            .get(format!("http://{}/api/me", gateway.addr))
            .header("host", "space.neha.example")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        client
            .get(format!("http://{}/readyz", gateway.addr))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_space_upstream_times_out_with_504_without_retrying() {
    use tokio::io::AsyncReadExt as _;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stalled_addr = listener.local_addr().unwrap();
    let hold = Arc::new(tokio::sync::Notify::new());
    let release = Arc::clone(&hold);
    let accept_task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0_u8; 1024];
        let _ = socket.read(&mut buf).await;
        release.notified().await;
    });

    let healthy_requests = Arc::new(Mutex::new(0_u32));
    let healthy_state = Arc::clone(&healthy_requests);
    let healthy = server(Router::new().fallback(move |_request: Request<Body>| {
        let state = Arc::clone(&healthy_state);
        async move {
            *state.lock().unwrap() += 1;
            StatusCode::OK
        }
    }))
    .await;

    let id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(stalled_addr, false), node(healthy.addr, false)],
        vec![placement(id, Some(stalled_addr))],
    );
    let (gateway, directory, _roots) =
        gateway_with_response_header_timeout(Vec::new(), initial, Duration::from_millis(150)).await;
    let client = crate::http_client();
    let request = |client: &reqwest::Client| {
        let client = client.clone();
        let gateway_addr = gateway.addr;
        async move {
            tokio::time::timeout(
                Duration::from_secs(5),
                client
                    .get(format!("http://{gateway_addr}/api/me"))
                    .header("host", "space.neha.example")
                    .send(),
            )
            .await
            .expect("the Gateway must bound stalled response headers")
            .unwrap()
        }
    };
    // Prime the address cache with the stalled owner, then move the directory
    // to the healthy owner: a timeout must not trigger a refresh or replay.
    let priming = request(&client).await;
    assert_eq!(priming.status(), StatusCode::GATEWAY_TIMEOUT);
    directory.set(snapshot(
        vec![node(healthy.addr, false)],
        vec![placement(id, Some(healthy.addr))],
    ));
    let reads = directory.reads();

    let response = request(&client).await;
    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(
        directory.reads(),
        reads,
        "a response-header timeout must not trigger a connect retry refresh"
    );
    assert_eq!(
        *healthy_requests.lock().unwrap(),
        0,
        "a timed-out request must not be replayed"
    );
    hold.notify_one();
    let _ = accept_task.await;
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_expect_continue_upstream_times_out_with_504() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stalled_addr = listener.local_addr().unwrap();
    let hold = Arc::new(tokio::sync::Notify::new());
    let release = Arc::clone(&hold);
    let accept_task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0_u8; 1024];
        let _ = socket.read(&mut buf).await;
        release.notified().await;
    });

    let id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(stalled_addr, false)],
        vec![placement(id, Some(stalled_addr))],
    );
    let (gateway, _directory, _roots) =
        gateway_with_response_header_timeout(Vec::new(), initial, Duration::from_millis(150)).await;

    let mut client = tokio::net::TcpStream::connect(gateway.addr).await.unwrap();
    client
        .write_all(
            b"POST /api/upload HTTP/1.1\r\n\
              Host: space.neha.example\r\n\
              Expect: 100-continue\r\n\
              Content-Length: 64\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(5), async {
        let mut response = Vec::new();
        client.read_to_end(&mut response).await.unwrap();
        String::from_utf8(response).unwrap()
    })
    .await
    .expect("Expect: 100-continue must not hang on a stalled backend");
    assert!(response.starts_with("HTTP/1.1 504"), "{response}");
    hold.notify_one();
    let _ = accept_task.await;
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_root_upstream_times_out_with_504() {
    use tokio::io::AsyncReadExt as _;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stalled_addr = listener.local_addr().unwrap();
    let hold = Arc::new(tokio::sync::Notify::new());
    let release = Arc::clone(&hold);
    let accept_task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0_u8; 1024];
        let _ = socket.read(&mut buf).await;
        release.notified().await;
    });

    let directory = Arc::new(neha_gateway::MemoryDirectory::default());
    directory.set(snapshot(Vec::new(), Vec::new()));
    let config = neha_gateway::Config {
        domain: DOMAIN.to_owned(),
        root_upstreams: vec![stalled_addr.to_string()],
        single_space_address: None,
        public_pages_origin: None,
        local_compute_pools: vec!["default".to_owned()],
        compute_pool_gateways: HashMap::new(),
        pool_only: false,
        allow_custom_space_domains: false,
        secret: SECRET.to_vec(),
        trusted_proxies: Vec::new(),
        connect_timeout: Duration::from_millis(750),
        response_header_timeout: Duration::from_millis(150),
        refresh_interval: Duration::from_secs(300),
        websocket_idle_timeout: Duration::from_secs(300),
        unknown_rate_limit: 2,
        unknown_rate_window: Duration::from_secs(10),
        cold_wake_timeout: Duration::from_secs(2),
    };
    let gw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = neha_gateway::serve_with_directory(config, gw_listener, directory)
        .await
        .unwrap();

    let response = tokio::time::timeout(
        Duration::from_secs(5),
        crate::http_client()
            .get(format!("http://{}/", gateway.addr))
            .header("host", DOMAIN)
            .send(),
    )
    .await
    .expect("the Gateway must bound stalled root upstreams")
    .unwrap();
    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
    hold.notify_one();
    let _ = accept_task.await;
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn active_streaming_uploads_and_responses_outlive_the_response_header_timeout() {
    use axum::body::Bytes;
    use futures_util::stream;

    let backend = server(Router::new().fallback(|request: Request<Body>| async move {
        if request.uri().path() == "/upload" {
            let bytes = axum::body::to_bytes(request.into_body(), 1024 * 1024)
                .await
                .unwrap();
            return (StatusCode::OK, bytes.len().to_string()).into_response();
        }
        let chunks = stream::unfold(0_u8, |step| async move {
            if step >= 9 {
                return None;
            }
            if step > 0 {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            Some((
                Ok::<Bytes, std::io::Error>(Bytes::from_static(b"chunk-")),
                step + 1,
            ))
        });
        Response::builder()
            .status(StatusCode::OK)
            .body(Body::from_stream(chunks))
            .unwrap()
    }))
    .await;

    let id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(backend.addr, false)],
        vec![placement(id, Some(backend.addr))],
    );
    let (gateway, _directory, _roots) =
        gateway_with_response_header_timeout(Vec::new(), initial, Duration::from_millis(250)).await;

    let upload_stream = stream::unfold(0_u8, |step| async move {
        if step >= 9 {
            return None;
        }
        if step > 0 {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        Some((
            Ok::<Bytes, std::io::Error>(Bytes::from(vec![b'a'; 1024])),
            step + 1,
        ))
    });
    let upload = crate::http_client()
        .post(format!("http://{}/upload", gateway.addr))
        .header("host", "space.neha.example")
        .body(reqwest::Body::wrap_stream(upload_stream))
        .send()
        .await
        .unwrap();
    assert_eq!(upload.status(), StatusCode::OK);
    assert_eq!(upload.text().await.unwrap(), "9216");

    let download = crate::http_client()
        .get(format!("http://{}/download", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), StatusCode::OK);
    assert_eq!(download.text().await.unwrap(), "chunk-".repeat(9));
    gateway.shutdown().await;
}

/// A Space handover makes every request to the old Pod misdirect. The Gateway
/// shares one directory read across the storm and reroutes each request.
#[tokio::test(flavor = "multi_thread")]
async fn a_misdirected_storm_shares_one_refresh_and_keeps_rerouting() {
    let stale_requests = Arc::new(AtomicUsize::new(0));
    let stale_state = Arc::clone(&stale_requests);
    let storm_barrier = Arc::new(tokio::sync::Barrier::new(4));
    let stale_barrier = Arc::clone(&storm_barrier);
    let stale = server(Router::new().fallback(move |request: Request<Body>| {
        let requests = Arc::clone(&stale_state);
        let barrier = Arc::clone(&stale_barrier);
        async move {
            if request.uri().path() == "/warm" {
                return (StatusCode::OK, "warm").into_response();
            }
            requests.fetch_add(1, Ordering::SeqCst);
            // Hold until all 4 requests reach the stale owner so none can cache
            // the replacement owner before the others hit the 421 storm.
            barrier.wait().await;
            StatusCode::MISDIRECTED_REQUEST.into_response()
        }
    }))
    .await;
    let live_requests = Arc::new(Mutex::new(Vec::new()));
    let live_state = Arc::clone(&live_requests);
    let live_wakes = Arc::new(AtomicUsize::new(0));
    let live_wake_state = Arc::clone(&live_wakes);
    let live = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&live_state);
        let wakes = Arc::clone(&live_wake_state);
        async move {
            let recorded = record(&state, request).await;
            if recorded.target.ends_with("/wake") {
                wakes.fetch_add(1, Ordering::SeqCst);
                StatusCode::NO_CONTENT.into_response()
            } else {
                (StatusCode::OK, "live").into_response()
            }
        }
    }))
    .await;
    let id: Id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(stale.addr, false), node(live.addr, false)],
        vec![placement(id, Some(stale.addr))],
    );
    let (gateway, directory, _roots) = gateway(vec![], initial).await;
    gateway.set_misdirected_refresh_cooldown_for_test(Duration::from_secs(10));
    let client = crate::http_client();
    // Warm the address cache, then verify only the single 421 refresh reads
    // the directory for this Space while the other three share its cooldown.
    let warm = client
        .get(format!("http://{}/warm", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(warm.status(), StatusCode::OK);
    // The lease now names the replacement owner; the warm request cached the
    // stale placement, so the storm still hits the old owner first.
    directory.set(snapshot(
        vec![node(stale.addr, false), node(live.addr, false)],
        vec![placement(id, Some(live.addr))],
    ));
    let reads = directory.reads();
    let address_reads = directory.address_reads();

    let responses = futures_util::future::join_all((0..4).map(|_| {
        client
            .get(format!("http://{}/api/me", gateway.addr))
            .header("host", "space.neha.example")
            .send()
    }))
    .await;
    for response in responses {
        let response = response.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.text().await.unwrap(), "live");
    }

    assert_eq!(
        stale_requests.load(Ordering::SeqCst),
        4,
        "every request reached the stale owner first"
    );
    assert_eq!(
        directory.reads(),
        reads + 1,
        "a 421 storm shares one directory read"
    );
    assert_eq!(
        directory.address_reads(),
        address_reads + 1,
        "a 421 storm shares one placement lookup"
    );
    assert_eq!(
        live_wakes.load(Ordering::SeqCst),
        0,
        "a fresh cached placement with the replacement owner needs no live wake"
    );
    {
        let requests = live_requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests.iter().all(|request| request.target == "/api/me"));
    }

    // The refreshed owner stays cached: the follow-up neither reads the
    // directory nor wakes the new owner.
    let follow_up = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(follow_up.status(), StatusCode::OK);
    assert_eq!(follow_up.text().await.unwrap(), "live");
    assert_eq!(
        directory.address_reads(),
        address_reads + 1,
        "the healed cache owner serves the follow-up without another address lookup"
    );
    assert_eq!(
        directory.reads(),
        reads + 1,
        "the follow-up needs no membership refresh"
    );
    assert_eq!(live_wakes.load(Ordering::SeqCst), 0);
    assert_eq!(live_requests.lock().unwrap().len(), 5);
    assert_eq!(stale_requests.load(Ordering::SeqCst), 4);
    gateway.shutdown().await;
}

/// A draining Pod answers a cold wake with `421`; the Gateway wakes another
/// node and forwards the request there instead of failing it.
#[tokio::test(flavor = "multi_thread")]
async fn a_cold_wake_that_misdirects_retries_another_node() {
    let first_selected = Arc::new(AtomicBool::new(false));
    let second_selected = Arc::new(AtomicBool::new(false));
    let first_state = Arc::clone(&first_selected);
    let first = server(Router::new().fallback(move |request: Request<Body>| {
        let selected = Arc::clone(&first_state);
        async move {
            if request.uri().path().ends_with("/wake") && selected.load(Ordering::SeqCst) {
                StatusCode::MISDIRECTED_REQUEST.into_response()
            } else {
                (StatusCode::OK, "first space").into_response()
            }
        }
    }))
    .await;
    let second_state = Arc::clone(&second_selected);
    let second = server(Router::new().fallback(move |request: Request<Body>| {
        let selected = Arc::clone(&second_state);
        async move {
            if request.uri().path().ends_with("/wake") && selected.load(Ordering::SeqCst) {
                StatusCode::MISDIRECTED_REQUEST.into_response()
            } else {
                (StatusCode::OK, "second space").into_response()
            }
        }
    }))
    .await;
    let nodes = vec![node(first.addr, false), node(second.addr, false)];
    let selected = neha_gateway::rendezvous::select(SPACE, "default", &nodes)
        .unwrap()
        .addr;
    if selected == first.addr {
        first_selected.store(true, Ordering::SeqCst);
    } else {
        second_selected.store(true, Ordering::SeqCst);
    }
    let id: Id = SPACE.parse().unwrap();
    let (gateway, _directory, _roots) =
        gateway(vec![], snapshot(nodes, vec![placement(id, None)])).await;

    let response = crate::http_client()
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let expected = if selected == first.addr {
        "second space"
    } else {
        "first space"
    };
    assert_eq!(response.text().await.unwrap(), expected);
    gateway.shutdown().await;
}

/// A Host Pod roll leaves its old address refusing connections for a moment.
/// A bodyless, idempotent root request must be retried once; a request with a
/// body must fail at once instead of being replayed.
#[tokio::test(flavor = "multi_thread")]
async fn a_root_connect_failure_retries_only_a_replayable_request() {
    let root = server(Router::new().fallback(|| async { "root" })).await;
    let root_addr: SocketAddr = root.addr;
    let (gateway, _directory, mut roots) =
        gateway(vec![root], snapshot(Vec::new(), Vec::new())).await;
    // Stop the Host listener and keep its address bound but not listening:
    // the gateway sees the refusal, and another test's server cannot take the
    // port while this test waits for the retry delay.
    drop(roots.remove(0));
    let release_deadline = std::time::Instant::now() + Duration::from_secs(5);
    let _refused = loop {
        match reserve_refused(root_addr) {
            Ok(socket) => break socket,
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                assert!(
                    std::time::Instant::now() < release_deadline,
                    "the stopped Host listener never released {root_addr}"
                );
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            Err(error) => panic!("cannot reserve {root_addr}: {error}"),
        }
    };

    gateway.set_root_connect_retry_delay_for_test(Duration::from_millis(300));
    let started = std::time::Instant::now();
    let status = crate::http_client()
        .get(format!("http://{}/", gateway.addr))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(
        started.elapsed() >= Duration::from_millis(250),
        "a refused root connection must wait for the one connect retry"
    );

    // A body means the first attempt may have reached the Host: never replay.
    gateway.set_root_connect_retry_delay_for_test(Duration::from_secs(10));
    let started = std::time::Instant::now();
    let status = crate::http_client()
        .post(format!("http://{}/api/host", gateway.addr))
        .header("host", DOMAIN)
        .body("payload")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a request with a body must not be replayed"
    );
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn readyz_reports_draining_while_healthz_stays_ok() {
    let (gateway, _directory, _roots) = gateway(vec![], snapshot(Vec::new(), Vec::new())).await;
    let client = crate::http_client();
    let gateway_addr = gateway.addr;
    let ready = move |path: &'static str| {
        let client = client.clone();
        async move {
            client
                .get(format!("http://{gateway_addr}{path}"))
                .send()
                .await
                .unwrap()
                .status()
        }
    };
    assert_eq!(ready("/readyz").await, StatusCode::OK);
    gateway.begin_draining_for_test();
    assert_eq!(
        ready("/readyz").await,
        StatusCode::SERVICE_UNAVAILABLE,
        "a draining Gateway must fail its readiness probe"
    );
    assert_eq!(
        ready("/healthz").await,
        StatusCode::OK,
        "the liveness probe keeps answering while draining"
    );
    gateway.shutdown().await;
}

/// Shutting the Gateway down must tell every tunnelled client to reconnect to
/// the replacement with the standard `1012` code before the listener exits.
#[tokio::test(flavor = "multi_thread")]
async fn a_websocket_tunnel_receives_1012_on_shutdown() {
    let backend = server(Router::new().route(
        "/api/socket",
        axum::routing::get(|websocket: axum::extract::WebSocketUpgrade| async move {
            websocket.on_upgrade(|mut socket| async move {
                // Stay silent and open so the close frame is the first frame.
                while socket.recv().await.is_some() {}
            })
        }),
    ))
    .await;
    let id: Id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(backend.addr, false)],
        vec![placement(id, Some(backend.addr))],
    );
    let (gateway, _directory, _roots) = gateway(vec![], initial).await;
    let mut websocket = raw_websocket(gateway.addr).await;
    let shutdown = tokio::spawn(async move { gateway.shutdown().await });

    let message = tokio::time::timeout(Duration::from_secs(5), websocket.next())
        .await
        .expect("shutdown closes the tunnel")
        .expect("the tunnel stays readable until the close frame")
        .expect("the close frame is valid");
    match message {
        ClientMessage::Close(Some(frame)) => {
            assert_eq!(u16::from(frame.code), 1012, "Service Restart close code");
        }
        other => panic!("expected a 1012 close frame, got {other:?}"),
    }
    shutdown.await.unwrap();
}

/// The `1012` close frame may only start a fresh WebSocket frame: a tunnel
/// that shuts down while the Space is mid-frame must forward the rest of that
/// frame before closing, or the client reads the close bytes as payload.
#[tokio::test(flavor = "multi_thread")]
async fn a_shutdown_close_waits_for_the_frame_in_flight() {
    // A valid unmasked text frame ("hello world") delivered in two TCP writes.
    let frame = [
        0x81_u8, 0x0B, b'h', b'e', b'l', b'l', b'o', b' ', b'w', b'o', b'r', b'l', b'd',
    ];
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let backend_addr = listener.local_addr().unwrap();
    let (first_part_sent, first_part) = tokio::sync::oneshot::channel();
    let release = Arc::new(Notify::new());
    let release_backend = Arc::clone(&release);
    let backend = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_http_headers(&mut socket).await;
        socket
            .write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
            )
            .await
            .unwrap();
        socket.write_all(&frame[..6]).await.unwrap();
        socket.flush().await.unwrap();
        first_part_sent.send(()).unwrap();
        release_backend.notified().await;
        socket.write_all(&frame[6..]).await.unwrap();
        socket.flush().await.unwrap();
        // Stay open until the Gateway drops the tunnel.
        let mut buffer = [0_u8; 64];
        let _ = socket.read(&mut buffer).await;
    });
    let id: Id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(backend_addr, false)],
        vec![placement(id, Some(backend_addr))],
    );
    let (gateway, _directory, _roots) = gateway(vec![], initial).await;
    let mut client = websocket_handshake(gateway.addr).await;

    let mut first = [0_u8; 6];
    client.read_exact(&mut first).await.unwrap();
    assert_eq!(
        first,
        frame[..6],
        "the Gateway forwards the frame header and its first payload bytes"
    );
    first_part.await.unwrap();

    let gateway_addr = gateway.addr;
    let shutdown = tokio::spawn(async move { gateway.shutdown().await });
    // Wait until the listener stopped accepting, then give the tunnel shutdown
    // time to reach the tunnel task before the frame's second half arrives.
    loop {
        if tokio::net::TcpStream::connect(gateway_addr).await.is_err() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    release.notify_one();

    let mut rest = [0_u8; 7];
    client.read_exact(&mut rest).await.unwrap();
    assert_eq!(
        rest,
        frame[6..],
        "the in-flight frame completes before the tunnel closes"
    );
    let mut close = [0_u8; 4];
    client.read_exact(&mut close).await.unwrap();
    assert_eq!(
        close,
        [0x88, 0x02, 0x03, 0xF4],
        "the tunnel ends with a 1012 close frame at a frame boundary"
    );
    shutdown.await.unwrap();
    backend.abort();
}

/// A directory whose startup membership read succeeds and every later
/// membership read fails, while its single placement stays readable.
struct FailingDirectory {
    nodes: Vec<neha_gateway::ClusterNode>,
    placement: SpacePlacement,
    reads: AtomicUsize,
}

impl neha_gateway::ClusterDirectory for FailingDirectory {
    fn nodes_snapshot(
        &self,
    ) -> futures_util::future::BoxFuture<
        '_,
        Result<Vec<neha_gateway::ClusterNode>, neha_gateway::DirectoryError>,
    > {
        let read = self.reads.fetch_add(1, Ordering::SeqCst);
        let nodes = self.nodes.clone();
        Box::pin(async move {
            if read == 0 {
                Ok(nodes)
            } else {
                Err(neha_gateway::DirectoryError(
                    "the routing directory is unavailable".to_owned(),
                ))
            }
        })
    }

    fn lookup_space_by_address<'a>(
        &'a self,
        _address: &'a str,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<Option<SpacePlacement>, neha_gateway::DirectoryError>,
    > {
        let placement = self.placement.clone();
        Box::pin(async move { Ok(Some(placement)) })
    }

    fn lookup_space_by_id(
        &self,
        _id: Id,
    ) -> futures_util::future::BoxFuture<
        '_,
        Result<Option<SpacePlacement>, neha_gateway::DirectoryError>,
    > {
        let placement = self.placement.clone();
        Box::pin(async move { Ok(Some(placement)) })
    }
}

/// A failed `421` refresh must be shared by every concurrent caller: otherwise
/// a handover storm retries a failing directory once per request.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_directory_refresh_is_shared_by_concurrent_421s() {
    let stale = server(Router::new().fallback(|request: Request<Body>| async move {
        let _ = request;
        StatusCode::MISDIRECTED_REQUEST.into_response()
    }))
    .await;
    let id: Id = SPACE.parse().unwrap();
    let directory = Arc::new(FailingDirectory {
        nodes: vec![node(stale.addr, false)],
        placement: placement(id, Some(stale.addr)),
        reads: AtomicUsize::new(0),
    });
    let config = neha_gateway::Config {
        domain: DOMAIN.to_owned(),
        root_upstreams: Vec::new(),
        single_space_address: None,
        public_pages_origin: None,
        local_compute_pools: vec!["default".to_owned()],
        compute_pool_gateways: HashMap::new(),
        pool_only: false,
        allow_custom_space_domains: false,
        secret: SECRET.to_vec(),
        trusted_proxies: Vec::new(),
        connect_timeout: Duration::from_millis(750),
        response_header_timeout: Duration::from_secs(30),
        refresh_interval: Duration::from_secs(300),
        websocket_idle_timeout: Duration::from_secs(300),
        unknown_rate_limit: 2,
        unknown_rate_window: Duration::from_secs(10),
        cold_wake_timeout: Duration::from_secs(2),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = neha_gateway::serve_with_directory(config, listener, directory.clone())
        .await
        .unwrap();
    gateway.set_misdirected_refresh_cooldown_for_test(Duration::from_secs(10));
    let reads = directory.reads.load(Ordering::SeqCst);
    assert_eq!(reads, 1, "the Gateway starts from one successful read");

    let client = crate::http_client();
    let responses = futures_util::future::join_all((0..4).map(|_| {
        client
            .get(format!("http://{}/api/me", gateway.addr))
            .header("host", "space.neha.example")
            .send()
    }))
    .await;
    for response in responses {
        assert_eq!(response.unwrap().status(), StatusCode::BAD_GATEWAY);
    }
    assert_eq!(
        directory.reads.load(Ordering::SeqCst),
        reads + 1,
        "every 421 inside the cooldown shares the one failed refresh"
    );
    gateway.shutdown().await;
}

/// Under `maxSurge: 100%`, old Pods `O1, O2, O3` drain within milliseconds of
/// each other while new Pods `N1, N2, N3` register and claim Spaces. A refresh
/// triggered by `O1` must never suppress refreshes for `O2` or `O3`, and a
/// fallback wake must exclude previously rejected Pods and walk past multiple
/// draining Pods to reach a ready replacement with zero `502`s.
#[tokio::test(flavor = "multi_thread")]
async fn simultaneous_max_surge_drains_across_three_pods_produce_zero_502s() {
    let o1_hits = Arc::new(AtomicUsize::new(0));
    let o1_hits_state = Arc::clone(&o1_hits);
    let o1 = server(Router::new().fallback(move |request: Request<Body>| {
        let hits = Arc::clone(&o1_hits_state);
        async move {
            if request.uri().path() == "/warm" {
                return (StatusCode::OK, "warm").into_response();
            }
            hits.fetch_add(1, Ordering::SeqCst);
            StatusCode::MISDIRECTED_REQUEST.into_response()
        }
    }))
    .await;
    let o1_addr = o1.addr;
    let n1 = server(Router::new().fallback(|request: Request<Body>| async move {
        if request.uri().path().ends_with("/wake") {
            StatusCode::NO_CONTENT.into_response()
        } else {
            (StatusCode::OK, "n1").into_response()
        }
    }))
    .await;
    let n2 = server(Router::new().fallback(|request: Request<Body>| async move {
        if request.uri().path().ends_with("/wake") {
            StatusCode::NO_CONTENT.into_response()
        } else {
            (StatusCode::OK, "n2").into_response()
        }
    }))
    .await;
    let n3 = server(Router::new().fallback(|request: Request<Body>| async move {
        if request.uri().path().ends_with("/wake") {
            StatusCode::NO_CONTENT.into_response()
        } else {
            (StatusCode::OK, "n3").into_response()
        }
    }))
    .await;
    let n2_addr = n2.addr.to_string();
    // O2 reports N2 in X-Neha-Owner-Addr before N2 is in the Gateway snapshot.
    let o2 = server(Router::new().fallback(move |request: Request<Body>| {
        let owner = n2_addr.clone();
        async move {
            if request.uri().path() == "/warm" {
                return (StatusCode::OK, "warm").into_response();
            }
            misdirected(&owner)
        }
    }))
    .await;
    // O3 returns a bare 421 (released Space).
    let o3 = server(Router::new().fallback(|request: Request<Body>| async move {
        if request.uri().path() == "/warm" {
            return (StatusCode::OK, "warm").into_response();
        }
        StatusCode::MISDIRECTED_REQUEST.into_response()
    }))
    .await;
    // Two more draining Pods for the wake-walk check: one points back at the
    // already-excluded O1, and the other returns a bare 421.
    let stale_o1_redirect = server(Router::new().fallback(move || {
        let owner = o1_addr.to_string();
        async move { misdirected(&owner) }
    }))
    .await;
    let stale_o3 =
        server(Router::new().fallback(|| async { StatusCode::MISDIRECTED_REQUEST })).await;

    let s1 = Id::new();
    let s2 = Id::new();
    let s3 = Id::new();
    // Pick s4 so HRW ranks both draining Pods ahead of N1, deterministically
    // forcing wake() to preserve `exclude` and walk past 2 draining candidates.
    let s4 = loop {
        let candidate = Id::new();
        let text = candidate.to_string();
        let s_n1 = neha_gateway::rendezvous::score(&text, n1.addr);
        let s_r1 = neha_gateway::rendezvous::score(&text, stale_o1_redirect.addr);
        let s_r3 = neha_gateway::rendezvous::score(&text, stale_o3.addr);
        if s_n1 < s_r1 && s_n1 < s_r3 {
            break candidate;
        }
    };
    let make_snapshot = |nodes, spaces: Vec<(&str, SpacePlacement)>| {
        let mut active = HashMap::new();
        let mut by_id = HashMap::new();
        for (addr, space) in spaces {
            active.insert(addr.to_owned(), space.clone());
            by_id.insert(space.id, space);
        }
        ClusterSnapshot {
            active,
            by_id,
            nodes,
        }
    };

    let initial = make_snapshot(
        vec![
            node(o1.addr, false),
            node(o2.addr, false),
            node(o3.addr, false),
        ],
        vec![
            ("s1", placement(s1, Some(o1.addr))),
            ("s2", placement(s2, Some(o2.addr))),
            ("s3", placement(s3, Some(o3.addr))),
            ("s4", placement(s4, Some(o1.addr))),
        ],
    );
    let (gateway, directory, _roots) = gateway(vec![], initial).await;
    // Use a long cooldown so any global cooldown across Pods/Spaces would fail.
    gateway.set_misdirected_refresh_cooldown_for_test(Duration::from_secs(10));
    let client = crate::http_client();
    // Warm every address cache with the initial owner so each measured drain
    // starts from a stale placement while the directory has already moved on.
    for host in [
        "s1.neha.example",
        "s2.neha.example",
        "s3.neha.example",
        "s4.neha.example",
    ] {
        let warm = client
            .get(format!("http://{}/warm", gateway.addr))
            .header("host", host)
            .send()
            .await
            .unwrap();
        assert_eq!(warm.status(), StatusCode::OK, "{host}");
    }

    // T+0ms: O1 drains s1; N1 claims s1.
    directory.set(make_snapshot(
        vec![
            node(o1.addr, true),
            node(o2.addr, false),
            node(o3.addr, false),
            node(n1.addr, false),
        ],
        vec![
            ("s1", placement(s1, Some(n1.addr))),
            ("s2", placement(s2, Some(o2.addr))),
            ("s3", placement(s3, Some(o3.addr))),
            ("s4", placement(s4, Some(o1.addr))),
        ],
    ));
    let r1 = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "s1.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    assert_eq!(r1.text().await.unwrap(), "n1");

    // T+15ms (inside cooldown): O2 drains s2; N2 registers and claims s2.
    tokio::time::sleep(Duration::from_millis(15)).await;
    directory.set(make_snapshot(
        vec![
            node(o1.addr, true),
            node(o2.addr, true),
            node(o3.addr, false),
            node(n1.addr, false),
            node(n2.addr, false),
        ],
        vec![
            ("s1", placement(s1, Some(n1.addr))),
            ("s2", placement(s2, Some(n2.addr))),
            ("s3", placement(s3, Some(o3.addr))),
            ("s4", placement(s4, Some(o1.addr))),
        ],
    ));
    let r2 = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "s2.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    assert_eq!(r2.text().await.unwrap(), "n2");

    // T+30ms (still inside cooldown): O3 drains s3; N3 registers and claims s3.
    tokio::time::sleep(Duration::from_millis(15)).await;
    directory.set(make_snapshot(
        vec![
            node(o1.addr, true),
            node(o2.addr, true),
            node(o3.addr, true),
            node(n1.addr, false),
            node(n2.addr, false),
            node(n3.addr, false),
        ],
        vec![
            ("s1", placement(s1, Some(n1.addr))),
            ("s2", placement(s2, Some(n2.addr))),
            ("s3", placement(s3, Some(n3.addr))),
            ("s4", placement(s4, Some(o1.addr))),
        ],
    ));
    let r3 = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "s3.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::OK);
    assert_eq!(r3.text().await.unwrap(), "n3");

    // T+45ms (still inside cooldown): s4 starts on O1 (421), refreshes to a
    // cold Space with two still-unmarked draining Pods ahead of N1 in HRW.
    // wake() must keep O1 excluded (even when stale_o1_redirect points back
    // to O1!) and walk past both draining Pods to wake N1.
    let o1_hits_before_s4 = o1_hits.load(Ordering::SeqCst);
    directory.set(make_snapshot(
        vec![
            node(o1.addr, false),
            node(stale_o1_redirect.addr, false),
            node(stale_o3.addr, false),
            node(n1.addr, false),
        ],
        vec![("s4", placement(s4, None))],
    ));
    let r4 = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "s4.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r4.status(), StatusCode::OK);
    assert_eq!(r4.text().await.unwrap(), "n1");
    assert_eq!(
        o1_hits.load(Ordering::SeqCst),
        o1_hits_before_s4 + 1,
        "excluded O1 must not be contacted again during fallback wake"
    );

    gateway.shutdown().await;
}

/// Multi-upstream root configs must rotate on connect retry, and an idle
/// keep-alive close on a bodyless root request must retry transparently.
#[tokio::test(flavor = "multi_thread")]
async fn root_retry_fails_over_upstreams_and_recovers_from_idle_keepalive_close() {
    // 1. Multi-upstream failover: first upstream refuses connections, second
    //    upstream is healthy.
    let (_refused, dead_addr) = refused_addr();
    let live = server(Router::new().fallback(|| async { "live host" })).await;
    let directory = Arc::new(neha_gateway::MemoryDirectory::default());
    directory.set(snapshot(Vec::new(), Vec::new()));
    let config = neha_gateway::Config {
        domain: DOMAIN.to_owned(),
        root_upstreams: vec![dead_addr.to_string(), live.addr.to_string()],
        single_space_address: None,
        public_pages_origin: None,
        local_compute_pools: vec!["default".to_owned()],
        compute_pool_gateways: HashMap::new(),
        pool_only: false,
        allow_custom_space_domains: false,
        secret: SECRET.to_vec(),
        trusted_proxies: Vec::new(),
        connect_timeout: Duration::from_millis(750),
        response_header_timeout: Duration::from_secs(30),
        refresh_interval: Duration::from_secs(300),
        websocket_idle_timeout: Duration::from_secs(300),
        unknown_rate_limit: 2,
        unknown_rate_window: Duration::from_secs(10),
        cold_wake_timeout: Duration::from_secs(2),
    };
    let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let failover_gw = neha_gateway::serve_with_directory(config, gw_listener, directory)
        .await
        .unwrap();
    failover_gw.set_root_connect_retry_delay_for_test(Duration::from_millis(5));
    let response = crate::http_client()
        .get(format!("http://{}/api/host/config", failover_gw.addr))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "live host");
    failover_gw.shutdown().await;

    // 2. Idle keep-alive close before response headers: first request warms
    //    the pooled socket; on the second request the server closes that
    //    keep-alive socket before writing headers, and answers the retry on a
    //    fresh connection.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root_addr = listener.local_addr().unwrap();
    let root_task = tokio::spawn(async move {
        let (mut first_socket, _) = listener.accept().await.unwrap();
        read_http_headers(&mut first_socket).await;
        first_socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: keep-alive\r\n\r\nwarm",
            )
            .await
            .unwrap();
        // Wait for the second request on the pooled socket, then close without
        // writing response headers (simulating a racing idle keep-alive close).
        read_http_headers(&mut first_socket).await;
        drop(first_socket);

        let (mut retry_socket, _) = listener.accept().await.unwrap();
        read_http_headers(&mut retry_socket).await;
        retry_socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nretried")
            .await
            .unwrap();
    });
    let directory = Arc::new(neha_gateway::MemoryDirectory::default());
    directory.set(snapshot(Vec::new(), Vec::new()));
    let config = neha_gateway::Config {
        domain: DOMAIN.to_owned(),
        root_upstreams: vec![root_addr.to_string()],
        single_space_address: None,
        public_pages_origin: None,
        local_compute_pools: vec!["default".to_owned()],
        compute_pool_gateways: HashMap::new(),
        pool_only: false,
        allow_custom_space_domains: false,
        secret: SECRET.to_vec(),
        trusted_proxies: Vec::new(),
        connect_timeout: Duration::from_millis(750),
        response_header_timeout: Duration::from_secs(30),
        refresh_interval: Duration::from_secs(300),
        websocket_idle_timeout: Duration::from_secs(300),
        unknown_rate_limit: 2,
        unknown_rate_window: Duration::from_secs(10),
        cold_wake_timeout: Duration::from_secs(2),
    };
    let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let keepalive_gw = neha_gateway::serve_with_directory(config, gw_listener, directory)
        .await
        .unwrap();
    keepalive_gw.set_root_connect_retry_delay_for_test(Duration::from_millis(5));
    let client = crate::http_client();

    let warm = client
        .get(format!("http://{}/api/host/config", keepalive_gw.addr))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap();
    assert_eq!(warm.status(), StatusCode::OK);
    assert_eq!(warm.text().await.unwrap(), "warm");

    let retried = client
        .get(format!("http://{}/api/host/config", keepalive_gw.addr))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap();
    assert_eq!(retried.status(), StatusCode::OK);
    assert_eq!(retried.text().await.unwrap(), "retried");

    root_task.await.unwrap();
    keepalive_gw.shutdown().await;
}

/// A 1-replica rolling replacement `[O1]` -> `[N1]` sees `snapshot.nodes.len() == 1`
/// after `O1` answers `421` and deregisters; `wake()` must still attempt `N1`
/// instead of returning `502` because `attempts (1) >= snapshot.nodes.len() (1)`.
#[tokio::test(flavor = "multi_thread")]
async fn cold_wake_on_single_replica_replacement_reaches_new_pod() {
    let space = Id::new();
    let directory = Arc::new(neha_gateway::MemoryDirectory::default());
    let n1 = server(Router::new().fallback(|request: Request<Body>| async move {
        if request.uri().path().ends_with("/wake") {
            StatusCode::NO_CONTENT.into_response()
        } else {
            (StatusCode::OK, "n1").into_response()
        }
    }))
    .await;
    let dir_on_o1 = Arc::clone(&directory);
    let n1_addr = n1.addr;
    let o1 = server(Router::new().fallback(move || {
        let dir = Arc::clone(&dir_on_o1);
        async move {
            // O1 deregisters and N1 is the sole remaining Pod (len == 1).
            dir.set(snapshot(
                vec![node(n1_addr, false)],
                vec![placement(space, None)],
            ));
            StatusCode::MISDIRECTED_REQUEST
        }
    }))
    .await;
    directory.set(snapshot(
        vec![node(o1.addr, false)],
        vec![placement(space, None)],
    ));
    let config = neha_gateway::Config {
        domain: DOMAIN.to_owned(),
        root_upstreams: vec!["127.0.0.1:1".to_owned()],
        single_space_address: None,
        public_pages_origin: None,
        local_compute_pools: vec!["default".to_owned()],
        compute_pool_gateways: HashMap::new(),
        pool_only: false,
        allow_custom_space_domains: false,
        secret: SECRET.to_vec(),
        trusted_proxies: Vec::new(),
        connect_timeout: Duration::from_millis(750),
        response_header_timeout: Duration::from_secs(30),
        refresh_interval: Duration::from_secs(300),
        websocket_idle_timeout: Duration::from_secs(300),
        unknown_rate_limit: 2,
        unknown_rate_window: Duration::from_secs(10),
        cold_wake_timeout: Duration::from_secs(2),
    };
    let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = neha_gateway::serve_with_directory(config, gw_listener, directory)
        .await
        .unwrap();
    let response = crate::http_client()
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "n1");
    gateway.shutdown().await;
}

/// A bodyless mutating `DELETE` on the root Host route may already have been
/// received and executed when the upstream closes before response headers, so
/// `ConnectionClosed` must NOT replay it (only `Connect` before bytes leave may).
#[tokio::test(flavor = "multi_thread")]
async fn root_delete_does_not_retry_after_connection_closed_before_response() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root_addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_server = Arc::clone(&hits);
    // Keep accepting after the first dropped socket and answer 200 OK on any
    // retry, so a regression that replays DELETE on ConnectionClosed fails both
    // the status and hit-count assertions.
    let root_task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let count = hits_server.fetch_add(1, Ordering::SeqCst) + 1;
            read_http_headers(&mut socket).await;
            if count == 1 {
                drop(socket);
            } else {
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nretried",
                    )
                    .await;
            }
        }
    });
    let directory = Arc::new(neha_gateway::MemoryDirectory::default());
    directory.set(snapshot(Vec::new(), Vec::new()));
    let config = neha_gateway::Config {
        domain: DOMAIN.to_owned(),
        root_upstreams: vec![root_addr.to_string()],
        single_space_address: None,
        public_pages_origin: None,
        local_compute_pools: vec!["default".to_owned()],
        compute_pool_gateways: HashMap::new(),
        pool_only: false,
        allow_custom_space_domains: false,
        secret: SECRET.to_vec(),
        trusted_proxies: Vec::new(),
        connect_timeout: Duration::from_millis(750),
        response_header_timeout: Duration::from_secs(30),
        refresh_interval: Duration::from_secs(300),
        websocket_idle_timeout: Duration::from_secs(300),
        unknown_rate_limit: 2,
        unknown_rate_window: Duration::from_secs(10),
        cold_wake_timeout: Duration::from_secs(2),
    };
    let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = neha_gateway::serve_with_directory(config, gw_listener, directory)
        .await
        .unwrap();
    gateway.set_root_connect_retry_delay_for_test(Duration::from_millis(5));
    let response = crate::http_client()
        .delete(format!("http://{}/api/host/sessions/s1", gateway.addr))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    root_task.abort();
    gateway.shutdown().await;
}

/// A cold wake records the authoritative owner in both caches, so a follow-up
/// after the short remembered-owner TTL still reaches the owner without
/// another `/wake`.
#[tokio::test(flavor = "multi_thread")]
async fn a_cold_wake_owner_survives_the_remembered_owner_ttl() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let forwards = Arc::new(AtomicUsize::new(0));
    let wake_state = Arc::clone(&wakes);
    let forward_state = Arc::clone(&forwards);
    let backend = server(Router::new().fallback(move |request: Request<Body>| {
        let wakes = Arc::clone(&wake_state);
        let forwards = Arc::clone(&forward_state);
        async move {
            if request.uri().path().ends_with("/wake") {
                wakes.fetch_add(1, Ordering::SeqCst);
                StatusCode::NO_CONTENT.into_response()
            } else {
                forwards.fetch_add(1, Ordering::SeqCst);
                (StatusCode::OK, "cold owner").into_response()
            }
        }
    }))
    .await;
    let id: Id = SPACE.parse().unwrap();
    let snapshot = snapshot(vec![node(backend.addr, false)], vec![placement(id, None)]);
    let mut config = base_config(Vec::new());
    config.refresh_interval = Duration::from_millis(50);
    let (gateway, _directory) = gateway_with_config(config, snapshot).await;
    assert_eq!(
        get_response(gateway.addr, "space.neha.example", "/api/me").await,
        (StatusCode::OK, "cold owner".to_owned())
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(forwards.load(Ordering::SeqCst), 1);

    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        get_response(gateway.addr, "space.neha.example", "/api/me").await,
        (StatusCode::OK, "cold owner".to_owned())
    );
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        1,
        "the cached Space placement keeps the owner past the 2x refresh_interval owner TTL"
    );
    assert_eq!(forwards.load(Ordering::SeqCst), 2);
    gateway.shutdown().await;
}

/// A newly registered owner Pod recorded only as `owner_pod` is resolved after
/// the owner refresh and reached directly, with no misdirected `/wake` + `421`.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_pod_owner_pod_is_reached_without_a_misdirected_wake() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let request_state = Arc::clone(&requests);
    let backend = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&request_state);
        async move {
            record(&state, request).await;
            (StatusCode::OK, "owner").into_response()
        }
    }))
    .await;
    let id: Id = SPACE.parse().unwrap();
    let pod_id = Uuid::new_v4();
    let unrelated_requests = Arc::new(AtomicUsize::new(0));
    let unrelated_state = Arc::clone(&unrelated_requests);
    let unrelated = server(Router::new().fallback(move |_request: Request<Body>| {
        let state = Arc::clone(&unrelated_state);
        async move {
            state.fetch_add(1, Ordering::SeqCst);
            (StatusCode::INTERNAL_SERVER_ERROR, "unrelated").into_response()
        }
    }))
    .await;
    let initial = snapshot(
        vec![node(unrelated.addr, false)],
        vec![placement_with_pod(id, None, Some(pod_id))],
    );
    assert!(
        neha_gateway::rendezvous::select(&id.to_string(), "default", &initial.nodes).is_some(),
        "an online unrelated Pod must be selectable so only the owner_pod refresh path reaches the new owner"
    );
    let (gateway, directory, _roots) = gateway(vec![], initial).await;
    directory.set(snapshot(
        vec![
            node(unrelated.addr, false),
            ClusterNode {
                pod_id,
                addr: backend.addr,
                draining: false,
                compute_pool: "default".to_owned(),
            },
        ],
        vec![placement_with_pod(id, None, Some(pod_id))],
    ));

    assert_eq!(
        get_response(gateway.addr, "space.neha.example", "/api/me").await,
        (StatusCode::OK, "owner".to_owned())
    );
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1, "the owner Pod needs no wake");
        assert_eq!(requests[0].target, "/api/me");
    }
    assert_eq!(
        unrelated_requests.load(Ordering::SeqCst),
        0,
        "the unrelated Pod is never contacted"
    );
    assert_eq!(directory.reads(), 2, "startup plus one owner refresh");
    assert_eq!(
        directory.address_reads(),
        2,
        "one lookup plus one fresh lookup"
    );
    gateway.shutdown().await;
}

/// Two concurrent requests reach a stale owner before either is answered. The
/// first makes the stale owner answer `421`, triggers the shared refresh, and
/// resolves to the replacement Pod. The second then answers `421` while
/// blocked at the stale owner, so it enters the cooldown path with the cached
/// placement expired: the cooldown cache miss must fall back to the placement
/// it resolves before the 421, retry on the replacement Pod, and never turn a
/// live Space into 404.
#[tokio::test(flavor = "multi_thread")]
async fn a_misdirected_request_inside_cooldown_never_becomes_404() {
    let (race, _owner, _replacement) = start_cooldown_race().await;
    let first = race.first.await.unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(first.text().await.unwrap(), "replacement");
    let address_reads = race.directory.address_reads();
    assert_eq!(
        address_reads, 2,
        "the warm lookup plus the first request's 421 refresh"
    );
    assert_eq!(race.replacement_wakes.load(Ordering::SeqCst), 1);

    // Evict the placement cached by the first refresh while the second
    // request still holds the placement it resolved before reaching the owner.
    race.gateway
        .age_space_cache_for_test(Duration::from_secs(31));
    race.release_second.notify_one();
    let second = race.second.await.unwrap();
    assert_eq!(
        second.status(),
        StatusCode::OK,
        "a live Space inside the 421 cooldown must retry from its placement instead of becoming 404"
    );
    assert_eq!(second.text().await.unwrap(), "replacement");
    assert_eq!(
        race.directory.address_reads(),
        address_reads,
        "the cooldown cache miss reuses the placement without another directory read"
    );
    assert_eq!(
        race.replacement_wakes.load(Ordering::SeqCst),
        2,
        "the cache-miss fallback path wakes the replacement Pod again"
    );
    race.gateway.shutdown().await;
}

/// A 421 inside the shared misdirected-refresh cooldown whose placement cache
/// still holds the refreshed placement reports `Found` and reaches the
/// replacement owner directly without another wake or a 404.
#[tokio::test(flavor = "multi_thread")]
async fn a_misdirected_request_inside_cooldown_uses_the_cached_fresh_placement() {
    let (race, _owner, _replacement) = start_cooldown_race().await;
    let first = race.first.await.unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(first.text().await.unwrap(), "replacement");
    let address_reads = race.directory.address_reads();
    assert_eq!(address_reads, 2);
    assert_eq!(race.replacement_wakes.load(Ordering::SeqCst), 1);

    race.release_second.notify_one();
    let second = race.second.await.unwrap();
    assert_eq!(
        second.status(),
        StatusCode::OK,
        "a cached placement inside the 421 cooldown must not become 404"
    );
    assert_eq!(second.text().await.unwrap(), "replacement");
    assert_eq!(
        race.directory.address_reads(),
        address_reads,
        "the cooldown still serves from the cached placement"
    );
    assert_eq!(
        race.replacement_wakes.load(Ordering::SeqCst),
        1,
        "the cached fresh placement reaches the replacement owner without another wake"
    );
    race.gateway.shutdown().await;
}

/// An owner that answers the first concurrent request with 421 and waits for
/// the test to release the second one, while both requests hold the placement
/// resolved before reaching the owner. `/warm` answers normally so a test can
/// prime the placement cache first.
async fn cooperative_misdirected_owner() -> (TestServer, Arc<Notify>) {
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let release_second = Arc::new(Notify::new());
    let owner = server(Router::new().fallback({
        let barrier = Arc::clone(&barrier);
        let release_second = Arc::clone(&release_second);
        move |request: Request<Body>| {
            let barrier = Arc::clone(&barrier);
            let release_second = Arc::clone(&release_second);
            async move {
                let path = request.uri().path().to_owned();
                if path == "/warm" {
                    return (StatusCode::OK, "warm").into_response();
                }
                barrier.wait().await;
                if path == "/api/first" {
                    StatusCode::MISDIRECTED_REQUEST.into_response()
                } else {
                    release_second.notified().await;
                    StatusCode::MISDIRECTED_REQUEST.into_response()
                }
            }
        }
    }))
    .await;
    (owner, release_second)
}

struct CooldownRace {
    gateway: neha_gateway::RunningGateway,
    directory: Arc<neha_gateway::MemoryDirectory>,
    replacement_wakes: Arc<AtomicUsize>,
    release_second: Arc<Notify>,
    first: tokio::task::JoinHandle<reqwest::Response>,
    second: tokio::task::JoinHandle<reqwest::Response>,
}

async fn start_cooldown_race() -> (CooldownRace, TestServer, TestServer) {
    let (owner, release_second) = cooperative_misdirected_owner().await;
    let replacement_wakes = Arc::new(AtomicUsize::new(0));
    let replacement_state = Arc::clone(&replacement_wakes);
    let replacement = server(Router::new().fallback(move |request: Request<Body>| {
        let wakes = Arc::clone(&replacement_state);
        async move {
            if request.uri().path().ends_with("/wake") {
                wakes.fetch_add(1, Ordering::SeqCst);
                StatusCode::NO_CONTENT.into_response()
            } else {
                (StatusCode::OK, "replacement").into_response()
            }
        }
    }))
    .await;
    let id: Id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(owner.addr, false), node(replacement.addr, false)],
        vec![placement(id, Some(owner.addr))],
    );
    let (gateway, directory, _roots) = gateway(vec![], initial).await;
    gateway.set_misdirected_refresh_cooldown_for_test(Duration::from_secs(10));
    let client = crate::http_client();
    let warm = client
        .get(format!("http://{}/warm", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(warm.status(), StatusCode::OK);
    let addr = gateway.addr;
    let spawn_request = |client: reqwest::Client, path: &'static str| {
        tokio::spawn(async move {
            client
                .get(format!("http://{addr}{path}"))
                .header("host", "space.neha.example")
                .send()
                .await
                .unwrap()
        })
    };
    let first = spawn_request(client.clone(), "/api/first");
    let second = spawn_request(client, "/api/second");
    (
        CooldownRace {
            gateway,
            directory,
            replacement_wakes,
            release_second,
            first,
            second,
        },
        owner,
        replacement,
    )
}

/// Once a refresh authoritatively confirms a Space absent, a concurrent 421
/// inside the cooldown must return 404 and wake no Pod at all.
#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_space_inside_misdirected_cooldown_returns_404_without_waking() {
    let (owner, release_second) = cooperative_misdirected_owner().await;
    let other_wakes = Arc::new(AtomicUsize::new(0));
    let other_wake_state = Arc::clone(&other_wakes);
    let other = server(Router::new().fallback(move |request: Request<Body>| {
        let wakes = Arc::clone(&other_wake_state);
        async move {
            if request.uri().path().ends_with("/wake") {
                wakes.fetch_add(1, Ordering::SeqCst);
                StatusCode::NO_CONTENT.into_response()
            } else {
                (StatusCode::OK, "other").into_response()
            }
        }
    }))
    .await;
    let id: Id = SPACE.parse().unwrap();
    let nodes = vec![node(owner.addr, false), node(other.addr, false)];
    let initial = snapshot(nodes.clone(), vec![placement(id, Some(owner.addr))]);
    let (gateway, directory, _roots) = gateway(vec![], initial).await;
    gateway.set_misdirected_refresh_cooldown_for_test(Duration::from_secs(10));
    let client = crate::http_client();
    let warm = client
        .get(format!("http://{}/warm", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(warm.status(), StatusCode::OK);
    // The Space row is gone before the two in-flight requests get their 421s.
    directory.set(snapshot(nodes, Vec::new()));
    let addr = gateway.addr;
    let spawn_request = |client: reqwest::Client, path: &'static str| {
        tokio::spawn(async move {
            client
                .get(format!("http://{addr}{path}"))
                .header("host", "space.neha.example")
                .send()
                .await
                .unwrap()
                .status()
        })
    };
    let first = spawn_request(client.clone(), "/api/first");
    let second = spawn_request(client, "/api/second");
    assert_eq!(first.await.unwrap(), StatusCode::NOT_FOUND);
    let address_reads = directory.address_reads();
    assert_eq!(address_reads, 2, "the warm lookup plus the 421 refresh");
    release_second.notify_one();
    assert_eq!(
        second.await.unwrap(),
        StatusCode::NOT_FOUND,
        "the second request reports the authoritative absence directly"
    );
    assert_eq!(
        directory.address_reads(),
        address_reads,
        "the cooldown serves the absence without another directory read"
    );
    assert_eq!(
        other_wakes.load(Ordering::SeqCst),
        0,
        "a deleted Space must not wake any Pod"
    );
    gateway.shutdown().await;
}

/// An Address refresh that authoritatively returns `None` for a disabled or
/// soft-deleted Space must not poison the cooldown of an id lookup on the same
/// Pod: the internal activation re-reads by id, falls back to another Pod, and
/// returns normally instead of inheriting the address absence as 404/502.
#[tokio::test(flavor = "multi_thread")]
async fn an_address_absence_does_not_poison_an_internal_id_cooldown() {
    let id: Id = SPACE.parse().unwrap();
    let public_arrived = Arc::new(Notify::new());
    let release_internal = Arc::new(Notify::new());
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let owner_wakes = Arc::new(AtomicUsize::new(0));
    let owner = server(Router::new().fallback({
        let public_arrived = Arc::clone(&public_arrived);
        let release_internal = Arc::clone(&release_internal);
        let barrier = Arc::clone(&barrier);
        let owner_wakes = Arc::clone(&owner_wakes);
        move |request: Request<Body>| {
            let public_arrived = Arc::clone(&public_arrived);
            let release_internal = Arc::clone(&release_internal);
            let barrier = Arc::clone(&barrier);
            let owner_wakes = Arc::clone(&owner_wakes);
            async move {
                let path = request.uri().path().to_owned();
                if path == "/warm" {
                    return (StatusCode::OK, "warm").into_response();
                }
                if path.ends_with("/wake") {
                    owner_wakes.fetch_add(1, Ordering::SeqCst);
                    return StatusCode::NO_CONTENT.into_response();
                }
                if path == "/api/first" {
                    public_arrived.notify_one();
                    barrier.wait().await;
                    StatusCode::MISDIRECTED_REQUEST.into_response()
                } else {
                    barrier.wait().await;
                    release_internal.notified().await;
                    StatusCode::MISDIRECTED_REQUEST.into_response()
                }
            }
        }
    }))
    .await;
    let replacement_wakes = Arc::new(AtomicUsize::new(0));
    let replacement_wake_state = Arc::clone(&replacement_wakes);
    let replacement = server(Router::new().fallback(move |request: Request<Body>| {
        let wakes = Arc::clone(&replacement_wake_state);
        async move {
            let path = request.uri().path().to_owned();
            if path.ends_with("/wake") {
                wakes.fetch_add(1, Ordering::SeqCst);
                StatusCode::NO_CONTENT.into_response()
            } else if path.ends_with("/unfreeze") {
                (StatusCode::OK, "activated").into_response()
            } else {
                (StatusCode::OK, "replacement").into_response()
            }
        }
    }))
    .await;
    let nodes = vec![node(owner.addr, false), node(replacement.addr, false)];
    let initial = snapshot(nodes.clone(), vec![placement(id, Some(owner.addr))]);
    let (gateway, directory, _roots) = gateway_with_options(
        vec![],
        initial,
        vec!["127.0.0.1/32".parse().unwrap()],
        Duration::from_secs(300),
    )
    .await;
    gateway.set_misdirected_refresh_cooldown_for_test(Duration::from_secs(10));
    let client = crate::http_client();
    let warm = client
        .get(format!("http://{}/warm", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(warm.status(), StatusCode::OK);
    let disabled = SpacePlacement {
        active: false,
        ..placement(id, Some(owner.addr))
    };
    directory.set(ClusterSnapshot {
        active: HashMap::new(),
        by_id: HashMap::from([(id, disabled)]),
        nodes: nodes.clone(),
    });
    let addr = gateway.addr;
    let public_client = client.clone();
    let public_request = tokio::spawn(async move {
        public_client
            .get(format!("http://{addr}/api/first"))
            .header("host", "space.neha.example")
            .send()
            .await
            .unwrap()
            .status()
    });
    tokio::time::timeout(Duration::from_secs(5), public_arrived.notified())
        .await
        .expect("the public request reaches the owner with its cached placement");
    let target = format!("/internal/spaces/{id}/unfreeze");
    let internal_host = "gateway.internal:7337";
    let signed = GatewaySignature::new(SECRET).sign("POST", &target, internal_host);
    let internal_request = {
        let client = client.clone();
        let target = target.clone();
        tokio::spawn(async move {
            client
                .post(format!("http://{addr}{target}"))
                .header("host", internal_host)
                .header("x-neha-gateway-signature", signed)
                .send()
                .await
                .unwrap()
                .status()
        })
    };
    assert_eq!(
        public_request.await.unwrap(),
        StatusCode::NOT_FOUND,
        "the public address lookup still reports the disabled Space absent"
    );
    release_internal.notify_one();
    assert_eq!(
        internal_request.await.unwrap(),
        StatusCode::OK,
        "the internal id lookup refreshes by id and falls back instead of inheriting the address absence"
    );
    assert_eq!(owner_wakes.load(Ordering::SeqCst), 0);
    assert_eq!(replacement_wakes.load(Ordering::SeqCst), 0);
    gateway.shutdown().await;
}

/// An id refresh that finds `active:false` must not make a concurrent public
/// Address request on the same Pod reuse its old active placement fallback:
/// the address cooldown is keyed separately, re-reads the directory, and
/// returns 404 without forwarding or waking any Pod.
#[tokio::test(flavor = "multi_thread")]
async fn an_inactive_id_refresh_does_not_revive_a_public_address_inside_cooldown() {
    let id: Id = SPACE.parse().unwrap();
    let public_arrived = Arc::new(Notify::new());
    let release_public = Arc::new(Notify::new());
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let owner = server(Router::new().fallback({
        let public_arrived = Arc::clone(&public_arrived);
        let release_public = Arc::clone(&release_public);
        let barrier = Arc::clone(&barrier);
        move |request: Request<Body>| {
            let public_arrived = Arc::clone(&public_arrived);
            let release_public = Arc::clone(&release_public);
            let barrier = Arc::clone(&barrier);
            async move {
                let path = request.uri().path().to_owned();
                if path == "/warm" {
                    return (StatusCode::OK, "warm").into_response();
                }
                if path.ends_with("/freeze") {
                    return (StatusCode::OK, "primed").into_response();
                }
                if path == "/api/second" {
                    public_arrived.notify_one();
                    barrier.wait().await;
                    release_public.notified().await;
                    StatusCode::MISDIRECTED_REQUEST.into_response()
                } else {
                    barrier.wait().await;
                    StatusCode::MISDIRECTED_REQUEST.into_response()
                }
            }
        }
    }))
    .await;
    let replacement_wakes = Arc::new(AtomicUsize::new(0));
    let replacement_requests = Arc::new(AtomicUsize::new(0));
    let replacement = {
        let wakes = Arc::clone(&replacement_wakes);
        let requests = Arc::clone(&replacement_requests);
        server(Router::new().fallback(move |request: Request<Body>| {
            let wakes = Arc::clone(&wakes);
            let requests = Arc::clone(&requests);
            async move {
                requests.fetch_add(1, Ordering::SeqCst);
                let path = request.uri().path().to_owned();
                if path.ends_with("/wake") {
                    wakes.fetch_add(1, Ordering::SeqCst);
                    StatusCode::NO_CONTENT.into_response()
                } else if path.ends_with("/unfreeze") {
                    (StatusCode::OK, "activated").into_response()
                } else {
                    (StatusCode::OK, "replacement").into_response()
                }
            }
        }))
        .await
    };
    let nodes = vec![node(owner.addr, false), node(replacement.addr, false)];
    let initial = snapshot(nodes.clone(), vec![placement(id, Some(owner.addr))]);
    let (gateway, directory, _roots) = gateway_with_options(
        vec![],
        initial,
        vec!["127.0.0.1/32".parse().unwrap()],
        Duration::from_secs(300),
    )
    .await;
    gateway.set_misdirected_refresh_cooldown_for_test(Duration::from_secs(10));
    let client = crate::http_client();
    let addr = gateway.addr;
    let internal_host = "gateway.internal:7337";
    let signed_post = |client: reqwest::Client, target: String, signature: &str| {
        let signature = signature.to_owned();
        let host = internal_host.to_owned();
        async move {
            client
                .post(format!("http://{addr}{target}"))
                .header("host", host)
                .header("x-neha-gateway-signature", signature)
                .send()
                .await
                .unwrap()
                .status()
        }
    };
    let warm = client
        .get(format!("http://{addr}/warm"))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(warm.status(), StatusCode::OK);
    let prime_target = format!("/internal/spaces/{id}/freeze");
    let prime_signature = GatewaySignature::new(SECRET).sign("POST", &prime_target, internal_host);
    assert_eq!(
        signed_post(client.clone(), prime_target, &prime_signature).await,
        StatusCode::OK,
        "prime the by-id placement cache while the Space is active"
    );
    let disabled = SpacePlacement {
        active: false,
        ..placement(id, Some(owner.addr))
    };
    directory.set(ClusterSnapshot {
        active: HashMap::new(),
        by_id: HashMap::from([(id, disabled)]),
        nodes: nodes.clone(),
    });
    // Refresh membership without clearing the placement cache so the cached
    // placements predate the snapshot fetched_at and must be re-read on 421.
    let miss_target = format!("/internal/spaces/{id}/freeze?target_pod={}", Uuid::new_v4());
    let miss_signature = GatewaySignature::new(SECRET).sign("POST", &miss_target, internal_host);
    assert_eq!(
        signed_post(client.clone(), miss_target, &miss_signature).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let address_reads = directory.address_reads();
    let id_reads = directory.id_reads();
    let public_client = client.clone();
    let public_request = tokio::spawn(async move {
        public_client
            .get(format!("http://{addr}/api/second"))
            .header("host", "space.neha.example")
            .send()
            .await
            .unwrap()
            .status()
    });
    tokio::time::timeout(Duration::from_secs(5), public_arrived.notified())
        .await
        .expect("the public request reaches the owner with its cached active placement");
    let target = format!("/internal/spaces/{id}/unfreeze");
    let signed = GatewaySignature::new(SECRET).sign("POST", &target, internal_host);
    let internal_request = tokio::spawn(signed_post(client.clone(), target, &signed));
    assert_eq!(
        internal_request.await.unwrap(),
        StatusCode::OK,
        "the id request refreshes to the inactive placement and falls back to another Pod"
    );
    assert_eq!(
        replacement_requests.load(Ordering::SeqCst),
        1,
        "the id request reaches the replacement Pod once"
    );
    assert_eq!(
        directory.id_reads(),
        id_reads + 1,
        "the id refresh bypasses the stale cache and re-reads by id"
    );
    assert_eq!(
        directory.address_reads(),
        address_reads,
        "the id refresh never queries the public address"
    );
    release_public.notify_one();
    assert_eq!(
        public_request.await.unwrap(),
        StatusCode::NOT_FOUND,
        "the address lookup returns None instead of reviving the disabled Space from its old active fallback"
    );
    assert_eq!(
        replacement_requests.load(Ordering::SeqCst),
        1,
        "the public request is neither forwarded nor woken after the failed refresh"
    );
    assert_eq!(
        directory.address_reads(),
        address_reads + 1,
        "the address lookup refreshes separately from the id cooldown entry"
    );
    assert_eq!(
        replacement_wakes.load(Ordering::SeqCst),
        0,
        "no Pod is woken for a disabled Space"
    );
    gateway.shutdown().await;
}

/// Reusing a disabled or deleted Space's address for a new Space must not
/// inherit the old Space's Address cooldown `not_found`: the cooldown key
/// carries the Space id as well as the selector, so the new Space inside the
/// cooldown refreshes and routes instead of returning 404.
#[tokio::test(flavor = "multi_thread")]
async fn a_reused_address_does_not_inherit_the_old_space_cooldown_absence() {
    let old_id = Id::new();
    let new_id = Id::new();
    let directory = Arc::new(neha_gateway::MemoryDirectory::default());
    let nodes_slot = Arc::new(Mutex::new(Vec::new()));
    let new_arrived = Arc::new(Notify::new());
    let release_new = Arc::new(Notify::new());
    let pod_a = server(Router::new().fallback({
        let directory = Arc::clone(&directory);
        let nodes_slot = Arc::clone(&nodes_slot);
        let new_arrived = Arc::clone(&new_arrived);
        let release_new = Arc::clone(&release_new);
        move |request: Request<Body>| {
            let directory = Arc::clone(&directory);
            let nodes_slot = Arc::clone(&nodes_slot);
            let new_arrived = Arc::clone(&new_arrived);
            let release_new = Arc::clone(&release_new);
            async move {
                let path = request.uri().path().to_owned();
                match path.as_str() {
                    "/warm2" => (StatusCode::OK, "primed").into_response(),
                    "/api/old" => {
                        let nodes = nodes_slot.lock().unwrap().clone();
                        directory.set(snapshot(nodes, Vec::new()));
                        StatusCode::MISDIRECTED_REQUEST.into_response()
                    }
                    _ => {
                        new_arrived.notify_one();
                        release_new.notified().await;
                        StatusCode::MISDIRECTED_REQUEST.into_response()
                    }
                }
            }
        }
    }))
    .await;
    let pod_b = server(Router::new().fallback(|request: Request<Body>| async move {
        if request.uri().path().ends_with("/wake") {
            StatusCode::NO_CONTENT.into_response()
        } else {
            (StatusCode::OK, "new space").into_response()
        }
    }))
    .await;
    let nodes = vec![node(pod_a.addr, false), node(pod_b.addr, false)];
    *nodes_slot.lock().unwrap() = nodes.clone();
    directory.set(snapshot(
        nodes.clone(),
        vec![placement(old_id, Some(pod_a.addr))],
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway =
        neha_gateway::serve_with_directory(base_config(Vec::new()), listener, directory.clone())
            .await
            .unwrap();
    gateway.set_misdirected_refresh_cooldown_for_test(Duration::from_secs(10));
    let client = crate::http_client();
    let addr = gateway.addr;
    // Phase 1: the old Space answers 421 and its Address refresh finds no
    // active Space, recording a selector-scoped `not_found` cooldown.
    let old = client
        .get(format!("http://{addr}/api/old"))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(old.status(), StatusCode::NOT_FOUND);
    // Phase 2: the same address now belongs to a new Space on the same Pod.
    directory.set(snapshot(
        nodes.clone(),
        vec![placement(new_id, Some(pod_a.addr))],
    ));
    let warm = client
        .get(format!("http://{addr}/warm2"))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(warm.status(), StatusCode::OK);
    let new_client = client.clone();
    let new_request = tokio::spawn(async move {
        new_client
            .get(format!("http://{addr}/api/new"))
            .header("host", "space.neha.example")
            .send()
            .await
            .unwrap()
    });
    tokio::time::timeout(Duration::from_secs(5), new_arrived.notified())
        .await
        .expect("the new Space request reaches the stale owner before its 421");
    // Drop the placement cache while the in-flight request still holds the
    // placement it resolved, so its cooldown check is a cache miss.
    gateway.age_space_cache_for_test(Duration::from_secs(31));
    release_new.notify_one();
    let new_response = new_request.await.unwrap();
    assert_eq!(
        new_response.status(),
        StatusCode::OK,
        "the old Space's address cooldown must not report the new Space as 404"
    );
    assert_eq!(new_response.text().await.unwrap(), "new space");
    gateway.shutdown().await;
}

/// A cold Space whose `/wake` returns 421 and is then authoritatively gone
/// must answer 404 directly instead of trying another Pod with an extra wake.
#[tokio::test(flavor = "multi_thread")]
async fn a_cold_wake_for_a_deleted_space_returns_404_without_waking_another_pod() {
    let id: Id = SPACE.parse().unwrap();
    let directory = Arc::new(neha_gateway::MemoryDirectory::default());
    let nodes_slot = Arc::new(Mutex::new(Vec::new()));
    let first_hits = Arc::new(AtomicUsize::new(0));
    let second_hits = Arc::new(AtomicUsize::new(0));
    let pod_router = |hits: Arc<AtomicUsize>| {
        let directory = Arc::clone(&directory);
        let nodes_slot = Arc::clone(&nodes_slot);
        Router::new().fallback(move |request: Request<Body>| {
            let directory = Arc::clone(&directory);
            let nodes_slot = Arc::clone(&nodes_slot);
            let hits = Arc::clone(&hits);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                if request.uri().path().ends_with("/wake") {
                    let nodes = nodes_slot.lock().unwrap().clone();
                    directory.set(snapshot(nodes, Vec::new()));
                    StatusCode::MISDIRECTED_REQUEST.into_response()
                } else {
                    (StatusCode::OK, "wrong pod").into_response()
                }
            }
        })
    };
    let first = server(pod_router(Arc::clone(&first_hits))).await;
    let second = server(pod_router(Arc::clone(&second_hits))).await;
    let nodes = vec![node(first.addr, false), node(second.addr, false)];
    *nodes_slot.lock().unwrap() = nodes.clone();
    directory.set(snapshot(nodes.clone(), vec![placement(id, None)]));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway =
        neha_gateway::serve_with_directory(base_config(Vec::new()), listener, directory.clone())
            .await
            .unwrap();
    let response = crate::http_client()
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let selected = neha_gateway::rendezvous::select(&id.to_string(), "default", &nodes)
        .unwrap()
        .addr;
    let (selected_hits, other_hits) = if selected == first.addr {
        (&first_hits, &second_hits)
    } else {
        (&second_hits, &first_hits)
    };
    assert_eq!(selected_hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        other_hits.load(Ordering::SeqCst),
        0,
        "a deleted Space must not try another /wake"
    );
    assert_eq!(
        directory.address_reads(),
        2,
        "one lookup plus the 421 refresh"
    );
    gateway.shutdown().await;
}

/// A directory whose Space placement can be deleted and whose membership read
/// can be held, making the owner-refresh reuse race deterministic.
struct DeletableDirectory {
    placements: Mutex<HashMap<String, SpacePlacement>>,
    nodes: Mutex<Vec<ClusterNode>>,
    gate_armed: AtomicBool,
    started: Notify,
    release: tokio::sync::watch::Sender<bool>,
    address_reads: AtomicUsize,
    nodes_reads: AtomicUsize,
}

impl DeletableDirectory {
    fn new(placements: Vec<(&str, SpacePlacement)>, nodes: Vec<ClusterNode>) -> Arc<Self> {
        let (release, _receiver) = tokio::sync::watch::channel(false);
        Arc::new(Self {
            placements: Mutex::new(
                placements
                    .into_iter()
                    .map(|(address, placement)| (address.to_owned(), placement))
                    .collect(),
            ),
            nodes: Mutex::new(nodes),
            gate_armed: AtomicBool::new(false),
            started: Notify::new(),
            release,
            address_reads: AtomicUsize::new(0),
            nodes_reads: AtomicUsize::new(0),
        })
    }

    fn remove(&self, address: &str) {
        self.placements.lock().unwrap().remove(address);
    }

    fn set(&self, address: &str, placement: SpacePlacement) {
        self.placements
            .lock()
            .unwrap()
            .insert(address.to_owned(), placement);
    }

    fn set_nodes(&self, nodes: Vec<ClusterNode>) {
        *self.nodes.lock().unwrap() = nodes;
    }

    fn arm_gate(&self) {
        self.gate_armed.store(true, Ordering::SeqCst);
    }

    fn release(&self) {
        self.release.send_replace(true);
    }
}

impl neha_gateway::ClusterDirectory for DeletableDirectory {
    fn nodes_snapshot(
        &self,
    ) -> futures_util::future::BoxFuture<'_, Result<Vec<ClusterNode>, neha_gateway::DirectoryError>>
    {
        self.nodes_reads.fetch_add(1, Ordering::SeqCst);
        let armed = self.gate_armed.swap(false, Ordering::SeqCst);
        let nodes = self.nodes.lock().unwrap().clone();
        let started = &self.started;
        let mut release = self.release.subscribe();
        Box::pin(async move {
            if armed {
                started.notify_one();
                let _ = release.wait_for(|released| *released).await;
            }
            Ok(nodes)
        })
    }

    fn lookup_space_by_address<'a>(
        &'a self,
        address: &'a str,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<Option<SpacePlacement>, neha_gateway::DirectoryError>,
    > {
        self.address_reads.fetch_add(1, Ordering::SeqCst);
        let placement = self.placements.lock().unwrap().get(address).cloned();
        Box::pin(async move { Ok(placement) })
    }

    fn lookup_space_by_id(
        &self,
        id: Id,
    ) -> futures_util::future::BoxFuture<
        '_,
        Result<Option<SpacePlacement>, neha_gateway::DirectoryError>,
    > {
        let placement = self
            .placements
            .lock()
            .unwrap()
            .values()
            .find(|placement| placement.id == id)
            .cloned();
        Box::pin(async move { Ok(placement) })
    }
}

/// Two concurrent requests for a deleted Space share one owner refresh; the
/// second enters `Decision::Reuse` with an empty placement cache and must still
/// answer 404 instead of resurrecting the stale placement through its fallback.
#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_space_is_not_resurrected_by_a_concurrent_owner_refresh_reuse() {
    let wake_backend = server(Router::new().fallback(|request: Request<Body>| async move {
        if request.uri().path().ends_with("/wake") {
            StatusCode::NO_CONTENT.into_response()
        } else {
            (StatusCode::OK, "resurrected").into_response()
        }
    }))
    .await;
    let id: Id = SPACE.parse().unwrap();
    let directory = DeletableDirectory::new(
        vec![("space", placement_with_pod(id, None, Some(Uuid::new_v4())))],
        Vec::new(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway =
        neha_gateway::serve_with_directory(base_config(Vec::new()), listener, directory.clone())
            .await
            .unwrap();
    gateway.set_owner_refresh_cooldown_for_test(Duration::ZERO);
    // Prime the address cache while the Space exists; no Pod is in the
    // snapshot yet, so the cold forward fails 503 without remembering an owner.
    assert_eq!(
        get_response(gateway.addr, "space.neha.example", "/api/me")
            .await
            .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(directory.address_reads.load(Ordering::SeqCst), 2);

    directory.remove("space");
    directory.set_nodes(vec![node(wake_backend.addr, false)]);
    directory.arm_gate();
    let client = crate::http_client();
    let request = || {
        let client = client.clone();
        let addr = gateway.addr;
        async move {
            client
                .get(format!("http://{addr}/api/me"))
                .header("host", "space.neha.example")
                .send()
                .await
                .unwrap()
                .status()
        }
    };
    let first = tokio::spawn(request());
    let second = tokio::spawn(request());
    tokio::time::timeout(Duration::from_secs(5), directory.started.notified())
        .await
        .expect("the first refresh enters nodes_snapshot");
    tokio::time::timeout(Duration::from_secs(5), async {
        while gateway.refresh_waiters_for_test() != 1 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the second request waits for the owner refresh");
    directory.release();
    assert_eq!(first.await.unwrap(), StatusCode::NOT_FOUND);
    assert_eq!(
        second.await.unwrap(),
        StatusCode::NOT_FOUND,
        "the reused decision must not resurrect an authoritatively deleted Space"
    );
    assert_eq!(
        directory.nodes_reads.load(Ordering::SeqCst),
        3,
        "startup plus the priming refresh and the shared refresh"
    );
    assert_eq!(
        directory.address_reads.load(Ordering::SeqCst),
        3,
        "the second request reuses the shared refresh"
    );
    gateway.shutdown().await;
}

/// Space A's slow owner refresh holds the single-flight lock and installs the
/// cooldown; a 421 from Space B's old owner clears B's placement cache while it
/// waits. B's request must reuse its already-resolved placement instead of
/// answering 404 for a live Space.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_refresh_cooldown_does_not_hide_an_invalidated_live_space() {
    let old_owner = server(Router::new().fallback(|request: Request<Body>| async move {
        let path = request.uri().path();
        if path.ends_with("/wake") {
            StatusCode::NO_CONTENT.into_response()
        } else if path.ends_with("/stop-workers") {
            StatusCode::MISDIRECTED_REQUEST.into_response()
        } else {
            (StatusCode::OK, "ok").into_response()
        }
    }))
    .await;
    let space_a = Id::new();
    let space_b = Id::new();
    let placement_a = placement_with_pod(space_a, None, Some(Uuid::new_v4()));
    let placement_b_old = placement(space_b, Some(old_owner.addr));
    let placement_b_new = placement_with_pod(space_b, None, Some(Uuid::new_v4()));
    let mut config = base_config(Vec::new());
    config.trusted_proxies = vec!["127.0.0.1/32".parse().unwrap()];
    let directory = DeletableDirectory::new(
        vec![("alpha", placement_a), ("beta", placement_b_old.clone())],
        vec![node(old_owner.addr, false)],
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = neha_gateway::serve_with_directory(config, listener, directory.clone())
        .await
        .unwrap();
    gateway.set_owner_refresh_cooldown_for_test(Duration::from_secs(300));
    let client = crate::http_client();
    let internal_host = "gateway.internal:7337";

    // Prime Space B's by-id cache with the old owner; its address entry stays empty.
    let prime_target = format!("/internal/spaces/{space_b}/freeze");
    let prime = client
        .post(format!("http://{}{prime_target}", gateway.addr))
        .header("host", internal_host)
        .header(
            "x-neha-gateway-signature",
            GatewaySignature::new(SECRET).sign("POST", &prime_target, internal_host),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(prime.status(), StatusCode::OK);

    // Space B's lease now names only the new owner_pod identity.
    directory.set("beta", placement_b_new);
    directory.arm_gate();
    let a_request = {
        let client = client.clone();
        let addr = gateway.addr;
        tokio::spawn(async move {
            client
                .get(format!("http://{addr}/api/me"))
                .header("host", "alpha.neha.example")
                .send()
                .await
                .unwrap()
                .status()
        })
    };
    tokio::time::timeout(Duration::from_secs(5), directory.started.notified())
        .await
        .expect("Space A's owner refresh enters nodes_snapshot");
    // The 421-triggered refresh from Space B's old owner queues for the lock.
    let moved_target = format!("/internal/spaces/{space_b}/stop-workers");
    let b_moved = {
        let client = client.clone();
        let addr = gateway.addr;
        let signature = GatewaySignature::new(SECRET).sign("POST", &moved_target, internal_host);
        let host = internal_host.to_owned();
        tokio::spawn(async move {
            client
                .post(format!("http://{addr}{moved_target}"))
                .header("host", host)
                .header("x-neha-gateway-signature", signature)
                .send()
                .await
                .unwrap()
                .status()
        })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while gateway.refresh_waiters_for_test() != 1 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the 421-triggered refresh waits for the same lock");
    // Space B's public request caches the new placement, then queues behind it.
    let b_request = {
        let client = client.clone();
        let addr = gateway.addr;
        tokio::spawn(async move {
            client
                .get(format!("http://{addr}/api/me"))
                .header("host", "beta.neha.example")
                .send()
                .await
                .unwrap()
                .status()
        })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while gateway.refresh_waiters_for_test() != 2 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("Space B waits for the owner refresh");
    directory.release();

    assert_eq!(a_request.await.unwrap(), StatusCode::OK);
    assert_eq!(
        b_request.await.unwrap(),
        StatusCode::OK,
        "a live Space whose cache was invalidated by 421 must not become 404 inside the owner-refresh cooldown"
    );
    assert_eq!(b_moved.await.unwrap(), StatusCode::SERVICE_UNAVAILABLE);
    gateway.shutdown().await;
}

/// A dedicated public Pages origin serves only Space-scoped snapshot links,
/// routed by the immutable Space id through the Cluster directory.
#[tokio::test(flavor = "multi_thread")]
async fn a_public_pages_origin_routes_space_snapshots_by_space_id() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::clone(&requests);
    let space = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&state);
        async move {
            record(&state, request).await;
            (StatusCode::OK, "public snapshot")
        }
    }))
    .await;
    let active: Id = Id::new();
    let inactive_id: Id = Id::new();
    let mut inactive = placement(inactive_id, Some(space.addr));
    inactive.active = false;
    let snapshot = snapshot(
        vec![node(space.addr, false)],
        vec![placement(active, Some(space.addr)), inactive],
    );
    let mut config = base_config(Vec::new());
    config.public_pages_origin = Some("https://pages.example.net".to_owned());
    config.unknown_rate_limit = 2;
    let (gateway, _directory) = gateway_with_config(config, snapshot).await;

    // The public origin routes `/p/<space_id>/<token>` to the Space that id
    // names, preserving the public Host and exact path.
    let (status, body) = get_response(
        gateway.addr,
        "pages.example.net",
        &format!("/p/{active}/token-1"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "public snapshot");
    {
        let recorded = requests.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].target, format!("/p/{active}/token-1"));
        assert_eq!(
            recorded[0].headers.get("host").unwrap(),
            "pages.example.net"
        );
    }

    // A disabled or deleted Space answers 404 even though the id lookup keeps
    // it visible for Owner control, and the Space is never contacted.
    let (status, _) = get_response(
        gateway.addr,
        "pages.example.net",
        &format!("/p/{inactive_id}/token-1"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(requests.lock().unwrap().len(), 1);

    // A legacy single-token link, any other path, or another Host never
    // reaches a Space through the public origin.
    for (host, path) in [
        ("pages.example.net", "/p/token-1".to_owned()),
        ("pages.example.net", "/api/me".to_owned()),
        ("other.example.net", format!("/p/{active}/token-1")),
    ] {
        let (status, _) = get_response(gateway.addr, host, &path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{host} {path}");
    }
    assert_eq!(requests.lock().unwrap().len(), 1);

    // An unknown Space id is negative-cached and rate-limited like an unknown
    // subdomain, so an anonymous caller cannot probe the Space directory.
    let unknown: Id = Id::new();
    let path = format!("/p/{unknown}/token-1");
    assert_eq!(
        get_response(gateway.addr, "pages.example.net", &path)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get_response(gateway.addr, "pages.example.net", &path)
            .await
            .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(requests.lock().unwrap().len(), 1);
    gateway.shutdown().await;
}

/// A dedicated public Pages origin forwards Space-scoped public template
/// links, including their `/download` suffix, to the Space their id names.
#[tokio::test(flavor = "multi_thread")]
async fn a_public_pages_origin_routes_public_template_links_by_space_id() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::clone(&requests);
    let space = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&state);
        async move {
            record(&state, request).await;
            (StatusCode::OK, "public template")
        }
    }))
    .await;
    let active: Id = Id::new();
    let inactive_id: Id = Id::new();
    let mut inactive = placement(inactive_id, Some(space.addr));
    inactive.active = false;
    let snapshot = snapshot(
        vec![node(space.addr, false)],
        vec![placement(active, Some(space.addr)), inactive],
    );
    let mut config = base_config(Vec::new());
    config.public_pages_origin = Some("https://pages.example.net".to_owned());
    let (gateway, _directory) = gateway_with_config(config, snapshot).await;

    for path in [
        format!("/t/{active}/token-1"),
        format!("/t/{active}/token-1/download"),
    ] {
        let (status, body) = get_response(gateway.addr, "pages.example.net", &path).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(body, "public template");
        let recorded = requests.lock().unwrap();
        let last = recorded.last().expect("the forwarded request");
        assert_eq!(last.target, path);
        assert_eq!(last.headers.get("host").unwrap(), "pages.example.net");
    }

    // A single-origin token shape, a disabled Space, an extra segment, and a
    // foreign Host never reach a Space through the public origin.
    let forwarded = requests.lock().unwrap().len();
    for (host, path) in [
        ("pages.example.net", "/t/token-1".to_owned()),
        ("pages.example.net", format!("/t/{inactive_id}/token-1")),
        ("pages.example.net", format!("/t/{active}/token-1/extra")),
        (
            "pages.example.net",
            format!("/t/{active}/token-1/download/extra"),
        ),
        ("other.example.net", format!("/t/{active}/token-1")),
    ] {
        let (status, _) = get_response(gateway.addr, host, &path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{host} {path}");
    }
    assert_eq!(requests.lock().unwrap().len(), forwarded);
    gateway.shutdown().await;
}

/// The public-pages origin routes Space-scoped 24-hour temporary Bot chat
/// links (`/c/<space_id>/<token>` and `POST /c/<space_id>/<token>/messages`)
/// to the Space their id names while rejecting single-origin and malformed shapes.
#[tokio::test(flavor = "multi_thread")]
async fn a_public_pages_origin_routes_temp_chat_links_by_space_id() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::clone(&requests);
    let space = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&state);
        async move {
            record(&state, request).await;
            (StatusCode::OK, "temp chat")
        }
    }))
    .await;
    let active: Id = Id::new();
    let inactive_id: Id = Id::new();
    let mut inactive = placement(inactive_id, Some(space.addr));
    inactive.active = false;
    let snapshot = snapshot(
        vec![node(space.addr, false)],
        vec![placement(active, Some(space.addr)), inactive],
    );
    let mut config = base_config(Vec::new());
    config.public_pages_origin = Some("https://pages.example.net".to_owned());
    let (gateway, _directory) = gateway_with_config(config, snapshot).await;

    let page_path = format!("/c/{active}/token-1");
    let (status, body) = get_response(gateway.addr, "pages.example.net", &page_path).await;
    assert_eq!(status, StatusCode::OK, "{page_path}");
    assert_eq!(body, "temp chat");

    let msg_path = format!("/c/{active}/token-1/messages");
    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{}{msg_path}", gateway.addr))
        .header("host", "pages.example.net")
        .header("content-type", "application/json")
        .body(r#"{"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.text().await.unwrap(), "temp chat");

    let forwarded = requests.lock().unwrap().len();
    for (host, path) in [
        ("pages.example.net", "/c/token-1".to_owned()),
        ("pages.example.net", format!("/c/{inactive_id}/token-1")),
        ("pages.example.net", format!("/c/{active}/token-1/extra")),
        (
            "pages.example.net",
            format!("/c/{active}/token-1/messages/extra"),
        ),
        ("other.example.net", format!("/c/{active}/token-1")),
    ] {
        let (status, _) = get_response(gateway.addr, host, &path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{host} {path}");
    }
    assert_eq!(requests.lock().unwrap().len(), forwarded);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_space_domains_route_when_enabled_and_stay_closed_when_disabled() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::clone(&requests);
    let space = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&state);
        async move {
            record(&state, request).await;
            (StatusCode::OK, "custom-domain-space")
        }
    }))
    .await;
    let space_id = Id::new();
    let p = placement(space_id, Some(space.addr));

    // When disabled (default), unknown hosts return 404 without hitting the directory.
    let disabled_config = base_config(Vec::new());
    let (disabled_gw, disabled_dir) = gateway_with_config(
        disabled_config,
        snapshot(vec![node(space.addr, false)], vec![]),
    )
    .await;
    disabled_dir.set_custom_host("team.corp.example", Some(p.clone()));
    let (status, _) = get_response(disabled_gw.addr, "team.corp.example", "/api/me").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(disabled_dir.custom_host_reads(), 0);
    disabled_gw.shutdown().await;

    // When enabled, custom hosts route to their Space Pod preserving Host,
    // unknown hosts are negative-cached and rate-limited, and space-domain-changed
    // invalidates the cached placement immediately.
    let mut enabled_config = base_config(Vec::new());
    enabled_config.allow_custom_space_domains = true;
    enabled_config.unknown_rate_limit = 1;
    enabled_config.trusted_proxies = vec!["127.0.0.1/32".parse().unwrap()];
    let (gw, dir) = gateway_with_config(
        enabled_config,
        snapshot(vec![node(space.addr, false)], vec![p.clone()]),
    )
    .await;
    dir.set_custom_host("team.corp.example", Some(p.clone()));

    let (status, body) = get_response(gw.addr, "team.corp.example", "/api/me").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "custom-domain-space");
    assert_eq!(
        requests
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .headers
            .get("host")
            .unwrap(),
        "team.corp.example"
    );

    // Unknown custom hosts hit negative cache + rate limit.
    let (unknown1, _) = get_response(gw.addr, "unknown.corp.example", "/api/me").await;
    assert_eq!(unknown1, StatusCode::NOT_FOUND);
    let (unknown2, _) = get_response(gw.addr, "unknown.corp.example", "/api/me").await;
    assert_eq!(unknown2, StatusCode::TOO_MANY_REQUESTS);

    // Clearing the custom host + sending internal space-domain-changed evicts the cache.
    dir.set_custom_host("team.corp.example", None);
    let target = format!("/internal/spaces/{space_id}/space-domain-changed");
    let control = signed_internal_post(gw.addr, &target).await;
    assert_eq!(control.status(), StatusCode::OK);
    let (after_evict, _) = get_response(gw.addr, "team.corp.example", "/api/me").await;
    assert_eq!(after_evict, StatusCode::NOT_FOUND);

    gw.shutdown().await;
}

async fn signed_internal_post(addr: SocketAddr, target: &str) -> reqwest::Response {
    let host = addr.to_string();
    let signer = GatewaySignature::new(SECRET.to_vec());
    let signature = signer.sign("POST", target, &host);
    reqwest::Client::new()
        .post(format!("http://{addr}{target}"))
        .header(reqwest::header::HOST, &host)
        .header(neha::cluster::GATEWAY_SIGNATURE_HEADER, signature)
        .send()
        .await
        .expect("internal post")
}

async fn read_http_headers(stream: &mut tokio::net::TcpStream) {
    let mut request = Vec::new();
    loop {
        let mut byte = [0_u8; 1];
        stream.read_exact(&mut byte).await.unwrap();
        request.push(byte[0]);
        if request.ends_with(b"\r\n\r\n") {
            return;
        }
        assert!(request.len() < 16 * 1024, "the upgrade request is bounded");
    }
}

async fn websocket_handshake(addr: SocketAddr) -> tokio::net::TcpStream {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = "GET /api/socket HTTP/1.1\r\nHost: space.neha.example\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    loop {
        let mut byte = [0_u8; 1];
        stream.read_exact(&mut byte).await.unwrap();
        response.push(byte[0]);
        if response.ends_with(b"\r\n\r\n") {
            break;
        }
        assert!(
            response.len() < 16 * 1024,
            "the upgrade headers are bounded"
        );
    }
    assert!(response.starts_with(b"HTTP/1.1 101"), "{response:?}");
    stream
}

async fn raw_websocket(addr: SocketAddr) -> WebSocketStream<tokio::net::TcpStream> {
    let stream = websocket_handshake(addr).await;
    WebSocketStream::from_raw_socket(stream, Role::Client, None).await
}
