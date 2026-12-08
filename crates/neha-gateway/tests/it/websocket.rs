//! WebSocket upgrades cross the Gateway as opaque, idle-bounded TCP streams.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use futures_util::SinkExt as _;
use futures_util::StreamExt as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::{Message as ClientMessage, Role};

use crate::support::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_websocket_upgrade_retries_once_and_tunnels_frames() {
    let old_count = Arc::new(AtomicUsize::new(0));
    let new_count = Arc::new(AtomicUsize::new(0));
    let old_state = Arc::clone(&old_count);
    let new_state = Arc::clone(&new_count);
    let new = server(Router::new().route(
        "/api/socket",
        axum::routing::get(|request: axum::extract::WebSocketUpgrade| async move {
            new_state.fetch_add(1, Ordering::SeqCst);
            upgrade(request).await
        }),
    ))
    .await;
    let new_addr = new.addr.to_string();
    let old = server(Router::new().fallback(move |request: Request<Body>| {
        let count = Arc::clone(&old_state);
        let owner = new_addr.clone();
        async move {
            count.fetch_add(1, Ordering::SeqCst);
            let _ = request;
            Response::builder()
                .status(StatusCode::MISDIRECTED_REQUEST)
                .header(OWNER_HEADER, owner)
                .body(Body::empty())
                .unwrap()
        }
    }))
    .await;
    let snapshot = snapshot(
        vec![node(old.addr, false), node(new.addr, false)],
        vec![placement(SPACE.parse().unwrap(), Some(old.addr))],
    );
    let (gateway, _directory, _roots) = gateway(vec![], snapshot).await;
    let mut websocket = raw_websocket(gateway.addr).await;
    websocket
        .send(ClientMessage::Text("hello".into()))
        .await
        .unwrap();
    assert_eq!(
        websocket.next().await.unwrap().unwrap(),
        ClientMessage::Text("hello".into())
    );
    websocket.close(None).await.unwrap();
    assert_eq!(old_count.load(Ordering::SeqCst), 1);
    assert_eq!(new_count.load(Ordering::SeqCst), 1);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_activity_in_either_direction_keeps_the_tunnel_alive() {
    let backend = server(Router::new().route(
        "/api/socket",
        axum::routing::get(|websocket: axum::extract::WebSocketUpgrade| async move {
            websocket.on_upgrade(|mut socket| async move {
                let mut ticks = tokio::time::interval(Duration::from_millis(10));
                for _ in 0..30 {
                    ticks.tick().await;
                    if socket
                        .send(axum::extract::ws::Message::Text("tick".into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            })
        }),
    ))
    .await;
    let snapshot = snapshot(
        vec![node(backend.addr, false)],
        vec![placement(SPACE.parse().unwrap(), Some(backend.addr))],
    );
    let (gateway, _directory, _roots) =
        gateway_with_options(vec![], snapshot, Vec::new(), Duration::from_millis(100)).await;
    let mut websocket = raw_websocket(gateway.addr).await;
    for _ in 0..30 {
        let message = tokio::time::timeout(Duration::from_secs(1), websocket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(message, ClientMessage::Text("tick".into()));
    }
    websocket.close(None).await.unwrap();
    gateway.shutdown().await;
}

const OWNER_HEADER: &str = "x-neha-owner-addr";

async fn upgrade(websocket: axum::extract::WebSocketUpgrade) -> Response {
    websocket.on_upgrade(|mut socket| async move {
        while let Some(Ok(message)) = socket.recv().await {
            if matches!(
                message,
                axum::extract::ws::Message::Text(_) | axum::extract::ws::Message::Binary(_)
            ) && socket.send(message).await.is_err()
            {
                break;
            }
        }
    })
}

async fn raw_websocket(addr: std::net::SocketAddr) -> WebSocketStream<tokio::net::TcpStream> {
    raw_websocket_at(addr, "/api/socket", "space.neha.example").await
}

async fn raw_websocket_at(
    addr: std::net::SocketAddr,
    path: &str,
    host: &str,
) -> WebSocketStream<tokio::net::TcpStream> {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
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
    WebSocketStream::from_raw_socket(stream, Role::Client, None).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_single_origin_websocket_upgrade_reaches_the_default_owner() {
    let owner = server(Router::new().route(
        "/api/socket",
        axum::routing::get(|request: axum::extract::WebSocketUpgrade| async move {
            upgrade(request).await
        }),
    ))
    .await;
    let snapshot = snapshot_at(
        "default",
        vec![node(owner.addr, false)],
        vec![placement(SPACE.parse().unwrap(), Some(owner.addr))],
    );
    let host = server(Router::new().fallback(|| async { "host" })).await;
    let (gateway, _directory, _roots) = single_space_gateway(vec![host], snapshot).await;
    let mut websocket = raw_websocket_at(gateway.addr, "/api/socket", DOMAIN).await;
    websocket
        .send(ClientMessage::Text("root upgrade".into()))
        .await
        .unwrap();
    assert_eq!(
        websocket.next().await.unwrap().unwrap(),
        ClientMessage::Text("root upgrade".into())
    );
    websocket.close(None).await.unwrap();
    gateway.shutdown().await;
}
