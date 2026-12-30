//! Integration tests for the built-in Push Relay on the real Host listener.

use std::time::Duration;

use reqwest::StatusCode;
use serde_json::{Value, json};

use super::DOMAIN;
use super::Fixture;
use super::single_origin::SingleFixture;

/// Parses an SSE chunk stream until one event arrives or the deadline passes.
async fn next_sse_event(
    response: &mut reqwest::Response,
    buffer: &mut String,
) -> Option<(String, Value)> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(frame) = take_frame(buffer) {
            return Some(frame);
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let chunk = tokio::time::timeout(remaining, response.chunk())
            .await
            .ok()?
            .ok()??;
        buffer.push_str(&String::from_utf8_lossy(&chunk));
    }
}

fn take_frame(buffer: &mut String) -> Option<(String, Value)> {
    let end = buffer.find("\n\n")?;
    let frame = buffer[..end].to_owned();
    buffer.drain(..end + 2);
    let mut event = String::new();
    let mut data = String::new();
    for line in frame.lines() {
        if let Some(value) = line.strip_prefix("event: ") {
            event = value.to_owned();
        } else if let Some(value) = line.strip_prefix("data: ") {
            data.push_str(value);
        }
    }
    if data.is_empty() {
        return take_frame(buffer);
    }
    Some((
        event,
        serde_json::from_str(&data).expect("an SSE JSON payload"),
    ))
}

async fn create_channel(fixture: &SingleFixture, cookie: &str) -> Value {
    let response = fixture
        .post("/api/push-relay/channels", Some(cookie), json!({}))
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    response.json().await.expect("a created channel")
}

async fn push_ciphertext(
    fixture: &SingleFixture,
    channel_id: &str,
    body: &[u8],
    ttl: &str,
) -> reqwest::Response {
    fixture
        .client
        .post(format!("{}/api/push-relay/push/{channel_id}", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::CONTENT_ENCODING, "aes128gcm")
        .header("ttl", ttl)
        .body(body.to_vec())
        .send()
        .await
        .expect("a push response")
}

#[tokio::test(flavor = "multi_thread")]
async fn push_relay_channel_push_stream_poll_ack_round_trip() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;

    // Unauthenticated channel management is refused.
    let anonymous = fixture
        .post("/api/push-relay/channels", None, json!({}))
        .await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

    let first = create_channel(&fixture, &cookie).await;
    let channel_id = first["channel_id"].as_str().expect("channel id").to_owned();
    let stream_token = first["stream_token"]
        .as_str()
        .expect("stream token")
        .to_owned();
    assert_eq!(
        first["push_url"],
        json!(format!(
            "{}/api/push-relay/push/{channel_id}",
            fixture.origin
        ))
    );
    assert!(channel_id.len() >= 16 && channel_id.len() <= 64);
    // Only the token digest is persisted.
    let stored = fixture
        ._running
        .hosting
        .cp
        .store()
        .push_relay_channel_token_hash_for_test(&channel_id)
        .await
        .expect("store read")
        .expect("channel row");
    assert_ne!(stored, stream_token.as_bytes());
    assert_eq!(
        stored,
        neha_host::store::hash_token(&stream_token).to_vec(),
        "the stored value is the token's SHA-256 digest"
    );

    // The Space advertises the relay URL through GET /api/push.
    let status = fixture.get("/api/push", Some(&cookie)).await;
    assert_eq!(status.status(), StatusCode::OK);
    let status: Value = status.json().await.expect("push status");
    assert_eq!(
        status["relay_url"],
        json!(format!("{}/api/push-relay", fixture.origin))
    );

    // Standard Web Push validation.
    let missing_encoding = fixture
        .client
        .post(format!("{}/api/push-relay/push/{channel_id}", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .header("ttl", "60")
        .body(vec![1_u8; 64])
        .send()
        .await
        .unwrap();
    assert_eq!(
        missing_encoding.status(),
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    let wrong_encoding = fixture
        .client
        .post(format!("{}/api/push-relay/push/{channel_id}", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::CONTENT_ENCODING, "gzip")
        .header("ttl", "60")
        .body(vec![1_u8; 64])
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_encoding.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let bad_ttl = push_ciphertext(&fixture, &channel_id, &[1_u8; 64], "86401").await;
    assert_eq!(bad_ttl.status(), StatusCode::BAD_REQUEST);
    let missing_ttl = fixture
        .client
        .post(format!("{}/api/push-relay/push/{channel_id}", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::CONTENT_ENCODING, "aes128gcm")
        .body(vec![1_u8; 64])
        .send()
        .await
        .unwrap();
    assert_eq!(missing_ttl.status(), StatusCode::BAD_REQUEST);
    let too_large = push_ciphertext(&fixture, &channel_id, &vec![7_u8; 16 * 1024 + 1], "60").await;
    assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let unknown = push_ciphertext(&fixture, "abcdefghijklmnop", &[1_u8; 64], "60").await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);

    // One ciphertext is stored byte-for-byte and readable by poll.
    let ciphertext: Vec<u8> = (0..200_u8).collect();
    let accepted = push_ciphertext(&fixture, &channel_id, &ciphertext, "60").await;
    assert_eq!(accepted.status(), StatusCode::CREATED);
    let poll = fixture
        .post(
            "/api/push-relay/poll",
            None,
            json!({"channels": [{"channel_id": channel_id, "stream_token": stream_token}]}),
        )
        .await;
    assert_eq!(poll.status(), StatusCode::OK);
    let poll: Value = poll.json().await.expect("poll body");
    let messages = poll["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["channel_id"], json!(channel_id));
    assert_eq!(messages[0]["encoding"], json!("aes128gcm"));
    assert_eq!(messages[0]["ttl"], json!(60));
    let payload = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        messages[0]["payload"].as_str().expect("base64 payload"),
    )
    .expect("valid base64");
    assert_eq!(payload, ciphertext, "the relay stores ciphertext unchanged");
    let message_id = messages[0]["id"].as_str().expect("message id").to_owned();

    // The SSE stream delivers the backlog with the required headers, then a
    // live push wakes it without waiting for the poll interval.
    let mut stream_response = fixture
        .client
        .post(format!("{}/api/push-relay/stream", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .bearer_auth(format!("{channel_id}:{stream_token}"))
        .send()
        .await
        .expect("a stream response");
    assert_eq!(stream_response.status(), StatusCode::OK);
    assert_eq!(
        stream_response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/event-stream")
    );
    assert_eq!(
        stream_response
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-cache")
    );
    assert_eq!(
        stream_response
            .headers()
            .get("x-accel-buffering")
            .and_then(|value| value.to_str().ok()),
        Some("no")
    );
    let mut buffer = String::new();
    let (event, data) = next_sse_event(&mut stream_response, &mut buffer)
        .await
        .expect("the stored backlog");
    assert_eq!(event, "message");
    assert_eq!(data["id"], json!(message_id));

    let live: Vec<u8> = (0..64_u8).map(|value| value.wrapping_mul(3)).collect();
    let accepted = push_ciphertext(&fixture, &channel_id, &live, "30").await;
    assert_eq!(accepted.status(), StatusCode::CREATED);
    let (event, data) = next_sse_event(&mut stream_response, &mut buffer)
        .await
        .expect("the live push");
    assert_eq!(event, "message");
    assert_eq!(data["channel_id"], json!(channel_id));
    let live_payload = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        data["payload"].as_str().expect("base64 payload"),
    )
    .expect("valid base64");
    assert_eq!(live_payload, live);
    let live_id = data["id"].as_str().expect("live id").to_owned();
    drop(stream_response);

    // Ack deletes only ids belonging to the authenticated channel. Prove it
    // while the target message still exists: another channel naming its id
    // removes nothing, and the owner's own ack then removes it.
    let foreign = create_channel(&fixture, &cookie).await;
    let foreign_id = foreign["channel_id"].as_str().unwrap().to_owned();
    let foreign_token = foreign["stream_token"].as_str().unwrap().to_owned();
    let foreign_ack = fixture
        .post(
            "/api/push-relay/ack",
            None,
            json!({"channels": [{"channel_id": foreign_id, "stream_token": foreign_token, "message_ids": [message_id]}]}),
        )
        .await;
    assert_eq!(foreign_ack.status(), StatusCode::OK);
    let foreign_ack: Value = foreign_ack.json().await.expect("foreign ack");
    assert_eq!(
        foreign_ack["acknowledged"],
        json!(0),
        "another channel cannot ack a message id it does not own"
    );
    let poll = fixture
        .post(
            "/api/push-relay/poll",
            None,
            json!({"channels": [{"channel_id": channel_id, "stream_token": stream_token}]}),
        )
        .await;
    let poll: Value = poll.json().await.expect("poll body");
    assert_eq!(
        poll["messages"].as_array().expect("messages").len(),
        2,
        "the foreign ack did not remove the channel's message"
    );
    let ack = fixture
        .post(
            "/api/push-relay/ack",
            None,
            json!({"channels": [
                {"channel_id": channel_id, "stream_token": stream_token, "message_ids": [message_id, live_id, "foreign-id"]}
            ]}),
        )
        .await;
    assert_eq!(ack.status(), StatusCode::OK);
    let ack: Value = ack.json().await.expect("ack body");
    assert_eq!(ack["acknowledged"], json!(2));
    let poll = fixture
        .post(
            "/api/push-relay/poll",
            None,
            json!({"channels": [{"channel_id": channel_id, "stream_token": stream_token}]}),
        )
        .await;
    let poll: Value = poll.json().await.expect("poll body");
    assert!(
        poll["messages"].as_array().expect("messages").is_empty(),
        "acked messages are gone"
    );

    // Wrong credentials are refused, and the credential never rides in a URL
    // query.
    let wrong_token = fixture
        .post(
            "/api/push-relay/poll",
            None,
            json!({"channels": [{"channel_id": channel_id, "stream_token": "wrong"}]}),
        )
        .await;
    assert_eq!(wrong_token.status(), StatusCode::UNAUTHORIZED);
    let query = fixture
        .post(
            &format!("/api/push-relay/poll?channel_id={channel_id}&stream_token={stream_token}"),
            None,
            json!({}),
        )
        .await;
    assert_eq!(query.status(), StatusCode::BAD_REQUEST);

    // Deleting by session or by stream token removes the channel and its queue.
    let deleted = fixture
        .delete(&format!("/api/push-relay/channels/{foreign_id}"), &cookie)
        .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    let gone = push_ciphertext(&fixture, &foreign_id, &[9_u8; 32], "60").await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);

    // A capability delete needs no Session cookie: the stream token alone
    // deletes the channel and its queued ciphertexts.
    let token_owned = create_channel(&fixture, &cookie).await;
    let token_owned_id = token_owned["channel_id"].as_str().unwrap().to_owned();
    let token_owned_secret = token_owned["stream_token"].as_str().unwrap().to_owned();
    let accepted = push_ciphertext(&fixture, &token_owned_id, &[5_u8; 32], "60").await;
    assert_eq!(accepted.status(), StatusCode::CREATED);
    let deleted = fixture
        .client
        .delete(format!(
            "{}/api/push-relay/channels/{token_owned_id}",
            fixture.base
        ))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {token_owned_secret}"),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    let gone = push_ciphertext(&fixture, &token_owned_id, &[5_u8; 32], "60").await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
    let wrong_delete = fixture
        .client
        .delete(format!(
            "{}/api/push-relay/channels/{token_owned_id}",
            fixture.base
        ))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .header(reqwest::header::AUTHORIZATION, "Bearer wrong")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_delete.status(), StatusCode::NOT_FOUND);

    // An explicit wrong Bearer never falls back to a valid Session cookie, and
    // a valid Host Session Bearer deletes a channel owned by that Account.
    let bearer_owned = create_channel(&fixture, &cookie).await;
    let bearer_owned_id = bearer_owned["channel_id"].as_str().unwrap().to_owned();
    let wrong_bearer_with_cookie = fixture
        .client
        .delete(format!(
            "{}/api/push-relay/channels/{bearer_owned_id}",
            fixture.base
        ))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .header(reqwest::header::COOKIE, &cookie)
        .header(reqwest::header::AUTHORIZATION, "Bearer wrong")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_bearer_with_cookie.status(), StatusCode::NOT_FOUND);
    let still_alive = push_ciphertext(&fixture, &bearer_owned_id, &[7_u8; 32], "60").await;
    assert_eq!(still_alive.status(), StatusCode::CREATED);

    let host_session_token = cookie
        .split_once('=')
        .expect("host session cookie name=value")
        .1;
    let bearer_deleted = fixture
        .client
        .delete(format!(
            "{}/api/push-relay/channels/{bearer_owned_id}",
            fixture.base
        ))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {host_session_token}"),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(bearer_deleted.status(), StatusCode::NO_CONTENT);
    let gone = push_ciphertext(&fixture, &bearer_owned_id, &[7_u8; 32], "60").await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);

    let deleted = fixture
        .delete(&format!("/api/push-relay/channels/{channel_id}"), &cookie)
        .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    let invalid = fixture
        .post(
            "/api/push-relay/stream",
            None,
            json!({"channels": [{"channel_id": channel_id, "stream_token": stream_token}]}),
        )
        .await;
    assert_eq!(invalid.status(), StatusCode::UNAUTHORIZED);

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn push_relay_stream_multiplexes_channels_from_a_json_body_and_expires_ttl() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;
    let relay = &fixture._running.hosting.cp.push_relay;
    relay.set_stream_timings(Duration::from_secs(60), Duration::from_millis(25));
    let first = create_channel(&fixture, &cookie).await;
    let second = create_channel(&fixture, &cookie).await;
    let first_id = first["channel_id"].as_str().unwrap().to_owned();
    let first_token = first["stream_token"].as_str().unwrap().to_owned();
    let second_id = second["channel_id"].as_str().unwrap().to_owned();
    let second_token = second["stream_token"].as_str().unwrap().to_owned();

    // A message whose TTL already elapsed is never returned by poll.
    let now = neha_host::control_plane::push_relay::relay_now();
    fixture
        ._running
        .hosting
        .cp
        .store()
        .enqueue_push_relay_message(&first_id, &[1_u8; 16], "aes128gcm", 1, now - 2_000_000)
        .await
        .expect("expired message");

    let mut response = fixture
        .client
        .post(format!("{}/api/push-relay/stream", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"channels": [
            {"channel_id": first_id, "stream_token": first_token},
            {"channel_id": second_id, "stream_token": second_token}
        ]}))
        .send()
        .await
        .expect("a stream response");
    assert_eq!(response.status(), StatusCode::OK);
    let mut buffer = String::new();

    // Push a fresh message on `second_id` FIRST (leaving the expired
    // `[1_u8; 16]` row on `first_id` untouched in the store, since writing to
    // `first_id` purges expired rows on `first_id`). Because poll queries both
    // channels ordered by `created_at ASC, id ASC`, receiving `[3_u8; 24]` on
    // `second_id` as the very first SSE event proves poll filtered out the
    // expired `first_id` backlog entry without sleeping for an idle timeout.
    let accepted = push_ciphertext(&fixture, &second_id, &[3_u8; 24], "60").await;
    assert_eq!(accepted.status(), StatusCode::CREATED);
    let (event, data) = next_sse_event(&mut response, &mut buffer)
        .await
        .expect("the second channel message");
    assert_eq!(event, "message");
    assert_eq!(data["channel_id"], json!(second_id));
    let second_payload = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        data["payload"].as_str().expect("base64 payload"),
    )
    .expect("valid base64");
    assert_eq!(
        second_payload, [3_u8; 24],
        "the expired message on first_id is not delivered before the fresh message"
    );

    let accepted = push_ciphertext(&fixture, &first_id, &[2_u8; 24], "60").await;
    assert_eq!(accepted.status(), StatusCode::CREATED);
    let (event, data) = next_sse_event(&mut response, &mut buffer)
        .await
        .expect("the first channel message on the same stream");
    assert_eq!(event, "message");
    assert_eq!(data["channel_id"], json!(first_id));
    let first_payload = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        data["payload"].as_str().expect("base64 payload"),
    )
    .expect("valid base64");
    assert_eq!(first_payload, [2_u8; 24]);

    drop(response);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn push_relay_enforces_channel_quota_rate_limit_eviction_and_inactivity() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;
    let relay = &fixture._running.hosting.cp.push_relay;
    relay.set_rate_limit(2, Duration::from_secs(60));
    relay.set_stream_timings(Duration::from_millis(60), Duration::from_millis(25));

    // Five channels are allowed; the sixth is refused.
    let mut channels = Vec::new();
    for _ in 0..5 {
        channels.push(create_channel(&fixture, &cookie).await);
    }
    let sixth = fixture
        .post("/api/push-relay/channels", Some(&cookie), json!({}))
        .await;
    assert_eq!(sixth.status(), StatusCode::CONFLICT);

    let first = &channels[0];
    let first_id = first["channel_id"].as_str().unwrap().to_owned();
    let first_token = first["stream_token"].as_str().unwrap().to_owned();

    // The third push inside the window is rate-limited.
    for index in 0..2 {
        let accepted = push_ciphertext(&fixture, &first_id, &[index as u8; 32], "60").await;
        assert_eq!(accepted.status(), StatusCode::CREATED);
    }
    let limited = push_ciphertext(&fixture, &first_id, &[9_u8; 32], "60").await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    relay.set_rate_limit(1000, Duration::from_secs(60));

    // Fifty-one further pushes keep only the newest fifty: the first two
    // rate-limit test payloads are evicted.
    for index in 0..51_u8 {
        let accepted = push_ciphertext(&fixture, &first_id, &[index; 32], "60").await;
        assert_eq!(accepted.status(), StatusCode::CREATED);
    }
    let poll = fixture
        .post(
            "/api/push-relay/poll",
            None,
            json!({"channels": [{"channel_id": first_id, "stream_token": first_token}]}),
        )
        .await;
    let poll: Value = poll.json().await.expect("poll body");
    let messages = poll["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 50);
    let decode = |message: &Value| {
        base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            message["payload"].as_str().expect("payload"),
        )
        .expect("base64")
    };
    assert_eq!(decode(&messages[0]), vec![1_u8; 32]);
    assert_eq!(decode(&messages[49]), vec![50_u8; 32]);

    // An idle channel answers 410 Gone rather than 404, and GC collects it.
    let now = neha_host::control_plane::push_relay::relay_now();
    fixture
        ._running
        .hosting
        .cp
        .store()
        .expire_push_relay_channel_for_test(
            &first_id,
            now - neha_host::store::push_relay::CHANNEL_INACTIVE_NANOS - 1,
        )
        .await
        .expect("expire the channel");
    let gone = push_ciphertext(&fixture, &first_id, &[1_u8; 32], "60").await;
    assert_eq!(gone.status(), StatusCode::GONE);
    let poll = fixture
        .post(
            "/api/push-relay/poll",
            None,
            json!({"channels": [{"channel_id": first_id, "stream_token": first_token}]}),
        )
        .await;
    assert_eq!(poll.status(), StatusCode::UNAUTHORIZED);

    // Deleting the Host Session cascades its channels.
    let second_id = channels[1]["channel_id"].as_str().unwrap().to_owned();
    let second_token = channels[1]["stream_token"].as_str().unwrap().to_owned();
    let logout = fixture
        .post("/api/host/logout", Some(&cookie), json!({}))
        .await;
    assert_eq!(logout.status(), StatusCode::OK);
    let deleted = push_ciphertext(&fixture, &second_id, &[1_u8; 32], "60").await;
    assert_eq!(deleted.status(), StatusCode::NOT_FOUND);
    let poll = fixture
        .post(
            "/api/push-relay/poll",
            None,
            json!({"channels": [{"channel_id": second_id, "stream_token": second_token}]}),
        )
        .await;
    assert_eq!(poll.status(), StatusCode::UNAUTHORIZED);

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn push_relay_stream_keepalive_and_shutdown_end_the_connection() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;
    let relay = &fixture._running.hosting.cp.push_relay;
    relay.set_stream_timings(Duration::from_millis(80), Duration::from_millis(40));
    let channel = create_channel(&fixture, &cookie).await;
    let channel_id = channel["channel_id"].as_str().unwrap().to_owned();
    let stream_token = channel["stream_token"].as_str().unwrap().to_owned();

    let mut response = fixture
        .client
        .post(format!("{}/api/push-relay/stream", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .json(&json!({"channels": [{"channel_id": channel_id, "stream_token": stream_token}]}))
        .send()
        .await
        .expect("a stream response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(relay.active_streams(), 1, "the live stream is counted");

    // No message arrives, so the keep-alive comment is the first frame.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut text = String::new();
    loop {
        if text.contains(": keepalive\n\n") {
            break;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "no keep-alive arrived: {text:?}");
        let chunk = tokio::time::timeout(remaining, response.chunk())
            .await
            .expect("a chunk before the deadline")
            .expect("a chunk result")
            .expect("a body chunk");
        text.push_str(&String::from_utf8_lossy(&chunk));
    }

    // Shutting the deployment ends the long stream promptly so the listener
    // stops within its grace.
    fixture._running.hosting.cp.begin_shutdown();
    let mut closed = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), response.chunk()).await {
            Ok(Ok(Some(_))) => continue,
            Ok(Ok(None)) | Ok(Err(_)) | Err(_) => {
                closed = true;
                break;
            }
        }
    }
    assert!(closed, "shutdown ends the open stream");
    for _ in 0..100 {
        if relay.active_streams() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(relay.active_streams(), 0);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn push_relay_stream_switches_polling_when_notification_health_changes() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;
    let relay = &fixture._running.hosting.cp.push_relay;
    // Keep the healthy fallback at its production thirty seconds; shorten only
    // the degraded fallback so the test stays fast.
    relay.set_stream_timings(Duration::from_secs(60), Duration::from_millis(25));
    let channel = create_channel(&fixture, &cookie).await;
    let channel_id = channel["channel_id"].as_str().unwrap().to_owned();
    let stream_token = channel["stream_token"].as_str().unwrap().to_owned();
    let store = fixture._running.hosting.cp.store();
    let now = neha_host::control_plane::push_relay::relay_now();
    // Store the initial backlog without a wake so opening the stream does not
    // leave a targeted wake ahead of the notification-health change.
    store
        .enqueue_push_relay_message(&channel_id, &[1_u8; 16], "aes128gcm", 60, now)
        .await
        .expect("stored initial ciphertext");
    let mut stream = fixture
        .client
        .post(format!("{}/api/push-relay/stream", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .json(&json!({"channels": [{"channel_id": channel_id, "stream_token": stream_token}]}))
        .send()
        .await
        .expect("a stream response");
    assert_eq!(stream.status(), StatusCode::OK);
    let mut buffer = String::new();
    let (_, initial) = next_sse_event(&mut stream, &mut buffer)
        .await
        .expect("the stream replays its initial backlog");
    assert_eq!(initial["channel_id"], json!(channel_id));

    // Degrading notifications wakes the open stream. The sentinel consumes that
    // wake, and the probe stored without any wake then proves the stream rebuilt
    // its poll timer at the degraded interval instead of keeping the
    // thirty-second healthy one.
    relay.set_notify_healthy(false);
    store
        .enqueue_push_relay_message(&channel_id, &[2_u8; 16], "aes128gcm", 60, now + 1)
        .await
        .expect("stored sentinel");
    let (_, sentinel) = next_sse_event(&mut stream, &mut buffer)
        .await
        .expect("the health-change wake delivers the sentinel");
    assert_eq!(sentinel["channel_id"], json!(channel_id));

    store
        .enqueue_push_relay_message(&channel_id, &[3_u8; 16], "aes128gcm", 60, now + 2)
        .await
        .expect("stored probe");
    let (event, probe) = next_sse_event(&mut stream, &mut buffer)
        .await
        .expect("the rebuilt degraded interval delivers the probe promptly");
    assert_eq!(event, "message");
    assert_eq!(probe["channel_id"], json!(channel_id));

    drop(stream);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn push_relay_can_be_disabled_at_runtime() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;
    let channel = create_channel(&fixture, &cookie).await;
    let channel_id = channel["channel_id"].as_str().unwrap().to_owned();
    fixture._running.hosting.cp.push_relay.set_enabled(false);
    let disabled = fixture
        .post("/api/push-relay/channels", Some(&cookie), json!({}))
        .await;
    assert_eq!(disabled.status(), StatusCode::NOT_FOUND);
    let disabled = push_ciphertext(&fixture, &channel_id, &[1_u8; 32], "60").await;
    assert_eq!(disabled.status(), StatusCode::NOT_FOUND);
    fixture._running.hosting.cp.push_relay.set_enabled(true);
    let enabled = fixture
        .post("/api/push-relay/channels", Some(&cookie), json!({}))
        .await;
    assert_eq!(enabled.status(), StatusCode::CREATED);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn push_relay_rejects_oversized_bodies_and_malformed_authorization() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;
    let channel = create_channel(&fixture, &cookie).await;
    let channel_id = channel["channel_id"].as_str().unwrap().to_owned();

    // Both an over-limit body and an oversized chunked body answer 413, not
    // a generic 400 read error.
    let exact = push_ciphertext(&fixture, &channel_id, &vec![1_u8; 16 * 1024], "60").await;
    assert_eq!(exact.status(), StatusCode::CREATED);
    let over = push_ciphertext(&fixture, &channel_id, &vec![1_u8; 16 * 1024 + 1], "60").await;
    assert_eq!(over.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let huge = push_ciphertext(&fixture, &channel_id, &vec![1_u8; 32 * 1024], "60").await;
    assert_eq!(huge.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let credentials = vec![b' '; 32 * 1024];
    let oversized_poll = fixture
        .client
        .post(format!("{}/api/push-relay/poll", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .header(reqwest::header::COOKIE, &cookie)
        .body(credentials)
        .send()
        .await
        .unwrap();
    assert_eq!(oversized_poll.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // A malformed Authorization never falls back to a valid Session cookie.
    for header in ["Basic abc", "Bearer", "Bearer   "] {
        let create = fixture
            .client
            .post(format!("{}/api/push-relay/channels", fixture.base))
            .header(reqwest::header::HOST, &fixture.authority)
            .header(reqwest::header::ORIGIN, &fixture.origin)
            .header(reqwest::header::COOKIE, &cookie)
            .header(reqwest::header::AUTHORIZATION, header)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            create.status(),
            StatusCode::UNAUTHORIZED,
            "create with {header:?}"
        );
    }
    // The same rule guards delete: a malformed header never deletes via the
    // Session cookie, while a valid capability token still works.
    let delete_malformed = fixture
        .client
        .delete(format!(
            "{}/api/push-relay/channels/{channel_id}",
            fixture.base
        ))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .header(reqwest::header::COOKIE, &cookie)
        .header(reqwest::header::AUTHORIZATION, "Basic abc")
        .send()
        .await
        .unwrap();
    assert_eq!(delete_malformed.status(), StatusCode::UNAUTHORIZED);
    let still_there = push_ciphertext(&fixture, &channel_id, &[2_u8; 32], "60").await;
    assert_eq!(still_there.status(), StatusCode::CREATED);

    // Malformed Origin and a foreign Origin are refused on session routes.
    let foreign_origin = fixture
        .client
        .post(format!("{}/api/push-relay/channels", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, "https://evil.example")
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign_origin.status(), StatusCode::FORBIDDEN);

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn push_relay_stream_keeps_an_idle_space_passivatable() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;
    let space_id = fixture
        ._running
        .hosting
        .cp
        .default_space_id()
        .await
        .unwrap()
        .unwrap();
    let channel = create_channel(&fixture, &cookie).await;
    let channel_id = channel["channel_id"].as_str().unwrap().to_owned();
    let stream_token = channel["stream_token"].as_str().unwrap().to_owned();

    // A relay stream lives on the Host plane and never touches the default
    // Space's connection state, so an idle Space still passivates while the
    // relay stream is open.
    fixture
        ._running
        .hosting
        .cp
        .push_relay
        .set_stream_timings(Duration::from_secs(60), Duration::from_millis(50));
    let mut stream = fixture
        .client
        .post(format!("{}/api/push-relay/stream", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"channels": [{"channel_id": channel_id, "stream_token": stream_token}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(stream.status(), StatusCode::OK);
    let server = fixture
        ._running
        .space_server_for_test(space_id)
        .await
        .expect("the default Space is open");
    assert!(
        neha_space::test_support::server::passivation_due_for_test(&server, Duration::ZERO),
        "an open Push Relay stream does not keep the Space alive"
    );
    let accepted = push_ciphertext(&fixture, &channel_id, &[4_u8; 32], "60").await;
    assert_eq!(accepted.status(), StatusCode::CREATED);
    let mut buffer = String::new();
    let (event, data) = next_sse_event(&mut stream, &mut buffer)
        .await
        .expect("the open stream receives the ciphertext");
    assert_eq!(event, "message");
    assert_eq!(data["channel_id"], json!(channel_id));
    drop(stream);

    // In SingleOrigin the Host Session names the default Space, so the
    // channel records it and member removal or Space deletion cascades.
    let me = fixture
        .get("/api/host/me", Some(&cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    let account: neha::id::Id = me["id"].as_str().unwrap().parse().unwrap();
    let rows = fixture
        ._running
        .hosting
        .cp
        .store()
        .list_push_relay_channels(account, neha_host::control_plane::push_relay::relay_now())
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].space_id, Some(space_id));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn push_relay_space_session_channel_cascades_on_space_delete() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Relay").await;
    let space_id = space["id"].as_str().unwrap().to_owned();
    let address = space["address"].as_str().unwrap().to_owned();
    let (_host, space_cookie) = fixture.enter_space(&root_cookie, &space_id, &address).await;

    // The Space Session resolves on the root Host plane and records its Space.
    let created = fixture
        .post(
            "/api/push-relay/channels",
            DOMAIN,
            Some(&space_cookie),
            json!({}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: Value = created.json().await.unwrap();
    let channel_id = created["channel_id"].as_str().unwrap().to_owned();
    let stream_token = created["stream_token"].as_str().unwrap().to_owned();
    let (account, _) = fixture.root_account(&root_cookie).await.unwrap();
    let rows = fixture
        ._running
        .hosting
        .cp
        .store()
        .list_push_relay_channels(
            account.id,
            neha_host::control_plane::push_relay::relay_now(),
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    let expected_space: neha::id::Id = space_id.parse().unwrap();
    assert_eq!(rows[0].space_id, Some(expected_space));

    let accepted = fixture
        .client
        .post(format!("{}/api/push-relay/push/{channel_id}", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::CONTENT_ENCODING, "aes128gcm")
        .header("ttl", "60")
        .body(vec![7_u8; 32])
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::CREATED);
    let deleted = fixture.delete_space(&root_cookie, &space_id, "Relay").await;
    assert!(
        deleted.status().is_success(),
        "Space delete status: {}",
        deleted.status()
    );
    let gone = fixture
        .client
        .post(format!("{}/api/push-relay/push/{channel_id}", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::CONTENT_ENCODING, "aes128gcm")
        .header("ttl", "60")
        .body(vec![7_u8; 32])
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
    let poll = fixture
        .post(
            "/api/push-relay/poll",
            DOMAIN,
            None,
            json!({"channels": [{"channel_id": channel_id, "stream_token": stream_token}]}),
        )
        .await;
    assert_eq!(poll.status(), StatusCode::UNAUTHORIZED);
    fixture._running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn push_relay_stream_caps_targeted_wake_revocation_and_cache_headers() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;
    let relay = &fixture._running.hosting.cp.push_relay;
    relay.set_stream_limits(1, 2);
    relay.set_stream_timings(Duration::from_secs(60), Duration::from_secs(60));
    relay.set_touch_interval(Duration::from_secs(60));

    // Non-SSE Push Relay routes carry Cache-Control: no-store.
    let created_response = fixture
        .post("/api/push-relay/channels", Some(&cookie), json!({}))
        .await;
    assert_eq!(created_response.status(), StatusCode::CREATED);
    assert_eq!(
        created_response
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let chan_a: Value = created_response.json().await.unwrap();
    let chan_a_id = chan_a["channel_id"].as_str().unwrap().to_owned();
    let chan_a_token = chan_a["stream_token"].as_str().unwrap().to_owned();

    let chan_b = create_channel(&fixture, &cookie).await;
    let chan_b_id = chan_b["channel_id"].as_str().unwrap().to_owned();
    let chan_b_token = chan_b["stream_token"].as_str().unwrap().to_owned();

    let chan_c = create_channel(&fixture, &cookie).await;
    let chan_c_id = chan_c["channel_id"].as_str().unwrap().to_owned();
    let chan_c_token = chan_c["stream_token"].as_str().unwrap().to_owned();

    let open_stream = |id: String, token: String| {
        fixture
            .client
            .post(format!("{}/api/push-relay/stream", fixture.base))
            .header(reqwest::header::HOST, &fixture.authority)
            .header(reqwest::header::ORIGIN, &fixture.origin)
            .json(&json!({"channels": [{"channel_id": id, "stream_token": token}]}))
            .send()
    };

    // Stream 1 on chan_a succeeds and keeps Cache-Control: no-cache.
    let mut stream_a = open_stream(chan_a_id.clone(), chan_a_token.clone())
        .await
        .unwrap();
    assert_eq!(stream_a.status(), StatusCode::OK);
    assert_eq!(
        stream_a
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-cache")
    );
    assert_eq!(relay.active_streams(), 1);

    // Second stream on chan_a hits the per-channel cap (429 + no-store).
    let per_channel_capped = open_stream(chan_a_id.clone(), chan_a_token.clone())
        .await
        .unwrap();
    assert_eq!(per_channel_capped.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        per_channel_capped
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(relay.active_streams(), 1);

    // Stream 2 on chan_b fills the per-Host cap.
    let mut stream_b = open_stream(chan_b_id.clone(), chan_b_token.clone())
        .await
        .unwrap();
    assert_eq!(stream_b.status(), StatusCode::OK);
    assert_eq!(relay.active_streams(), 2);

    // Stream 3 on chan_c hits the per-Host cap (503 + no-store).
    let host_capped = open_stream(chan_c_id.clone(), chan_c_token.clone())
        .await
        .unwrap();
    assert_eq!(host_capped.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        host_capped
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(relay.active_streams(), 2);

    // Targeted wakeup delivers chan_b immediately even with a 60s poll interval.
    let accepted = push_ciphertext(&fixture, &chan_b_id, &[42_u8; 24], "60").await;
    assert_eq!(accepted.status(), StatusCode::CREATED);
    let mut buffer_b = String::new();
    let (event, data) = next_sse_event(&mut stream_b, &mut buffer_b)
        .await
        .expect("targeted wake delivers chan_b");
    assert_eq!(event, "message");
    assert_eq!(data["channel_id"], json!(chan_b_id));

    // Deleting chan_a wakes and closes stream_a immediately via
    // WakeSignal::Revoked even though touch_interval is 60s, and releases its
    // RAII slot.
    let deleted = fixture
        .delete(&format!("/api/push-relay/channels/{chan_a_id}"), &cookie)
        .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    let mut closed = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(100), stream_a.chunk()).await {
            Ok(Ok(Some(_))) => continue,
            Ok(Ok(None)) | Ok(Err(_)) => {
                closed = true;
                break;
            }
            Err(_) => continue,
        }
    }
    assert!(closed, "deleting a channel closes its open SSE stream");
    for _ in 0..100 {
        if relay.active_streams() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(relay.active_streams(), 1);

    // Runtime disable closes remaining open streams promptly.
    relay.set_enabled(false);
    let mut closed_b = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(100), stream_b.chunk()).await {
            Ok(Ok(Some(_))) => continue,
            Ok(Ok(None)) | Ok(Err(_)) => {
                closed_b = true;
                break;
            }
            Err(_) => continue,
        }
    }
    assert!(closed_b, "disabling the relay closes open SSE streams");
    for _ in 0..100 {
        if relay.active_streams() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(relay.active_streams(), 0);

    // Re-enabling after shutdown refuses new streams with 503.
    relay.set_enabled(true);
    fixture._running.hosting.cp.begin_shutdown();
    let shutting_down = open_stream(chan_c_id, chan_c_token).await.unwrap();
    assert_eq!(shutting_down.status(), StatusCode::SERVICE_UNAVAILABLE);

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn push_relay_enforces_https_host_cookies_and_host_over_space_precedence() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "CookieSpace").await;
    let space_id = space["id"].as_str().unwrap().to_owned();
    let address = space["address"].as_str().unwrap().to_owned();
    let (_host, space_cookie) = fixture.enter_space(&root_cookie, &space_id, &address).await;

    // On an HTTPS origin, non-__Host- cookies (e.g. tossed from an HTTP
    // subdomain) are rejected for both Host and Space cookies.
    let plain_host = root_cookie
        .strip_prefix("__Host-")
        .expect("HTTPS fixture issues __Host-neha_host");
    let plain_host_res = fixture
        .post(
            "/api/push-relay/channels",
            DOMAIN,
            Some(plain_host),
            json!({}),
        )
        .await;
    assert_eq!(plain_host_res.status(), StatusCode::UNAUTHORIZED);

    let plain_space = space_cookie
        .strip_prefix("__Host-")
        .expect("HTTPS fixture issues __Host-neha_space_*");
    let plain_space_res = fixture
        .post(
            "/api/push-relay/channels",
            DOMAIN,
            Some(plain_space),
            json!({}),
        )
        .await;
    assert_eq!(plain_space_res.status(), StatusCode::UNAUTHORIZED);

    // When both a valid __Host-neha_host cookie and a Space cookie are sent,
    // the Host cookie takes precedence (so a tossed Space cookie cannot hijack
    // channel ownership or bind the channel to an attacker's Space).
    let combined = format!("{space_cookie}; {root_cookie}");
    let created = fixture
        .post(
            "/api/push-relay/channels",
            DOMAIN,
            Some(&combined),
            json!({}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    assert_eq!(
        created
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let (account, _) = fixture.root_account(&root_cookie).await.unwrap();
    let rows = fixture
        ._running
        .hosting
        .cp
        .store()
        .list_push_relay_channels(
            account.id,
            neha_host::control_plane::push_relay::relay_now(),
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].space_id, None,
        "Host cookie took precedence over the Space cookie"
    );

    fixture._running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn push_relay_ack_is_atomic_with_strict_authorization_and_rejects_zero_ttl() {
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Standalone, true).await;
    let cookie = fixture.set_up(true).await;
    let chan_a = create_channel(&fixture, &cookie).await;
    let chan_a_id = chan_a["channel_id"].as_str().unwrap().to_owned();
    let chan_a_token = chan_a["stream_token"].as_str().unwrap().to_owned();
    let chan_b = create_channel(&fixture, &cookie).await;
    let chan_b_id = chan_b["channel_id"].as_str().unwrap().to_owned();
    let chan_b_token = chan_b["stream_token"].as_str().unwrap().to_owned();

    // TTL: 0 is rejected cleanly with 400 and Cache-Control: no-store.
    let zero_ttl = push_ciphertext(&fixture, &chan_a_id, &[1_u8; 32], "0").await;
    assert_eq!(zero_ttl.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        zero_ttl
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );

    assert_eq!(
        push_ciphertext(&fixture, &chan_a_id, &[2_u8; 32], "60")
            .await
            .status(),
        StatusCode::CREATED
    );
    assert_eq!(
        push_ciphertext(&fixture, &chan_b_id, &[3_u8; 32], "60")
            .await
            .status(),
        StatusCode::CREATED
    );
    let poll_res = fixture
        .post(
            "/api/push-relay/poll",
            None,
            json!({"channels": [
                {"channel_id": chan_a_id, "stream_token": chan_a_token},
                {"channel_id": chan_b_id, "stream_token": chan_b_token}
            ]}),
        )
        .await;
    assert_eq!(poll_res.status(), StatusCode::OK);
    assert_eq!(
        poll_res
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let polled: Value = poll_res.json().await.unwrap();
    let messages = polled["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    let msg_a = messages
        .iter()
        .find(|m| m["channel_id"] == json!(chan_a_id))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let msg_b = messages
        .iter()
        .find(|m| m["channel_id"] == json!(chan_b_id))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Atomic ack: invalid credentials on item 2 must NOT delete item 1.
    let partial_ack = fixture
        .post(
            "/api/push-relay/ack",
            None,
            json!({"channels": [
                {"channel_id": chan_a_id, "stream_token": chan_a_token, "message_ids": [msg_a]},
                {"channel_id": chan_b_id, "stream_token": "wrong-token", "message_ids": [msg_b]}
            ]}),
        )
        .await;
    assert_eq!(partial_ack.status(), StatusCode::UNAUTHORIZED);

    // Authorization header is authoritative over body stream_token.
    let header_override = fixture
        .client
        .post(format!("{}/api/push-relay/ack", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {chan_a_id}:wrong-header-token"),
        )
        .json(&json!({"channels": [
            {"channel_id": chan_a_id, "stream_token": chan_a_token, "message_ids": [msg_a]}
        ]}))
        .send()
        .await
        .unwrap();
    assert_eq!(header_override.status(), StatusCode::UNAUTHORIZED);

    // Duplicate Authorization headers are rejected with 401 on poll and ack.
    let multi_auth_poll = fixture
        .client
        .post(format!("{}/api/push-relay/poll", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {chan_a_id}:{chan_a_token}"),
        )
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {chan_b_id}:{chan_b_token}"),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(multi_auth_poll.status(), StatusCode::UNAUTHORIZED);

    let multi_auth_ack = fixture
        .client
        .post(format!("{}/api/push-relay/ack", fixture.base))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {chan_a_id}:{chan_a_token}"),
        )
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {chan_b_id}:{chan_b_token}"),
        )
        .json(&json!({"channels": [
            {"channel_id": chan_a_id, "message_ids": [msg_a]}
        ]}))
        .send()
        .await
        .unwrap();
    assert_eq!(multi_auth_ack.status(), StatusCode::UNAUTHORIZED);

    // Both messages remain intact after all rejected acks.
    let after_rejected: Value = fixture
        .post(
            "/api/push-relay/poll",
            None,
            json!({"channels": [
                {"channel_id": chan_a_id, "stream_token": chan_a_token},
                {"channel_id": chan_b_id, "stream_token": chan_b_token}
            ]}),
        )
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(after_rejected["messages"].as_array().unwrap().len(), 2);

    // Valid multi-channel ack removes both atomically and carries no-store.
    let valid_ack = fixture
        .post(
            "/api/push-relay/ack",
            None,
            json!({"channels": [
                {"channel_id": chan_a_id, "stream_token": chan_a_token, "message_ids": [msg_a]},
                {"channel_id": chan_b_id, "stream_token": chan_b_token, "message_ids": [msg_b]}
            ]}),
        )
        .await;
    assert_eq!(valid_ack.status(), StatusCode::OK);
    assert_eq!(
        valid_ack
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let valid_ack_body: Value = valid_ack.json().await.unwrap();
    assert_eq!(valid_ack_body["acknowledged"], json!(2));

    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_push_relay_wakes_a_stream_on_another_host_pod() {
    use super::{Config, Hosting, ORIGIN, Storage, session_cookie};

    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL Push Relay test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let config = |root: &std::path::Path| Config {
        root: root.to_path_buf(),
        storage: Storage::Local,
        domain: DOMAIN.to_owned(),
        origin: ORIGIN.to_owned(),
        external_origin: None,
        ui: None,
        multi_space: false,
        worker_config: None,
        mailer: None,
    };
    let first_directory = tempfile::tempdir().unwrap();
    let first_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first_base = format!("http://{}", first_listener.local_addr().unwrap());
    let first = Hosting::start_postgres_for_test(
        config(first_directory.path()),
        first_listener,
        neha_host::Role::All,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "push-relay-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();
    let setup = first.setup_url().unwrap().to_owned();
    let setup_token = reqwest::Url::parse(&setup)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    first
        .hosting
        .cp
        .setup_operator(
            &setup_token,
            Some("owner@example.com"),
            None,
            "Owner",
            "correct horse battery",
        )
        .await
        .unwrap();

    // A second Host Pod shares the database and runs its own listener task.
    let second_directory = tempfile::tempdir().unwrap();
    let second_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second_base = format!("http://{}", second_listener.local_addr().unwrap());
    let second = Hosting::start_postgres_for_test(
        config(second_directory.path()),
        second_listener,
        neha_host::Role::Host,
        (*pool).clone(),
        control,
        [1; 32],
        "push-relay-secret",
        "127.0.0.1/32",
    )
    .await
    .unwrap();

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_only(std::iter::empty())
        .build()
        .unwrap();
    let cookies = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_only(std::iter::empty())
        .build()
        .unwrap();
    let sign_in = cookies
        .post(format!("{first_base}/api/host/login"))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .json(&json!({
            "identifier": "owner@example.com",
            "password": "correct horse battery",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sign_in.status(), StatusCode::OK);
    let cookie = session_cookie(&sign_in, "__Host-neha_host");

    let created = client
        .post(format!("{second_base}/api/push-relay/channels"))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: Value = created.json().await.unwrap();
    let channel_id = created["channel_id"].as_str().unwrap().to_owned();
    let stream_token = created["stream_token"].as_str().unwrap().to_owned();

    first
        .hosting
        .cp
        .push_relay
        .set_stream_timings(Duration::from_secs(60), Duration::from_secs(60));
    let mut stream = client
        .post(format!("{first_base}/api/push-relay/stream"))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"channels": [{"channel_id": channel_id, "stream_token": stream_token}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(stream.status(), StatusCode::OK);

    // A push accepted on the second Pod reaches the first Pod's open stream
    // through `NOTIFY neha_push_relay`, not a poll interval.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let pushed = client
        .post(format!("{second_base}/api/push-relay/push/{channel_id}"))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::CONTENT_ENCODING, "aes128gcm")
        .header("ttl", "60")
        .body(vec![3_u8; 48])
        .send()
        .await
        .unwrap();
    assert_eq!(pushed.status(), StatusCode::CREATED);
    let mut buffer = String::new();
    let (event, data) = next_sse_event(&mut stream, &mut buffer)
        .await
        .expect("the cross-Pod notification reaches the stream");
    assert_eq!(event, "message");
    assert_eq!(data["channel_id"], json!(channel_id));

    drop(stream);
    first.shutdown().await;
    second.shutdown().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}
