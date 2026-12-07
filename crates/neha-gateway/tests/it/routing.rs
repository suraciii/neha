//! Routing, signing, replay, cache, and cold-Space behavior through real TCP.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::IntoResponse;
use axum::response::Response;
use neha::id::Id;
use neha_gateway::{ClusterSnapshot, GatewaySignature, SpacePlacement};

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
        signature.verifies(
            &axum::http::Method::GET,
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
    let snapshot = snapshot(
        vec![node(owner.addr, false)],
        vec![placement(SPACE.parse().unwrap(), Some(owner.addr))],
    );
    let (gateway, _directory, _roots) = gateway(vec![], snapshot).await;
    let response = reqwest::Client::new()
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    assert!(response.headers().get(OWNER_HEADER).is_none());
    assert!(evil_requests.lock().unwrap().is_empty());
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
    let signature = GatewaySignature::new(SECRET).sign(
        &axum::http::Method::POST,
        &target,
        "gateway.internal:7337",
    );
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
        "the 421 path must not refresh"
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
            StatusCode::OK
        }
    }))
    .await;
    let middle = server(Router::new().fallback(|request: Request<Body>| async move {
        let _ = request;
        misdirected("127.0.0.1:9")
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
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    assert_eq!(
        directory.reads(),
        reads + 1,
        "the 421 path must not refresh"
    );
    assert!(final_requests.lock().unwrap().is_empty());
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
        let signed = signature.sign(&axum::http::Method::POST, &target, "gateway.internal:7337");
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
        let signed = signature.sign(&axum::http::Method::POST, &target, "gateway.internal:7337");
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
        let signed = signature.sign(&axum::http::Method::POST, &target, "gateway.internal:7337");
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
