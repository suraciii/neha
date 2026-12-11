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
use neha_gateway::{ClusterSnapshot, SpacePlacement};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::{Message as ClientMessage, Role};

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
    let client = reqwest::Client::new();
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
    let response = reqwest::Client::new()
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
    let response = reqwest::Client::new()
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
    let response = reqwest::Client::new()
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
    let response = reqwest::Client::new()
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
    assert!(response.starts_with("HTTP/1.1 421"), "{response}");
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
    let client = reqwest::Client::new();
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
    let status = reqwest::Client::new()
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
    let text = reqwest::Client::new()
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
    let selected = neha_gateway::rendezvous::select(SPACE, &nodes)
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
    reqwest::Client::new()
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

    let target = format!("/internal/spaces/{SPACE}/freeze");
    let signature = GatewaySignature::new(SECRET).sign("POST", &target, "gateway.internal:7337");
    let status = reqwest::Client::new()
        .post(format!("http://{}{target}", gateway.addr))
        .header("host", "gateway.internal:7337")
        .header("x-neha-gateway-signature", signature)
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::NO_CONTENT);
    let total = *first_count.lock().unwrap() + *second_count.lock().unwrap();
    assert_eq!(total, 2, "cold control must not wake or forward");

    let status = reqwest::Client::new()
        .post(format!("http://{}{target}", gateway.addr))
        .header("host", "gateway.internal:7337")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::FORBIDDEN);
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
    let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead.local_addr().unwrap();
    drop(dead);
    let id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(dead_addr, false), node(new.addr, false)],
        vec![placement(id, Some(dead_addr))],
    );
    let (gateway, directory, _roots) = gateway(Vec::new(), initial).await;
    let client = reqwest::Client::new();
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
    let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead.local_addr().unwrap();
    drop(dead);
    let id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(dead_addr, false), node(backend.addr, false)],
        vec![placement(id, Some(dead_addr))],
    );
    let (gateway, directory, _roots) = gateway(Vec::new(), initial).await;
    directory.set(snapshot(
        vec![node(backend.addr, false)],
        vec![placement(id, None)],
    ));
    let reads = directory.reads();

    let response = reqwest::Client::new()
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
    let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead.local_addr().unwrap();
    drop(dead);
    let id = SPACE.parse().unwrap();
    let nodes = vec![
        node(dead_addr, false),
        node(middle.addr, false),
        node(final_owner.addr, false),
    ];
    let initial = snapshot(nodes.clone(), vec![placement(id, Some(dead_addr))]);
    let (gateway, directory, _roots) = gateway(Vec::new(), initial).await;
    directory.set(snapshot(nodes, vec![placement(id, Some(middle.addr))]));
    let reads = directory.reads();

    let response = reqwest::Client::new()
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
    let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead.local_addr().unwrap();
    drop(dead);
    let id: Id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(dead_addr, false)],
        vec![placement(id, Some(dead_addr))],
    );
    let (gateway, directory, _roots) = gateway(Vec::new(), initial).await;
    gateway.set_misdirected_refresh_cooldown_for_test(Duration::ZERO);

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

    let response = reqwest::Client::new()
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
    let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead.local_addr().unwrap();
    drop(dead);
    let id = SPACE.parse().unwrap();
    let initial = snapshot(
        vec![node(dead_addr, false), node(backend.addr, false)],
        vec![placement(id, Some(dead_addr))],
    );
    let (gateway, directory, _roots) = gateway(Vec::new(), initial).await;
    directory.set(snapshot(
        vec![node(backend.addr, false)],
        vec![placement(id, Some(backend.addr))],
    ));
    let reads = directory.reads();
    let body = vec![9_u8; 128 * 1024];

    let response = reqwest::Client::new()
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
    directory.set(snapshot(Vec::new(), vec![placement(id, None)]));
    let reads = directory.reads();

    let response = reqwest::Client::new()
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
    let client = reqwest::Client::new();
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
    let client = reqwest::Client::new();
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
    let client = reqwest::Client::new();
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
        directory.reads(),
        2,
        "the negative hit must not read PostgreSQL"
    );
    directory.set(snapshot(
        vec![node(backend.addr, false)],
        vec![placement(Id::new(), Some(backend.addr))],
    ));
    gateway.refresh().await.unwrap();
    assert_eq!(directory.reads(), 3);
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
                    active: false,
                },
            ),
            (
                deleted,
                SpacePlacement {
                    id: deleted,
                    owner: None,
                    active: false,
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
    let client = reqwest::Client::new();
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
                    active: false,
                },
            ),
            (
                deleted,
                SpacePlacement {
                    id: deleted,
                    owner: Some(backend.addr),
                    active: false,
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
                active: false,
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
    let client = reqwest::Client::new();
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
    let client = reqwest::Client::new();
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
    directory.set(snapshot(
        vec![node(healthy.addr, false)],
        vec![placement(id, Some(healthy.addr))],
    ));
    let reads = directory.reads();

    let response = tokio::time::timeout(
        Duration::from_secs(5),
        reqwest::Client::new()
            .get(format!("http://{}/api/me", gateway.addr))
            .header("host", "space.neha.example")
            .send(),
    )
    .await
    .expect("the Gateway must bound stalled response headers")
    .unwrap();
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
        secret: SECRET.to_vec(),
        trusted_proxies: Vec::new(),
        connect_timeout: Duration::from_millis(750),
        response_header_timeout: Duration::from_millis(150),
        refresh_interval: Duration::from_secs(300),
        websocket_idle_timeout: Duration::from_secs(300),
        unknown_rate_limit: 2,
        unknown_rate_window: Duration::from_secs(10),
    };
    let gw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = neha_gateway::serve_with_directory(config, gw_listener, directory)
        .await
        .unwrap();

    let response = tokio::time::timeout(
        Duration::from_secs(5),
        reqwest::Client::new()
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
    let upload = reqwest::Client::new()
        .post(format!("http://{}/upload", gateway.addr))
        .header("host", "space.neha.example")
        .body(reqwest::Body::wrap_stream(upload_stream))
        .send()
        .await
        .unwrap();
    assert_eq!(upload.status(), StatusCode::OK);
    assert_eq!(upload.text().await.unwrap(), "9216");

    let download = reqwest::Client::new()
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
    let stale = server(Router::new().fallback(move |request: Request<Body>| {
        let requests = Arc::clone(&stale_state);
        async move {
            let _ = request;
            requests.fetch_add(1, Ordering::SeqCst);
            StatusCode::MISDIRECTED_REQUEST.into_response()
        }
    }))
    .await;
    let live_requests = Arc::new(Mutex::new(Vec::new()));
    let live_state = Arc::clone(&live_requests);
    let live = server(Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&live_state);
        async move {
            let recorded = record(&state, request).await;
            if recorded.target.ends_with("/wake") {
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
    let reads = directory.reads();
    let client = reqwest::Client::new();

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
    let selected = neha_gateway::rendezvous::select(SPACE, &nodes)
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

    let response = reqwest::Client::new()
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
    // Stop the Host listener and wait until its address refuses connections.
    drop(roots.remove(0));
    let reservation = loop {
        match TcpListener::bind(root_addr).await {
            Ok(listener) => break listener,
            Err(_) => tokio::time::sleep(Duration::from_millis(1)).await,
        }
    };
    drop(reservation);

    gateway.set_root_connect_retry_delay_for_test(Duration::from_millis(300));
    let started = std::time::Instant::now();
    let status = reqwest::Client::new()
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
    let status = reqwest::Client::new()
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
    let client = reqwest::Client::new();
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

/// A directory whose startup read succeeds and every later read fails.
struct FailingDirectory {
    snapshot: ClusterSnapshot,
    reads: AtomicUsize,
}

impl neha_gateway::ClusterDirectory for FailingDirectory {
    fn snapshot(
        &self,
    ) -> futures_util::future::BoxFuture<'_, Result<ClusterSnapshot, neha_gateway::DirectoryError>>
    {
        let read = self.reads.fetch_add(1, Ordering::SeqCst);
        let snapshot = self.snapshot.clone();
        Box::pin(async move {
            if read == 0 {
                Ok(snapshot)
            } else {
                Err(neha_gateway::DirectoryError(
                    "the routing directory is unavailable".to_owned(),
                ))
            }
        })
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
        snapshot: snapshot(
            vec![node(stale.addr, false)],
            vec![placement(id, Some(stale.addr))],
        ),
        reads: AtomicUsize::new(0),
    });
    let config = neha_gateway::Config {
        domain: DOMAIN.to_owned(),
        root_upstreams: Vec::new(),
        single_space_address: None,
        secret: SECRET.to_vec(),
        trusted_proxies: Vec::new(),
        connect_timeout: Duration::from_millis(750),
        response_header_timeout: Duration::from_secs(30),
        refresh_interval: Duration::from_secs(300),
        websocket_idle_timeout: Duration::from_secs(300),
        unknown_rate_limit: 2,
        unknown_rate_window: Duration::from_secs(10),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = neha_gateway::serve_with_directory(config, listener, directory.clone())
        .await
        .unwrap();
    gateway.set_misdirected_refresh_cooldown_for_test(Duration::from_secs(10));
    let reads = directory.reads.load(Ordering::SeqCst);
    assert_eq!(reads, 1, "the Gateway starts from one successful read");

    let client = reqwest::Client::new();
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
