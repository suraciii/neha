//! Standalone `neha-relay` optional `[push]` integration tests.
//!
//! Drives the real relay listener over raw HTTP/1.1 so the shared route
//! handlers, invite-token auth, SSE stream, and in-memory mailbox are all
//! exercised together.

use std::net::SocketAddr;
use std::time::SystemTime;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use neha_relay::config::{AuthMode, Config, generate_token};
use neha_relay::server::{RunningRelay, start};
use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::time::{Duration, timeout};

const HOST: &str = "relay.test";
const ORIGIN: &str = "https://relay.test";
const TOKEN: &str = "test-invite-token";

fn push_config(enabled: bool) -> Config {
    let mut config = Config::new(HOST).expect("relay.test is a valid domain");
    config.listen = "127.0.0.1:0".parse().expect("ephemeral public listener");
    config.internal_listen = "127.0.0.1:0".parse().expect("ephemeral internal listener");
    config.token = Some(TOKEN.to_owned());
    config.set_push_enabled_for_test(enabled);
    config
}

async fn send_request_with_host(
    addr: SocketAddr,
    host: Option<&str>,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect relay");
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(host) = host {
        request.push_str(&format!("Host: {host}\r\n"));
    }
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut response = Vec::new();
    timeout(Duration::from_secs(10), stream.read_to_end(&mut response))
        .await
        .expect("response timeout")
        .expect("read response");
    let text = String::from_utf8_lossy(&response).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text.as_str(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    (status, head.to_owned(), body.to_owned())
}

async fn send_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String, String) {
    send_request_with_host(addr, Some(HOST), method, path, headers, body).await
}

fn has_header(head: &str, expected_lower: &str) -> bool {
    head.lines()
        .any(|line| line.trim().eq_ignore_ascii_case(expected_lower))
}

async fn open_sse_stream(addr: SocketAddr, body: &str) -> (u16, String, TcpStream, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect relay");
    let request = format!(
        "POST /api/push-relay/stream HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {ORIGIN}\r\nAccept: text/event-stream\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write stream request");
    let mut buffer = Vec::new();
    let header_end = loop {
        let mut chunk = [0_u8; 2048];
        let read = timeout(Duration::from_secs(10), stream.read(&mut chunk))
            .await
            .expect("stream header timeout")
            .expect("read stream header");
        assert!(read > 0, "stream closed before headers");
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(index) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break index;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let rest = String::from_utf8_lossy(&buffer[header_end + 4..]).into_owned();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    (status, head, stream, rest)
}

async fn start_relay(enabled: bool) -> RunningRelay {
    start(push_config(enabled))
        .await
        .expect("relay starts on ephemeral ports")
}

#[tokio::test]
async fn push_relay_requires_an_invite_token_and_is_disabled_by_default() {
    let disabled = start_relay(false).await;
    let addr = disabled.public_addr();
    let (status, _, _) = send_request(
        addr,
        "POST",
        "/api/push-relay/channels",
        &[
            ("Origin", ORIGIN),
            ("Authorization", &format!("Bearer {TOKEN}")),
        ],
        "{}",
    )
    .await;
    assert_eq!(status, 404, "push routes answer 404 while [push] is off");
    let (status, _, _) = send_request(addr, "GET", "/api/push-relay", &[], "").await;
    assert_eq!(status, 404);
    disabled.shutdown().await;

    let enabled = start_relay(true).await;
    let addr = enabled.public_addr();
    let (status, head, _) = send_request(
        addr,
        "POST",
        "/api/push-relay/channels",
        &[("Origin", ORIGIN)],
        "{}",
    )
    .await;
    assert_eq!(status, 401, "missing invite token");
    assert!(
        has_header(&head, "cache-control: no-store"),
        "401 must carry Cache-Control: no-store: {head}"
    );
    let (status, head, _) = send_request(
        addr,
        "POST",
        "/api/push-relay/channels",
        &[("Origin", ORIGIN), ("Authorization", "Bearer wrong-token")],
        "{}",
    )
    .await;
    assert_eq!(status, 403, "wrong invite token");
    assert!(
        has_header(&head, "cache-control: no-store"),
        "403 must carry Cache-Control: no-store: {head}"
    );
    let (status, _, _) = send_request(
        addr,
        "POST",
        "/api/push-relay/channels",
        &[
            ("Origin", "https://other.example"),
            ("Authorization", &format!("Bearer {TOKEN}")),
        ],
        "{}",
    )
    .await;
    assert_eq!(status, 403, "foreign Origin");
    let (status, head, body) = send_request(
        addr,
        "POST",
        "/api/push-relay/channels",
        &[
            ("Origin", ORIGIN),
            ("Authorization", &format!("Bearer {TOKEN}")),
        ],
        "{}",
    )
    .await;
    assert_eq!(status, 201, "valid invite token creates a channel");
    assert!(
        has_header(&head, "cache-control: no-store"),
        "POST /channels must carry Cache-Control: no-store: {head}"
    );
    let created: Value = serde_json::from_str(&body).expect("channel JSON");
    let channel_id = created["channel_id"].as_str().expect("channel id");
    assert_eq!(
        created["push_url"].as_str(),
        Some(format!("https://{HOST}/api/push-relay/push/{channel_id}").as_str())
    );
    enabled.shutdown().await;
}

#[tokio::test]
async fn push_relay_round_trips_ciphertext_through_poll_stream_and_ack() {
    let relay = start_relay(true).await;
    let addr = relay.public_addr();
    let auth_header = format!("Bearer {TOKEN}");
    let (status, _, body) = send_request(
        addr,
        "POST",
        "/api/push-relay/channels",
        &[("Origin", ORIGIN), ("Authorization", &auth_header)],
        "{}",
    )
    .await;
    assert_eq!(status, 201);
    let created: Value = serde_json::from_str(&body).expect("channel JSON");
    let channel_id = created["channel_id"]
        .as_str()
        .expect("channel id")
        .to_owned();
    let stream_token = created["stream_token"]
        .as_str()
        .expect("stream token")
        .to_owned();
    let credentials = serde_json::json!({
        "channels": [{"channel_id": channel_id, "stream_token": stream_token}]
    })
    .to_string();

    // Poll path: store (with mixed-case Content-Encoding), fetch, acknowledge.
    let (status, _, _) = send_request(
        addr,
        "POST",
        &format!("/api/push-relay/push/{channel_id}"),
        &[("Content-Encoding", "AES128GCM"), ("TTL", "300")],
        "ciphertext-1",
    )
    .await;
    assert_eq!(status, 201);
    let (status, head, body) = send_request(
        addr,
        "POST",
        "/api/push-relay/poll",
        &[("Origin", ORIGIN)],
        &credentials,
    )
    .await;
    assert_eq!(status, 200);
    assert!(
        has_header(&head, "cache-control: no-store"),
        "POST /poll must carry Cache-Control: no-store: {head}"
    );
    let polled: Value = serde_json::from_str(&body).expect("poll JSON");
    let messages = polled["messages"].as_array().expect("messages array");
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0]["channel_id"].as_str(),
        Some(channel_id.as_str())
    );
    assert_eq!(
        messages[0]["encoding"].as_str(),
        Some("aes128gcm"),
        "stored encoding is canonical lowercase"
    );
    assert_eq!(
        messages[0]["payload"].as_str(),
        Some(BASE64_STANDARD.encode(b"ciphertext-1").as_str())
    );
    let first_id = messages[0]["id"].as_str().expect("message id").to_owned();
    let ack = serde_json::json!({
        "channels": [{
            "channel_id": channel_id,
            "stream_token": stream_token,
            "message_ids": [first_id]
        }]
    })
    .to_string();
    let (status, head, body) = send_request(
        addr,
        "POST",
        "/api/push-relay/ack",
        &[("Origin", ORIGIN)],
        &ack,
    )
    .await;
    assert_eq!(status, 200);
    assert!(
        has_header(&head, "cache-control: no-store"),
        "POST /ack must carry Cache-Control: no-store: {head}"
    );
    let acked: Value = serde_json::from_str(&body).expect("ack JSON");
    assert_eq!(acked["acknowledged"], 1);
    let (status, _, body) = send_request(
        addr,
        "POST",
        "/api/push-relay/poll",
        &[("Origin", ORIGIN)],
        &credentials,
    )
    .await;
    assert_eq!(status, 200);
    let empty: Value = serde_json::from_str(&body).expect("poll JSON");
    assert_eq!(empty["messages"].as_array().map(Vec::len), Some(0));

    // SSE path: open the stream, push a second message, and read it live.
    let (status, head, mut stream, mut received) = open_sse_stream(addr, &credentials).await;
    assert_eq!(status, 200, "stream headers: {head}");
    assert!(
        head.to_ascii_lowercase()
            .contains("content-type: text/event-stream")
    );
    assert!(
        head.to_ascii_lowercase()
            .contains("cache-control: no-cache")
    );
    assert!(head.to_ascii_lowercase().contains("x-accel-buffering: no"));
    let (status, _, _) = send_request(
        addr,
        "POST",
        &format!("/api/push-relay/push/{channel_id}"),
        &[("Content-Encoding", "aes128gcm"), ("TTL", "300")],
        "ciphertext-2",
    )
    .await;
    assert_eq!(status, 201);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !received.contains("event: message") || !received.contains("Y2lwaGVydGV4dC0y") {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "live SSE event did not arrive: {received}"
        );
        let mut chunk = [0_u8; 4096];
        let read = timeout(remaining, stream.read(&mut chunk))
            .await
            .expect("live SSE timeout")
            .expect("read live SSE");
        if read == 0 {
            break;
        }
        received.push_str(&String::from_utf8_lossy(&chunk[..read]));
    }
    assert!(received.contains("event: message"), "received: {received}");
    assert!(
        received.contains("Y2lwaGVydGV4dC0y"),
        "received: {received}"
    );
    drop(stream);

    // Capability-token delete; the channel is gone afterwards.
    let delete = serde_json::json!({"stream_token": stream_token}).to_string();
    let (status, head, _) = send_request(
        addr,
        "DELETE",
        &format!("/api/push-relay/channels/{channel_id}"),
        &[("Origin", ORIGIN)],
        &delete,
    )
    .await;
    assert_eq!(status, 204);
    assert!(
        has_header(&head, "cache-control: no-store"),
        "DELETE /channels/{{id}} must carry Cache-Control: no-store: {head}"
    );
    let (status, _, _) = send_request(
        addr,
        "POST",
        &format!("/api/push-relay/push/{channel_id}"),
        &[("Content-Encoding", "aes128gcm"), ("TTL", "300")],
        "ciphertext-3",
    )
    .await;
    assert_eq!(status, 404);
    let (status, _, _) = send_request(
        addr,
        "POST",
        "/api/push-relay/poll",
        &[("Origin", ORIGIN)],
        &credentials,
    )
    .await;
    assert_eq!(status, 401);
    relay.shutdown().await;
}

#[tokio::test]
async fn push_relay_enforces_five_channels_per_invite_token() {
    let relay = start_relay(true).await;
    let addr = relay.public_addr();
    let auth_header = format!("Bearer {TOKEN}");
    for index in 0..5 {
        let (status, _, _) = send_request(
            addr,
            "POST",
            "/api/push-relay/channels",
            &[("Origin", ORIGIN), ("Authorization", &auth_header)],
            "{}",
        )
        .await;
        assert_eq!(status, 201, "channel {index} creation");
    }
    let (status, _, body) = send_request(
        addr,
        "POST",
        "/api/push-relay/channels",
        &[("Origin", ORIGIN), ("Authorization", &auth_header)],
        "{}",
    )
    .await;
    assert_eq!(status, 409, "sixth channel is refused: {body}");
    relay.shutdown().await;
}

#[tokio::test]
async fn push_relay_refuses_auth_mode_off() {
    let mut config = push_config(true);
    config.auth_mode = AuthMode::Off;
    let error = start(config)
        .await
        .err()
        .expect("push needs invite-token auth");
    assert!(
        error
            .to_string()
            .contains("push.enabled requires auth.mode"),
        "{error}"
    );
}

#[tokio::test]
async fn push_relay_announces_shutdown_to_open_streams() {
    let relay = start_relay(true).await;
    let addr = relay.public_addr();
    let auth_header = format!("Bearer {TOKEN}");
    let (status, _, body) = send_request(
        addr,
        "POST",
        "/api/push-relay/channels",
        &[("Origin", ORIGIN), ("Authorization", &auth_header)],
        "{}",
    )
    .await;
    assert_eq!(status, 201);
    let created: Value = serde_json::from_str(&body).expect("channel JSON");
    let channel_id = created["channel_id"].as_str().expect("channel id");
    let stream_token = created["stream_token"].as_str().expect("stream token");
    let credentials = serde_json::json!({
        "channels": [{"channel_id": channel_id, "stream_token": stream_token}]
    })
    .to_string();
    let (status, head, mut stream, mut received) = open_sse_stream(addr, &credentials).await;
    assert_eq!(status, 200, "stream headers: {head}");
    let shutdown = tokio::spawn(async move { relay.shutdown().await });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !received.contains(": shutdown") {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "shutdown comment did not arrive: {received}"
        );
        let mut chunk = [0_u8; 1024];
        let read = timeout(remaining, stream.read(&mut chunk))
            .await
            .expect("shutdown comment timeout")
            .expect("read shutdown comment");
        if read == 0 {
            break;
        }
        received.push_str(&String::from_utf8_lossy(&chunk[..read]));
    }
    assert!(received.contains(": shutdown"), "received: {received}");
    let mut tail = Vec::new();
    timeout(Duration::from_secs(5), stream.read_to_end(&mut tail))
        .await
        .expect("stream should close after shutdown")
        .expect("read stream tail");
    timeout(Duration::from_secs(5), shutdown)
        .await
        .expect("relay shutdown timeout")
        .expect("relay shutdown task");
}

#[tokio::test]
async fn push_relay_allows_owner_invite_token_delete_and_refuses_other_bearers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tokens_path = dir.path().join("tokens.toml");
    let token_a = generate_token("alice", 2).expect("token a");
    let token_b = generate_token("bob", 2).expect("token b");
    std::fs::write(
        &tokens_path,
        format!("{}\n{}", token_a.entry, token_b.entry),
    )
    .expect("write tokens");
    let mut config = push_config(true);
    config.token = None;
    config.tokens_file = Some(tokens_path);
    let relay = start(config).await.expect("start relay");
    let addr = relay.public_addr();

    let (status, _, body) = send_request(
        addr,
        "POST",
        "/api/push-relay/channels",
        &[
            ("Origin", ORIGIN),
            ("Authorization", &format!("Bearer {}", token_a.token)),
        ],
        "{}",
    )
    .await;
    assert_eq!(status, 201);
    let created: Value = serde_json::from_str(&body).expect("channel JSON");
    let channel_id = created["channel_id"].as_str().expect("channel id");
    let stream_token = created["stream_token"].as_str().expect("stream token");
    let credentials = serde_json::json!({
        "channels": [{"channel_id": channel_id, "stream_token": stream_token}]
    })
    .to_string();
    let (status, _, mut stream, _) = open_sse_stream(addr, &credentials).await;
    assert_eq!(status, 200);

    // Another user's invite token and an unknown bearer both answer 404 and leave the channel alive.
    let (status, _, _) = send_request(
        addr,
        "DELETE",
        &format!("/api/push-relay/channels/{channel_id}"),
        &[
            ("Origin", ORIGIN),
            ("Authorization", &format!("Bearer {}", token_b.token)),
        ],
        "",
    )
    .await;
    assert_eq!(
        status, 404,
        "another invite token cannot delete the channel"
    );
    let (status, _, _) = send_request(
        addr,
        "DELETE",
        &format!("/api/push-relay/channels/{channel_id}"),
        &[("Origin", ORIGIN), ("Authorization", "Bearer wrong-token")],
        "",
    )
    .await;
    assert_eq!(status, 404, "wrong bearer token answers 404");

    // The owner's invite token deletes the channel and wakes/closes its SSE stream.
    let (status, head, _) = send_request(
        addr,
        "DELETE",
        &format!("/api/push-relay/channels/{channel_id}"),
        &[
            ("Origin", ORIGIN),
            ("Authorization", &format!("Bearer {}", token_a.token)),
        ],
        "",
    )
    .await;
    assert_eq!(status, 204);
    assert!(has_header(&head, "cache-control: no-store"));
    let mut tail = Vec::new();
    timeout(Duration::from_secs(5), stream.read_to_end(&mut tail))
        .await
        .expect("SSE stream closes promptly when deleted by owner invite token")
        .expect("read SSE tail");

    relay.shutdown().await;
}

#[tokio::test]
async fn push_relay_revokes_channels_when_their_invite_token_is_removed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tokens_path = dir.path().join("tokens.toml");
    let token_a = generate_token("alice", 2).expect("token a");
    let token_b = generate_token("bob", 2).expect("token b");
    std::fs::write(
        &tokens_path,
        format!("{}\n{}", token_a.entry, token_b.entry),
    )
    .expect("write tokens");
    let mut config = push_config(true);
    config.token = None;
    config.tokens_file = Some(tokens_path.clone());
    config.set_token_refresh_interval_for_test(Duration::from_millis(20));
    let relay = start(config).await.expect("start relay");
    let addr = relay.public_addr();

    let (status, _, body_a) = send_request(
        addr,
        "POST",
        "/api/push-relay/channels",
        &[
            ("Origin", ORIGIN),
            ("Authorization", &format!("Bearer {}", token_a.token)),
        ],
        "{}",
    )
    .await;
    assert_eq!(status, 201);
    let created_a: Value = serde_json::from_str(&body_a).expect("channel A");
    let chan_a = created_a["channel_id"].as_str().expect("id A").to_owned();
    let tok_a = created_a["stream_token"]
        .as_str()
        .expect("tok A")
        .to_owned();

    let (status, _, body_b) = send_request(
        addr,
        "POST",
        "/api/push-relay/channels",
        &[
            ("Origin", ORIGIN),
            ("Authorization", &format!("Bearer {}", token_b.token)),
        ],
        "{}",
    )
    .await;
    assert_eq!(status, 201);
    let created_b: Value = serde_json::from_str(&body_b).expect("channel B");
    let chan_b = created_b["channel_id"].as_str().expect("id B").to_owned();
    let tok_b = created_b["stream_token"]
        .as_str()
        .expect("tok B")
        .to_owned();

    let creds_a = serde_json::json!({
        "channels": [{"channel_id": chan_a, "stream_token": tok_a}]
    })
    .to_string();
    let creds_b = serde_json::json!({
        "channels": [{"channel_id": chan_b, "stream_token": tok_b}]
    })
    .to_string();
    let (status, _, mut stream_a, _) = open_sse_stream(addr, &creds_a).await;
    assert_eq!(status, 200);

    // Revoke token A while keeping token B active; the background token
    // refresh prunes token A's channel and wakes its SSE stream.
    let replacement = tempfile::NamedTempFile::new_in(dir.path()).expect("temporary tokens file");
    std::fs::write(replacement.path(), &token_b.entry).expect("write replacement tokens");
    let file = std::fs::File::options()
        .write(true)
        .open(replacement.path())
        .expect("open replacement tokens");
    file.set_modified(SystemTime::now() + Duration::from_secs(2))
        .expect("bump mtime");
    drop(file);
    replacement
        .persist(&tokens_path)
        .expect("replace tokens atomically");

    // Token B continues working while the background refresh revokes token
    // A's channel.
    let (status, _, _) = send_request(
        addr,
        "POST",
        &format!("/api/push-relay/push/{chan_b}"),
        &[("Content-Encoding", "aes128gcm"), ("TTL", "300")],
        "for-bob",
    )
    .await;
    assert_eq!(status, 201);

    let mut tail = Vec::new();
    timeout(Duration::from_secs(5), stream_a.read_to_end(&mut tail))
        .await
        .expect("revoked owner SSE stream closes promptly")
        .expect("read revoked SSE tail");

    let (status, _, _) = send_request(
        addr,
        "POST",
        &format!("/api/push-relay/push/{chan_a}"),
        &[("Content-Encoding", "aes128gcm"), ("TTL", "300")],
        "for-alice",
    )
    .await;
    assert_eq!(status, 404, "revoked channel refuses pushes");
    let (status, _, _) = send_request(
        addr,
        "POST",
        "/api/push-relay/poll",
        &[("Origin", ORIGIN)],
        &creds_a,
    )
    .await;
    assert_eq!(status, 401, "revoked channel refuses poll");

    let (status, _, body) = send_request(
        addr,
        "POST",
        "/api/push-relay/poll",
        &[("Origin", ORIGIN)],
        &creds_b,
    )
    .await;
    assert_eq!(status, 200);
    let polled: Value = serde_json::from_str(&body).expect("bob poll");
    assert_eq!(polled["messages"].as_array().map(Vec::len), Some(1));

    relay.shutdown().await;
}

#[tokio::test]
async fn push_relay_enforces_relay_authority_host_header() {
    let relay = start_relay(true).await;
    let addr = relay.public_addr();
    let auth = format!("Bearer {TOKEN}");

    for host in [Some("evil.example"), Some("203.0.113.1"), None] {
        let (status, _, _) = send_request_with_host(
            addr,
            host,
            "POST",
            "/api/push-relay/channels",
            &[("Authorization", &auth)],
            "{}",
        )
        .await;
        assert_eq!(status, 404, "host {host:?} must be refused");
    }

    let loopback = format!("127.0.0.1:{}", addr.port());
    let (status, _, _) = send_request_with_host(
        addr,
        Some(&loopback),
        "POST",
        "/api/push-relay/channels",
        &[("Authorization", &auth)],
        "{}",
    )
    .await;
    assert_eq!(status, 201, "loopback Host authority is accepted");

    relay.shutdown().await;
}
