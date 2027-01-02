//! The WeChat channel through the real Hosting listener and a mock iLink.
//!
//! The test binds a process-local iLink server and a Local deployment, then
//! drives the same HTTP surface a browser uses: start a QR login, confirm it,
//! answer the mock's long poll, and assert that one inbound text becomes a
//! reply while a repeated delivery stays one Message.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::response::IntoResponse;
use axum::{Json, Router};
use neha::id::Id;
use neha::surface::{
    BotCreate, CommandCall, GroupCreate, MessageSend, ModelDeclaration, ModelOverrides,
    ProviderAdd, ProviderProtocol,
};
use neha_host::store::SpaceStatus;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::execute_test_command;
use super::single_origin::SingleFixture;

fn test_channel_config(
    weixin_base: String,
    telegram_base: Option<String>,
) -> crate::channel::ChannelRuntimeConfig {
    let config = crate::channel::ChannelRuntimeConfig::for_test()
        .with_enabled(true)
        // The manager's production cadence only exists to bound staleness, not to
        // shape behavior: the fixture observes the first pass, so it does not pay
        // the five-second floor.
        .with_reconcile_interval(Duration::from_millis(100))
        .with_waiting_batch_window(Duration::from_millis(50))
        .with_weixin_api_base(weixin_base);
    match telegram_base {
        Some(base) => config.with_telegram_api_base(base),
        None => config,
    }
}

#[derive(Default)]
struct MockIlink {
    batches: Mutex<VecDeque<Vec<Value>>>,
    sent: Mutex<Vec<Value>>,
    sent_notify: Notify,
    base: Mutex<String>,
    updates: AtomicU64,
    /// Non-empty batches the mock has served; the replay test waits for it.
    batches_served: AtomicU64,
    send_count: AtomicU64,
}

impl MockIlink {
    fn push_batch(&self, batch: Vec<Value>) {
        self.batches.lock().expect("batches").push_back(batch);
    }

    fn sent_texts(&self) -> Vec<String> {
        self.sent
            .lock()
            .expect("sent")
            .iter()
            .filter_map(|body| {
                body.pointer("/msg/item_list/0/text_item/text")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect()
    }
}

/// One catch-all iLink handler: every request body is small JSON.
async fn mock_ilink(
    State(state): State<Arc<MockIlink>>,
    request: axum::extract::Request,
) -> axum::response::Response {
    let path = request.uri().path().to_owned();
    let body = axum::body::to_bytes(request.into_body(), 1024 * 1024)
        .await
        .unwrap_or_default();
    match path.as_str() {
        "/ilink/bot/get_bot_qrcode" => Json(json!({
            "qrcode": "mock-qr",
            "qrcode_img_content": "https://liteapp.weixin.qq.com/q/mock",
        }))
        .into_response(),
        "/ilink/bot/get_qrcode_status" => {
            let base = state.base.lock().expect("base").clone();
            Json(json!({
                "status": "confirmed",
                "bot_token": "mock-bot-token",
                "ilink_bot_id": "mock-bot",
                "ilink_user_id": "wx-user",
                "baseurl": base,
            }))
            .into_response()
        }
        "/ilink/bot/getconfig" => Json(json!({
            "ret": 0,
            "typing_ticket": "mock-typing-ticket",
        }))
        .into_response(),
        "/ilink/bot/sendtyping" => Json(json!({"ret": 0})).into_response(),
        "/ilink/bot/sendmessage" => {
            let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            state.sent.lock().expect("sent").push(value);
            state.send_count.fetch_add(1, Ordering::SeqCst);
            state.sent_notify.notify_waiters();
            Json(json!({"ret": 0})).into_response()
        }
        "/ilink/bot/getupdates" => {
            state.updates.fetch_add(1, Ordering::SeqCst);
            let batch = state
                .batches
                .lock()
                .expect("batches")
                .pop_front()
                .unwrap_or_default();
            if batch.is_empty() {
                // The manager polls again immediately after an empty answer;
                // pace the mock so the test does not spin.
                tokio::time::sleep(Duration::from_millis(150)).await;
            } else {
                state.batches_served.fetch_add(1, Ordering::SeqCst);
            }
            Json(json!({
                "ret": 0,
                "msgs": batch,
                "get_updates_buf": "mock-cursor",
                "longpolling_timeout_ms": 200,
            }))
            .into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn wait_for_sent(ilink: &Arc<MockIlink>, within: Duration) -> Vec<String> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        let sent = ilink.sent_texts();
        if !sent.is_empty() {
            return sent;
        }
        if tokio::time::Instant::now() >= deadline {
            return sent;
        }
        let _ =
            tokio::time::timeout(Duration::from_millis(200), ilink.sent_notify.notified()).await;
    }
}

async fn wait_for_sent_where(
    ilink: &Arc<MockIlink>,
    within: Duration,
    predicate: impl Fn(&str) -> bool,
) -> Vec<String> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        let sent = ilink.sent_texts();
        if sent.iter().any(|text| predicate(text)) {
            return sent;
        }
        if tokio::time::Instant::now() >= deadline {
            return sent;
        }
        let _ =
            tokio::time::timeout(Duration::from_millis(200), ilink.sent_notify.notified()).await;
    }
}

/// Starts a process-local iLink server whose QR status is already confirmed.
async fn start_mock_ilink() -> (Arc<MockIlink>, tokio::task::JoinHandle<()>, String) {
    let ilink = Arc::new(MockIlink::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the mock iLink listener");
    let mock_base = format!("http://{}", listener.local_addr().expect("an address"));
    *ilink.base.lock().expect("base") = mock_base.clone();
    let router = Router::new()
        .fallback(mock_ilink)
        .with_state(Arc::clone(&ilink));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (ilink, server, mock_base)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wechat_connection_answers_and_a_replayed_message_stays_one() {
    // 1. A process-local iLink server whose status is already confirmed.
    let (ilink, mock_server, mock_base) = start_mock_ilink().await;

    // 2. A Local deployment with its default Space and owner.
    let fixture = SingleFixture::start_with_channels(
        neha_space::config::DeploymentMode::Local,
        false,
        test_channel_config(mock_base, None),
    )
    .await;
    let cookie = fixture.set_up(false).await;
    let space_id = fixture
        ._running
        .hosting
        .cp
        .default_space_id()
        .await
        .expect("a default Space")
        .expect("the default Space id");
    let space = fixture
        ._running
        .hosting
        .cp
        .store()
        .space(space_id)
        .await
        .expect("the Space row")
        .expect("the Space");
    let host_account = fixture
        ._running
        .hosting
        .cp
        .store()
        .account(space.owner_account_id)
        .await
        .expect("the owner row")
        .expect("the owner");
    let server = fixture
        ._running
        .space_server_for_test(space_id)
        .await
        .expect("the default Space is open");
    let subject = fixture
        ._running
        .hosting
        .cp
        .subject(space_id, host_account.id);
    let owner = server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the Owner identity")
        .expect("the Owner joined the default Space");

    // The owner's Bot is the channel target; the Bot's own Chat is the 1:1 Chat.
    let created = execute_test_command(
        &server,
        &owner,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "WeChat Bot".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await
    .expect("the Bot");
    let bot: Id = created["bot"]["id"].as_str().unwrap().parse().unwrap();
    let chat: Id = created["chat"]["id"].as_str().unwrap().parse().unwrap();

    // 3. Start the QR login through the browser API, then confirm it.
    let started = fixture
        .post("/api/channels/weixin/auth/start", Some(&cookie), json!({}))
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("the started login");
    let auth: Id = started["auth_id"]
        .as_str()
        .expect("an auth id")
        .parse()
        .expect("an auth id");
    assert!(started["qrcode_content"].is_string());
    let confirmed = fixture
        .get(&format!("/api/channels/weixin/auth/{auth}"), Some(&cookie))
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let confirmed: Value = confirmed.json().await.expect("the confirmed login");
    assert_eq!(confirmed["status"], "confirmed");

    // 4. Queue one help question and one repeated ordinary message.
    ilink.push_batch(vec![json!({
        "seq": 1,
        "message_id": "message-help",
        "from_user_id": "wx-user",
        "message_type": 1,
        "context_token": "context-1",
        "create_time_ms": 1_700_000_000_000u64,
        "item_list": [{"type": 1, "text_item": {"text": "/help"}}],
    })]);
    ilink.push_batch(vec![
        json!({
            "seq": 2,
            "message_id": "message-hello",
            "from_user_id": "wx-user",
            "message_type": 1,
            "context_token": "context-2",
            "create_time_ms": 1_700_000_000_001u64,
            "item_list": [{"type": 1, "text_item": {"text": "hello"}}],
        }),
        json!({
            "seq": 2,
            "message_id": "message-hello",
            "from_user_id": "wx-user",
            "message_type": 1,
            "context_token": "context-2",
            "create_time_ms": 1_700_000_000_001u64,
            "item_list": [{"type": 1, "text_item": {"text": "hello"}}],
        }),
    ]);

    // The reply proves the full manager-to-poller loop on the test cadence.
    let replied = wait_for_sent(&ilink, Duration::from_secs(25)).await;
    assert!(
        replied.iter().any(|text| text.contains("你可以这样回复")),
        "the WeChat reply names the help surface: {replied:?}; updates={} sends={}",
        ilink.updates.load(Ordering::SeqCst),
        ilink.send_count.load(Ordering::SeqCst),
    );

    // 5. The normal message is projected as one Message, starts a Run, and
    // its terminal result reaches WeChat from the projections: the Hot state
    // evicts terminal Runs and clears Messages before the event is delivered.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let hello = loop {
        let messages = server
            .store
            .reader()
            .messages_after(chat, None, neha::seq::Seq::ZERO, None)
            .await
            .expect("the projected Messages");
        if let Some(message) = messages.into_iter().find(|message| message.text == "hello") {
            break Some(message);
        }
        if tokio::time::Instant::now() >= deadline {
            break None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(hello.is_some(), "the channel Message was projected");
    let sent = wait_for_sent_where(&ilink, Duration::from_secs(30), |text| {
        text.contains("运行失败") || text.contains("运行已完成")
    })
    .await;
    assert!(
        sent.iter()
            .any(|text| text.contains("运行失败") || text.contains("运行已完成")),
        "the terminal Run result reached WeChat: {sent:?}"
    );
    let delivered = ilink.sent_texts().len();
    assert!(
        ilink.updates.load(Ordering::SeqCst) >= 2,
        "the second poll replayed the message"
    );

    // A third delivery of the same protocol message adds no Message, no Run,
    // and no WeChat delivery: the connection records the routed message id.
    let served_before = ilink.batches_served.load(Ordering::SeqCst);
    ilink.push_batch(vec![json!({
        "seq": 3,
        "message_id": "message-hello",
        "from_user_id": "wx-user",
        "message_type": 1,
        "context_token": "context-3",
        "create_time_ms": 1_700_000_000_001u64,
        "item_list": [{"type": 1, "text_item": {"text": "hello"}}],
    })]);
    // Wait until the mock served the replay and the poller asked again: a
    // following getupdates can only run after the delivery attempt finished.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while ilink.batches_served.load(Ordering::SeqCst) == served_before {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the mock never served the replayed batch"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let next_poll = ilink.updates.load(Ordering::SeqCst) + 1;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while ilink.updates.load(Ordering::SeqCst) < next_poll {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the poller never asked for the next page"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        ilink.sent_texts().len(),
        delivered,
        "a replayed delivery adds no WeChat message"
    );
    let messages = server
        .store
        .reader()
        .messages_after(chat, None, neha::seq::Seq::ZERO, None)
        .await
        .expect("the projected Messages");
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.text == "hello")
            .count(),
        1,
        "a replayed delivery records one Message"
    );

    // 6. The connection is visible and its target is the Bot.
    let listed = fixture.get("/api/channels", Some(&cookie)).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: Value = listed.json().await.expect("the channel list");
    assert_eq!(listed["enabled"], true);
    assert_eq!(listed["channels"][0]["status"], "active");
    assert_eq!(listed["channels"][0]["target_bot_id"], bot.to_string());
    assert_eq!(listed["channels"][0]["target_bot_name"], "WeChat Bot");
    assert_eq!(listed["channels"][0]["target_follows_primary"], true);
    assert_eq!(listed["channels"][0]["proactive_window_active"], true);

    let patched = fixture
        .patch(
            "/api/channels/weixin",
            &cookie,
            json!({"sync_mode": "wechat_only"}),
        )
        .await;
    assert_eq!(patched.status(), StatusCode::OK);
    let patched: Value = patched.json().await.expect("the patched channel");
    assert_eq!(patched["sync_mode"], "wechat_only");

    // 7. Disconnecting removes the row and stops delivery.
    let deleted = fixture.delete("/api/channels/weixin", &cookie).await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    let listed = fixture.get("/api/channels", Some(&cookie)).await;
    let listed: Value = listed.json().await.expect("the empty channel list");
    assert_eq!(listed["channels"].as_array().map(Vec::len), Some(0));

    fixture.shutdown().await;
    mock_server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_channel_target_follows_the_primary_bot_and_keeps_the_connection_when_a_bot_is_deleted() {
    let (_ilink, mock_server, mock_base) = start_mock_ilink().await;

    let fixture = SingleFixture::start_with_channels(
        neha_space::config::DeploymentMode::Local,
        false,
        test_channel_config(mock_base, None),
    )
    .await;
    let cookie = fixture.set_up(false).await;
    let space_id = fixture
        ._running
        .hosting
        .cp
        .default_space_id()
        .await
        .expect("a default Space")
        .expect("the default Space id");
    let space = fixture
        ._running
        .hosting
        .cp
        .store()
        .space(space_id)
        .await
        .expect("the Space row")
        .expect("the Space");
    let host_account = fixture
        ._running
        .hosting
        .cp
        .store()
        .account(space.owner_account_id)
        .await
        .expect("the owner row")
        .expect("the owner");
    let server = fixture
        ._running
        .space_server_for_test(space_id)
        .await
        .expect("the default Space is open");
    let subject = fixture
        ._running
        .hosting
        .cp
        .subject(space_id, host_account.id);
    let owner = server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the Owner identity")
        .expect("the Owner joined the default Space");

    // 1. A first connection without an explicit target follows the Primary
    // Bot slot; with no usable Bot yet the summary names no target.
    let started = fixture
        .post("/api/channels/weixin/auth/start", Some(&cookie), json!({}))
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("the started login");
    let auth: Id = started["auth_id"]
        .as_str()
        .expect("an auth id")
        .parse()
        .expect("an auth id");
    let confirmed = fixture
        .get(&format!("/api/channels/weixin/auth/{auth}"), Some(&cookie))
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let confirmed: Value = confirmed.json().await.expect("the confirmed login");
    assert_eq!(confirmed["status"], "confirmed");
    assert_eq!(confirmed["connection"]["target_follows_primary"], true);
    assert_eq!(confirmed["connection"]["target_bot_id"], Value::Null);
    assert_eq!(confirmed["connection"]["target_bot_name"], Value::Null);
    let connection = server
        .channels
        .connections()
        .first()
        .map(|connection| connection.id)
        .expect("one confirmed connection");
    assert!(
        server
            .channels
            .connection(connection)
            .expect("the live connection")
            .target_bot_id
            .is_none(),
        "a first scan stores no explicit target"
    );

    // 2. Creating the Bots and naming the Primary Bot moves the follower
    // without a new scan.
    let mut bots = Vec::new();
    for name in ["WeChat Bot", "Other Bot", "Third Bot"] {
        let created = execute_test_command(
            &server,
            &owner,
            CommandCall::BotCreate(BotCreate {
                description: None,
                name: name.to_owned(),
                computer: None,
                thinking: None,
                model: None,
                picture: None,
                instructions: None,
            }),
        )
        .await
        .expect("the Bot");
        let bot: Id = created["bot"]["id"]
            .as_str()
            .expect("a Bot id")
            .parse()
            .expect("a Bot id");
        bots.push(bot);
    }
    let (primary, other, third) = (bots[0], bots[1], bots[2]);

    let listed = fixture.get("/api/channels", Some(&cookie)).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: Value = listed.json().await.expect("the channel list");
    assert_eq!(listed["channels"][0]["target_follows_primary"], true);
    assert_eq!(listed["channels"][0]["target_bot_id"], primary.to_string());
    assert_eq!(listed["channels"][0]["target_bot_name"], "WeChat Bot");

    // 3. A scan that names an explicit target chooses it.
    let started = fixture
        .post(
            "/api/channels/weixin/auth/start",
            Some(&cookie),
            json!({"target_bot_id": other.to_string()}),
        )
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("the started login");
    let auth: Id = started["auth_id"]
        .as_str()
        .expect("an auth id")
        .parse()
        .expect("an auth id");
    let confirmed = fixture
        .get(&format!("/api/channels/weixin/auth/{auth}"), Some(&cookie))
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let confirmed: Value = confirmed.json().await.expect("the confirmed login");
    assert_eq!(confirmed["connection"]["target_follows_primary"], false);
    assert_eq!(confirmed["connection"]["target_bot_id"], other.to_string());
    assert_eq!(confirmed["connection"]["target_bot_name"], "Other Bot");

    // 4. An explicit PATCH target wins over the Primary Bot and is not a
    // follower.
    let patched = fixture
        .patch(
            "/api/channels/weixin",
            &cookie,
            json!({"target_bot_id": third.to_string()}),
        )
        .await;
    assert_eq!(patched.status(), StatusCode::OK);
    let patched: Value = patched.json().await.expect("the patched channel");
    assert_eq!(patched["target_follows_primary"], false);
    assert_eq!(patched["target_bot_id"], third.to_string());
    assert_eq!(patched["target_bot_name"], "Third Bot");

    // A re-scan without an explicit target keeps the chosen override.
    let rescanned = confirm_channel_login(&fixture, &cookie).await;
    assert_eq!(rescanned["status"], "confirmed");
    assert_eq!(rescanned["connection"]["target_follows_primary"], false);
    assert_eq!(rescanned["connection"]["target_bot_id"], third.to_string());

    // 5. Choosing a fixed target and following at once is refused, and a
    // refused patch changes nothing.
    let refused = fixture
        .patch(
            "/api/channels/weixin",
            &cookie,
            json!({"target_bot_id": other.to_string(), "follow_primary": true}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let refused: Value = refused.json().await.expect("the refusal");
    assert_eq!(refused["code"], "invalid_argument");
    let empty = fixture
        .patch("/api/channels/weixin", &cookie, json!({}))
        .await;
    assert_eq!(empty.status(), StatusCode::BAD_REQUEST);
    let unchanged = fixture.get("/api/channels", Some(&cookie)).await;
    let unchanged: Value = unchanged.json().await.expect("the channel list");
    assert_eq!(unchanged["channels"][0]["target_follows_primary"], false);
    assert_eq!(unchanged["channels"][0]["target_bot_id"], third.to_string());

    // 6. `follow_primary: true` clears the override and follows the Primary
    // Bot again.
    let followed = fixture
        .patch(
            "/api/channels/weixin",
            &cookie,
            json!({"follow_primary": true}),
        )
        .await;
    assert_eq!(followed.status(), StatusCode::OK);
    let followed: Value = followed.json().await.expect("the followed channel");
    assert_eq!(followed["target_follows_primary"], true);
    assert_eq!(followed["target_bot_id"], primary.to_string());
    assert_eq!(followed["target_bot_name"], "WeChat Bot");
    assert!(
        server
            .channels
            .connection(connection)
            .expect("the live connection")
            .target_bot_id
            .is_none(),
        "clearing the override stores a follower"
    );

    // A re-scan without an explicit target keeps following.
    let rescanned = confirm_channel_login(&fixture, &cookie).await;
    assert_eq!(rescanned["status"], "confirmed");
    assert_eq!(rescanned["connection"]["target_follows_primary"], true);
    assert_eq!(
        rescanned["connection"]["target_bot_id"],
        primary.to_string()
    );

    // Naming the current Primary Bot stores following rather than an
    // override, so a later restart cannot clear a real explicit target.
    let override_again = fixture
        .patch(
            "/api/channels/weixin",
            &cookie,
            json!({"target_bot_id": third.to_string()}),
        )
        .await;
    assert_eq!(override_again.status(), StatusCode::OK);
    let override_again: Value = override_again.json().await.expect("the explicit target");
    assert_eq!(override_again["target_follows_primary"], false);
    let named_primary = fixture
        .patch(
            "/api/channels/weixin",
            &cookie,
            json!({"target_bot_id": primary.to_string()}),
        )
        .await;
    assert_eq!(named_primary.status(), StatusCode::OK);
    let named_primary: Value = named_primary
        .json()
        .await
        .expect("the following connection");
    assert_eq!(named_primary["target_follows_primary"], true);
    assert_eq!(named_primary["target_bot_id"], primary.to_string());
    assert!(
        server
            .channels
            .connection(connection)
            .expect("the live connection")
            .target_bot_id
            .is_none(),
        "naming the current Primary Bot stores following"
    );

    // 7. Deleting an explicitly targeted Bot keeps the connection and its
    // sealed token, and the connection falls back to the Primary Bot.
    let overridden = fixture
        .patch(
            "/api/channels/weixin",
            &cookie,
            json!({"target_bot_id": other.to_string()}),
        )
        .await;
    assert_eq!(overridden.status(), StatusCode::OK);
    execute_test_command(&server, &owner, CommandCall::BotDelete { bot: other })
        .await
        .expect("the explicit target is deleted");
    let listed = fixture.get("/api/channels", Some(&cookie)).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: Value = listed.json().await.expect("the channel list");
    let channels = listed["channels"]
        .as_array()
        .expect("the channel list array");
    assert_eq!(
        channels.len(),
        1,
        "deleting the target keeps the connection"
    );
    assert_eq!(channels[0]["target_follows_primary"], true);
    assert_eq!(channels[0]["target_bot_id"], primary.to_string());
    assert_eq!(channels[0]["target_bot_name"], "WeChat Bot");
    let kept = server
        .channels
        .connection(connection)
        .expect("the connection survives its target's deletion");
    assert!(kept.target_bot_id.is_none());
    assert_eq!(
        kept.token.as_deref(),
        Some("mock-bot-token"),
        "the sealed token survives its target's deletion"
    );

    // 8. The Primary Bot cannot be deleted, so the connection keeps following
    // it with its credential intact.
    let refused = execute_test_command(&server, &owner, CommandCall::BotDelete { bot: primary })
        .await
        .expect_err("the Primary Bot cannot be deleted");
    assert_eq!(refused.test_code(), neha::error::ErrorCode::InvalidArgument);
    assert_eq!(refused.test_message(), "Primary Bot cannot be deleted");
    let listed = fixture.get("/api/channels", Some(&cookie)).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: Value = listed.json().await.expect("the channel list");
    let channels = listed["channels"]
        .as_array()
        .expect("the channel list array");
    assert_eq!(
        channels.len(),
        1,
        "a refused Primary Bot delete keeps the connection"
    );
    assert_eq!(channels[0]["target_follows_primary"], true);
    assert_eq!(channels[0]["target_bot_id"], primary.to_string());
    assert_eq!(channels[0]["target_bot_name"], "WeChat Bot");
    assert_eq!(
        server
            .channels
            .connection(connection)
            .expect("the connection survives")
            .token
            .as_deref(),
        Some("mock-bot-token"),
        "the sealed token survives the refused deletion"
    );

    fixture.shutdown().await;
    mock_server.abort();
}

/// A Provider that asks one question, then finishes once the answer arrives.
async fn question_provider() -> (String, tokio::task::JoinHandle<()>) {
    use std::sync::atomic::{AtomicU64, Ordering};

    use axum::Json;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;

    let requests = Arc::new(AtomicU64::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(_body): Json<Value>| {
            let requests = Arc::clone(&requests);
            async move {
                let index = requests.fetch_add(1, Ordering::SeqCst);
                let body = if index == 0 {
                    let arguments = json!({
                        "text": "Which region?",
                        "options": ["EU", "US"],
                    });
                    let chunk = json!({"choices":[{"delta":{"tool_calls":[{
                        "index": 0,
                        "id": "call-0",
                        "type": "function",
                        "function": {
                            "name": "ask_user",
                            "arguments": arguments.to_string(),
                        }
                    }]}}]});
                    format!(
                        "data: {chunk}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":5,\"completion_tokens\":3}}}}\n\ndata: [DONE]\n\n"
                    )
                } else {
                    let chunk =
                        json!({"choices":[{"delta":{"content":"Picked US and finished."}}]});
                    format!(
                        "data: {chunk}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":5,\"completion_tokens\":4}}}}\n\ndata: [DONE]\n\n"
                    )
                };
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(body))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the scripted Provider listener");
    let addr = listener.local_addr().expect("an address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), task)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wechat_question_card_is_answered_in_place() {
    let (ilink, mock_server, mock_base) = start_mock_ilink().await;
    let (provider_base, provider_task) = question_provider().await;
    let fixture = SingleFixture::start_with_channels(
        neha_space::config::DeploymentMode::Local,
        false,
        test_channel_config(mock_base, None),
    )
    .await;
    let cookie = fixture.set_up(false).await;
    let space_id = fixture
        ._running
        .hosting
        .cp
        .default_space_id()
        .await
        .expect("a default Space")
        .expect("the default Space id");
    let space = fixture
        ._running
        .hosting
        .cp
        .store()
        .space(space_id)
        .await
        .expect("the Space row")
        .expect("the Space");
    let host_account = fixture
        ._running
        .hosting
        .cp
        .store()
        .account(space.owner_account_id)
        .await
        .expect("the owner row")
        .expect("the owner");
    let server = fixture
        ._running
        .space_server_for_test(space_id)
        .await
        .expect("the default Space is open");
    let subject = fixture
        ._running
        .hosting
        .cp
        .subject(space_id, host_account.id);
    let owner = server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the Owner identity")
        .expect("the Owner joined the default Space");

    // Create the Bot first so it is the Owner's first owned Bot and therefore
    // the built-in Primary Bot; the scripted Provider then becomes the Space
    // default so a WeChat message makes the Bot ask one Question through the
    // real tool path.
    execute_test_command(
        &server,
        &owner,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Question Bot".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await
    .expect("the Bot");
    execute_test_command(
        &server,
        &owner,
        CommandCall::ProviderAdd(ProviderAdd {
            name: Some("Scripted".to_owned()),
            protocol: ProviderProtocol::ChatCompletions,
            base_url: provider_base,
            api_key: "sk-test".to_owned(),
            declarations: vec![ModelDeclaration {
                name: "fake-model".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            default_model: Some("fake-model".to_owned()),
            thinking: None,
            vendor: None,
            metadata_vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await
    .expect("the scripted Provider");

    let started = fixture
        .post("/api/channels/weixin/auth/start", Some(&cookie), json!({}))
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("the started login");
    let auth: Id = started["auth_id"].as_str().unwrap().parse().unwrap();
    let confirmed = fixture
        .get(&format!("/api/channels/weixin/auth/{auth}"), Some(&cookie))
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);

    ilink.push_batch(vec![json!({
        "seq": 1,
        "message_id": "message-question",
        "from_user_id": "wx-user",
        "message_type": 1,
        "context_token": "context-question",
        "create_time_ms": 1_700_000_000_000u64,
        "item_list": [{"type": 1, "text_item": {"text": "hello"}}],
    })]);
    let card = wait_for_sent_where(&ilink, Duration::from_secs(25), |text| {
        text.contains("Which region?")
    })
    .await;
    assert!(
        card.iter().any(|text| text.contains("Which region?")),
        "the Question card reached WeChat: {card:?}"
    );

    // A bare option number settles the Chat's only waiting item.
    ilink.push_batch(vec![json!({
        "seq": 2,
        "message_id": "message-answer",
        "from_user_id": "wx-user",
        "message_type": 1,
        "context_token": "context-answer",
        "create_time_ms": 1_700_000_000_001u64,
        "item_list": [{"type": 1, "text_item": {"text": "2"}}],
    })]);
    let result = wait_for_sent_where(&ilink, Duration::from_secs(25), |text| {
        text.contains("Picked US and finished.")
    })
    .await;
    assert!(
        result
            .iter()
            .any(|text| text.contains("Picked US and finished.")),
        "answering the card let the Run finish and reply: {result:?}"
    );
    assert_eq!(
        card.iter()
            .filter(|text| text.contains("Which region?"))
            .count(),
        1,
        "the waiting card is sent once"
    );
    assert!(
        result
            .iter()
            .any(|text| text.contains("Picked US and finished.")),
        "the result follows the in-place answer"
    );

    fixture.shutdown().await;
    provider_task.abort();
    mock_server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wechat_bare_reply_settles_the_sole_delivered_shared_group_question() {
    let (ilink, mock_server, mock_base) = start_mock_ilink().await;
    let (provider_base, provider_task) = question_provider().await;
    let fixture = SingleFixture::start_with_channels(
        neha_space::config::DeploymentMode::Local,
        false,
        test_channel_config(mock_base, None),
    )
    .await;
    let cookie = fixture.set_up(false).await;
    let space_id = fixture
        ._running
        .hosting
        .cp
        .default_space_id()
        .await
        .expect("a default Space")
        .expect("the default Space id");
    let space = fixture
        ._running
        .hosting
        .cp
        .store()
        .space(space_id)
        .await
        .expect("the Space row")
        .expect("the Space");
    let host_account = fixture
        ._running
        .hosting
        .cp
        .store()
        .account(space.owner_account_id)
        .await
        .expect("the owner row")
        .expect("the owner");
    let server = fixture
        ._running
        .space_server_for_test(space_id)
        .await
        .expect("the default Space is open");
    let subject = fixture
        ._running
        .hosting
        .cp
        .subject(space_id, host_account.id);
    let owner = server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the Owner identity")
        .expect("the Owner joined the default Space");

    // Create the Bot first so it is the Owner's first owned Bot and therefore
    // the built-in Primary Bot; the Provider then makes it the Space default.
    let created = execute_test_command(
        &server,
        &owner,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Group Question Bot".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await
    .expect("the Bot");
    let bot: Id = created["bot"]["id"].as_str().unwrap().parse().unwrap();
    let chat: Id = created["chat"]["id"].as_str().unwrap().parse().unwrap();
    execute_test_command(
        &server,
        &owner,
        CommandCall::ProviderAdd(ProviderAdd {
            name: Some("Scripted".to_owned()),
            protocol: ProviderProtocol::ChatCompletions,
            base_url: provider_base,
            api_key: "sk-test".to_owned(),
            declarations: vec![ModelDeclaration {
                name: "fake-model".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            default_model: Some("fake-model".to_owned()),
            thinking: None,
            vendor: None,
            metadata_vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await
    .expect("the scripted Provider");
    let connection = bind_confirmed_connection(&fixture, &cookie, &server).await;

    // An inbound /help opens the 24-hour window, so a shared Group card can
    // reach the phone proactively once its four-second batch window closes.
    ilink.push_batch(vec![json!({
        "seq": 1,
        "message_id": "message-help",
        "from_user_id": "wx-user",
        "message_type": 1,
        "context_token": "context-help",
        "create_time_ms": 1_700_000_000_000u64,
        "item_list": [{"type": 1, "text_item": {"text": "/help"}}],
    })]);
    let help = wait_for_sent_where(&ilink, Duration::from_secs(25), |text| {
        text.contains("你可以这样回复")
    })
    .await;
    assert!(
        help.iter().any(|text| text.contains("你可以这样回复")),
        "the channel loop answered /help: {help:?}"
    );
    assert!(
        server.channels.delivered_cards(connection).is_empty(),
        "a help reply delivers no waiting card"
    );

    // A shared Group with the Bot asks one Question through the real tool
    // path. The owner may answer it in the Group, so its card reaches WeChat.
    let group: Id = serde_json::from_value(
        execute_test_command(
            &server,
            &owner,
            CommandCall::GroupCreate(GroupCreate {
                description: None,
                name: "Team".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await
        .expect("the Group")["group"]
            .clone(),
    )
    .expect("a Group id");
    execute_test_command(
        &server,
        &owner,
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "Ask the group".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: vec![bot],
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await
    .expect("the Group message");
    // A direct command execution bypasses the socket wake; the Run starts once
    // the Space is woken as a browser or inbound Message would do.
    neha_space::server::test_support::wake_runtime_for_test(&server);
    let card = wait_for_sent_where(&ilink, Duration::from_secs(30), |text| {
        text.contains("Which region?")
    })
    .await;
    assert!(
        card.iter().any(|text| text.contains("Which region?")),
        "the shared Group Question card reached WeChat: {card:?}"
    );

    // When the target 1:1 Chat has nothing pending and exactly one delivered
    // shared Group Question waits across the Space, a bare reply settles that
    // Question directly (aligned with docs/channels.md) without posting an
    // ordinary message into the Group.
    ilink.push_batch(vec![json!({
        "seq": 2,
        "message_id": "message-private-bare",
        "from_user_id": "wx-user",
        "message_type": 1,
        "context_token": "context-private",
        "create_time_ms": 1_700_000_000_001u64,
        "item_list": [{"type": 1, "text_item": {"text": "us-east"}}],
    })]);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let listed = execute_test_command(
            &server,
            &owner,
            CommandCall::QuestionList {
                conversation: group,
            },
        )
        .await
        .expect("the Group Question list");
        let questions = listed.as_array().expect("a Question list array");
        if questions
            .iter()
            .any(|view| view["decision"]["text"] == "us-east")
        {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!(
                "the bare WeChat reply did not settle the sole delivered Group Question: {listed}"
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let group_messages = server
        .store
        .reader()
        .messages_after(group, None, neha::seq::Seq::ZERO, None)
        .await
        .expect("the Group Messages");
    assert!(
        !group_messages
            .iter()
            .any(|message| message.text == "us-east" && message.reply_to.is_none()),
        "the bare answer settled the Question rather than posting an ordinary Group message"
    );
    let chat_messages = server
        .store
        .reader()
        .messages_after(chat, None, neha::seq::Seq::ZERO, None)
        .await
        .expect("the Chat Messages");
    assert!(
        !chat_messages
            .iter()
            .any(|message| message.text == "us-east"),
        "the bare answer settled the Question rather than posting a private Chat message"
    );

    fixture.shutdown().await;
    provider_task.abort();
    mock_server.abort();
}

/// Confirms one QR login through the API and returns the poll body.
async fn confirm_channel_login(fixture: &SingleFixture, cookie: &str) -> Value {
    let started = fixture
        .post("/api/channels/weixin/auth/start", Some(cookie), json!({}))
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("the started login");
    let auth: Id = started["auth_id"]
        .as_str()
        .expect("an auth id")
        .parse()
        .expect("an auth id");
    let confirmed = fixture
        .get(&format!("/api/channels/weixin/auth/{auth}"), Some(cookie))
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    confirmed.json().await.expect("the confirmed login")
}

/// Confirms one QR login against the mock iLink and returns the connection id.
async fn bind_confirmed_connection(
    fixture: &SingleFixture,
    cookie: &str,
    server: &Arc<neha_space::server::SpaceServer>,
) -> Id {
    let started = fixture
        .post("/api/channels/weixin/auth/start", Some(cookie), json!({}))
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("the started login");
    let auth: Id = started["auth_id"]
        .as_str()
        .expect("an auth id")
        .parse()
        .expect("an auth id");
    let confirmed = fixture
        .get(&format!("/api/channels/weixin/auth/{auth}"), Some(cookie))
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let confirmed: Value = confirmed.json().await.expect("the confirmed login");
    assert_eq!(confirmed["status"], "confirmed");
    server
        .channels
        .connections()
        .first()
        .map(|connection| connection.id)
        .expect("one confirmed connection")
}

/// One connection row as the offline election reads it.
fn stored_connection(
    id: Id,
    poller_pod_id: Option<&str>,
    poller_lease_until: Option<i64>,
) -> neha_record_sql::store::StoredChannelConnection {
    neha_record_sql::store::StoredChannelConnection {
        id,
        user_id: Id::new(),
        channel_kind: "weixin".to_owned(),
        target_bot_id: None,
        external_bot_id: "mock-bot".to_owned(),
        external_user_id: "wx-user".to_owned(),
        base_url: "http://127.0.0.1:1".to_owned(),
        sync_cursor: String::new(),
        last_context_token: String::new(),
        last_inbound_at: None,
        sync_mode: "smart".to_owned(),
        status: "active".to_owned(),
        token_generation: 1,
        paused_until: None,
        last_error: None,
        poller_pod_id: poller_pod_id.map(str::to_owned),
        poller_lease_until,
        created_at: 0,
        updated_at: 0,
    }
}

/// The election key is the Poller's `pod_id` UUID text, and lease expiry is
/// decided by the database clock rather than by the local Pod.
#[test]
fn channel_election_uses_pod_id_text_and_the_database_clock() {
    let connection = Id::new();
    let this = Id::new().to_string();
    let other = Id::new().to_string();
    let now = 1_700_000_000_000_000_i64;
    let polls =
        |this: &str, pods: &[String], row: &neha_record_sql::store::StoredChannelConnection| {
            crate::channel::this_pod_polls(this, pods, connection, row, Some(now))
        };

    // A never-claimed connection goes to the rendezvous winner: the same
    // `pod_id::text` value the database returns.
    let unclaimed = stored_connection(connection, None, None);
    assert!(polls(&this, std::slice::from_ref(&this), &unclaimed));
    assert!(!polls(&other, std::slice::from_ref(&this), &unclaimed));

    // A live lease held by another Pod is never stolen, and a Pod without the
    // database clock never decides that lease has expired.
    let fresh = stored_connection(connection, Some(&other), Some(now + 20_000_000));
    assert!(!polls(&this, &[this.clone(), other.clone()], &fresh));
    assert!(!crate::channel::this_pod_polls(
        &this,
        &[this.clone(), other.clone()],
        connection,
        &fresh,
        None,
    ));

    // An expired lease admits any live Pod: the claiming UPDATE arbitrates and
    // a live-but-stuck preferred Pod cannot starve the connection.
    let expired = stored_connection(connection, Some(&other), Some(now - 1));
    assert!(polls(&this, &[this.clone(), other.clone()], &expired));

    // The Pod that already holds the lease keeps renewing it.
    let held = stored_connection(connection, Some(&this), Some(now + 20_000_000));
    assert!(polls(&this, std::slice::from_ref(&other), &held));
}

/// A cold Space has no runtime to revoke channels in, so the lifecycle control
/// deletes each connection and its sealed token through the offline Record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_space_lifecycle_controls_revoke_channel_credentials_offline() {
    use crate::runtime::control::{ControlDelivery, ControlRequest, Owner};

    let (_ilink, mock_server, mock_base) = start_mock_ilink().await;
    let fixture = SingleFixture::start_with_channels(
        neha_space::config::DeploymentMode::Local,
        false,
        test_channel_config(mock_base, None),
    )
    .await;
    let cookie = fixture.set_up(false).await;
    let space_id = fixture
        ._running
        .hosting
        .cp
        .default_space_id()
        .await
        .expect("the default Space lookup")
        .expect("the default Space id");
    let space = fixture
        ._running
        .hosting
        .cp
        .store()
        .space(space_id)
        .await
        .expect("the Space row")
        .expect("the default Space");
    let server = fixture
        ._running
        .space_server_for_test(space_id)
        .await
        .expect("the default Space is open");
    let subject = fixture
        ._running
        .hosting
        .cp
        .subject(space_id, space.owner_account_id);
    let owner = server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the Owner identity")
        .expect("the Owner joined the default Space");
    let created = execute_test_command(
        &server,
        &owner,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "WeChat Bot".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await
    .expect("the Bot");
    let _bot: Id = created["bot"]["id"].as_str().unwrap().parse().unwrap();
    let connection = bind_confirmed_connection(&fixture, &cookie, &server).await;
    drop(server);

    // A frozen Account's offline cleanup must find the Space-local user through
    // the directory and delete the connection + token without waking the Space.
    fixture._running.hosting.stop_space_runtime(space_id).await;
    let account = fixture
        ._running
        .hosting
        .cp
        .store()
        .account(space.owner_account_id)
        .await
        .expect("the Owner Account")
        .expect("the Owner Account");
    fixture
        ._running
        .hosting
        .cp
        .store()
        .set_account_status(account.id, "disabled")
        .await
        .expect("the Account is frozen");
    let delivery = fixture
        ._running
        .hosting
        .deliver_control_to(
            ControlRequest::AccountFreeze {
                space_id,
                account_id: account.id,
            },
            Owner::Cold { epoch: 0 },
            false,
        )
        .await
        .expect("the cold Account freeze is delivered");
    assert_eq!(delivery, ControlDelivery::Cold);
    let offline = fixture
        ._running
        .hosting
        .offline_space(space_id)
        .await
        .expect("the offline Record");
    assert!(
        offline
            .connections()
            .await
            .expect("the connections")
            .is_empty(),
        "the cold Account freeze deleted the connection row"
    );
    assert!(
        offline
            .secret(&neha_space::channel::secret_name(connection))
            .await
            .expect("the sealed token read")
            .is_none(),
        "the cold Account freeze deleted the sealed token"
    );
    drop(offline);

    // The freeze removed the connection; unfreeze the Account before binding a
    // second one for the Space-freeze case.
    fixture
        ._running
        .hosting
        .cp
        .store()
        .set_account_status(account.id, "active")
        .await
        .expect("the Account is restored");

    // A second connection proves the Freeze control removes a whole Space's
    // rows while it stays cold.
    let server = fixture
        ._running
        .hosting
        .open_runtime("default")
        .await
        .expect("the Space reopens");
    let second = bind_confirmed_connection(&fixture, &cookie, &server.server).await;
    drop(server);
    fixture._running.hosting.stop_space_runtime(space_id).await;
    fixture
        ._running
        .hosting
        .cp
        .spaces()
        .set_space_status(space_id, SpaceStatus::Disabled)
        .await
        .expect("the Space is frozen");
    let delivery = fixture
        ._running
        .hosting
        .deliver_control_to(
            ControlRequest::Freeze { space_id, epoch: 9 },
            Owner::Cold { epoch: 9 },
            false,
        )
        .await
        .expect("the cold Freeze is delivered");
    assert_eq!(delivery, ControlDelivery::Completed);
    let offline = fixture
        ._running
        .hosting
        .offline_space(space_id)
        .await
        .expect("the offline Record");
    assert!(
        offline
            .connections()
            .await
            .expect("the connections")
            .is_empty(),
        "the cold Freeze deleted the connection row"
    );
    assert!(
        offline
            .secret(&neha_space::channel::secret_name(second))
            .await
            .expect("the sealed token read")
            .is_none(),
        "the cold Freeze deleted the sealed token"
    );

    // Reopening loads no connection, so the revoked connection cannot come
    // back as `connected: true` after a restart.
    fixture
        ._running
        .hosting
        .cp
        .spaces()
        .set_space_status(space_id, SpaceStatus::Active)
        .await
        .expect("the Space is restored for the reopen");
    let reopened = fixture
        ._running
        .hosting
        .open_runtime("default")
        .await
        .expect("the Space opens after the freeze");
    assert!(reopened.server.channels.connections().is_empty());

    drop(reopened);
    drop(offline);
    fixture.shutdown().await;
    mock_server.abort();
}

/// PostgreSQL stores the Pod's UUID in `cluster_nodes.pod_id`; the election must
/// read that column, keep only fresh non-draining Pods, and return the database
/// clock used to judge poller leases.
#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_channel_election_reads_pod_ids_and_skips_stale_or_draining_nodes() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL Channel election test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url)
        .await
        .expect("an isolated PostgreSQL schema");
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .expect("a control pool");
    let directory = tempfile::tempdir().expect("a temporary directory");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listener");
    let running = crate::Hosting::start_postgres_for_test(
        neha_host::Config {
            root: directory.path().to_path_buf(),
            storage: neha_space::config::Storage::Local,
            domain: "neha.test".to_owned(),
            origin: "https://neha.test".to_owned(),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        listener,
        neha_host::Role::Space,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "election-gateway-secret",
        "127.0.0.1/32",
    )
    .await
    .expect("a Cluster Space Pod starts");
    let node = running
        .hosting
        .placement
        .cluster_node()
        .expect("a Cluster node")
        .pod_id();
    let live = uuid::Uuid::new_v4();
    let stale = uuid::Uuid::new_v4();
    let draining = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining) \
         VALUES ($1, $2, now(), false)",
    )
    .bind(live)
    .bind("127.0.0.1:7001")
    .execute(&control)
    .await
    .expect("a live second Pod");
    sqlx::query(
        "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining) \
         VALUES ($1, $2, now() - interval '120 seconds', false)",
    )
    .bind(stale)
    .bind("127.0.0.1:7002")
    .execute(&control)
    .await
    .expect("a stale Pod");
    sqlx::query(
        "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining) \
         VALUES ($1, $2, now(), true)",
    )
    .bind(draining)
    .bind("127.0.0.1:7003")
    .execute(&control)
    .await
    .expect("a draining Pod");

    let (pods, db_now) = crate::channel::cluster_pods(&running.hosting).await;
    assert!(
        pods.contains(&node.to_string()),
        "the Pod's own UUID text is elected"
    );
    assert!(
        pods.contains(&live.to_string()),
        "a fresh second Pod is elected"
    );
    assert!(
        !pods.contains(&stale.to_string()),
        "a stale heartbeat is not elected"
    );
    assert!(
        !pods.contains(&draining.to_string()),
        "a draining Pod is not elected"
    );
    let mut sorted = pods.clone();
    sorted.sort();
    assert_eq!(pods, sorted, "the election order is deterministic");
    let now = db_now.expect("the database clock");
    assert!(
        now > 1_600_000_000_000_000,
        "the database clock is returned in Unix microseconds: {now}"
    );

    sqlx::query("DELETE FROM cluster_nodes WHERE pod_id = ANY($1)")
        .bind(vec![live, stale, draining])
        .execute(&control)
        .await
        .expect("the temporary nodes are removed");
    running.shutdown().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}

#[derive(Default)]
struct MockTelegram {
    updates: Mutex<VecDeque<Vec<Value>>>,
    sent_messages: Mutex<Vec<Value>>,
    edited_messages: Mutex<Vec<Value>>,
    answered_callbacks: Mutex<Vec<Value>>,
    chat_actions: Mutex<Vec<Value>>,
    delete_webhook_calls: AtomicU64,
    set_commands_calls: AtomicU64,
    next_message_id: AtomicU64,
    notify: Notify,
}

impl MockTelegram {
    fn push_updates(&self, batch: Vec<Value>) {
        self.updates.lock().expect("tg updates").push_back(batch);
    }

    fn sent_messages(&self) -> Vec<Value> {
        self.sent_messages.lock().expect("tg sent").clone()
    }

    fn edited_messages(&self) -> Vec<Value> {
        self.edited_messages.lock().expect("tg edited").clone()
    }

    fn answered_callbacks(&self) -> Vec<Value> {
        self.answered_callbacks
            .lock()
            .expect("tg callbacks")
            .clone()
    }
}

async fn mock_telegram_handler(
    State(state): State<Arc<MockTelegram>>,
    request: axum::extract::Request,
) -> axum::response::Response {
    let path = request.uri().path().to_owned();
    let body = axum::body::to_bytes(request.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap_or_default();
    if path.starts_with("/file/bot") {
        // Return distinct JPEG/OGG bytes per file path so Neha's content-hash
        // file deduplication treats distinct album photos as separate Files.
        let mut bytes = vec![0xffu8, 0xd8, 0xff, 0xe0];
        bytes.extend_from_slice(path.as_bytes());
        bytes.extend_from_slice(&[0xff, 0xd9]);
        return (StatusCode::OK, bytes).into_response();
    }
    let method = path.rsplit('/').next().unwrap_or("");
    let json_body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    match method {
        "getMe" => Json(json!({
            "ok": true,
            "result": {
                "id": 9001,
                "is_bot": true,
                "first_name": "Neha Mock",
                "username": "neha_mock_bot",
            }
        }))
        .into_response(),
        "deleteWebhook" => {
            state.delete_webhook_calls.fetch_add(1, Ordering::SeqCst);
            Json(json!({"ok": true, "result": true})).into_response()
        }
        "setMyCommands" => {
            state.set_commands_calls.fetch_add(1, Ordering::SeqCst);
            Json(json!({"ok": true, "result": true})).into_response()
        }
        "getUpdates" => {
            let batch = state
                .updates
                .lock()
                .expect("tg updates")
                .pop_front()
                .unwrap_or_default();
            if batch.is_empty() {
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            Json(json!({"ok": true, "result": batch})).into_response()
        }
        "sendMessage" => {
            let msg_id = state.next_message_id.fetch_add(1, Ordering::SeqCst) + 100;
            let mut stored = json_body.clone();
            stored["assigned_message_id"] = json!(msg_id);
            state.sent_messages.lock().expect("tg sent").push(stored);
            state.notify.notify_waiters();
            Json(json!({
                "ok": true,
                "result": {
                    "message_id": msg_id,
                    "chat": {"id": json_body["chat_id"], "type": "private"},
                    "text": json_body["text"].as_str().unwrap_or(""),
                }
            }))
            .into_response()
        }
        "editMessageText" => {
            state
                .edited_messages
                .lock()
                .expect("tg edited")
                .push(json_body);
            state.notify.notify_waiters();
            Json(json!({"ok": true, "result": true})).into_response()
        }
        "answerCallbackQuery" => {
            state
                .answered_callbacks
                .lock()
                .expect("tg callbacks")
                .push(json_body);
            state.notify.notify_waiters();
            Json(json!({"ok": true, "result": true})).into_response()
        }
        "sendChatAction" => {
            state
                .chat_actions
                .lock()
                .expect("tg actions")
                .push(json_body);
            state.notify.notify_waiters();
            Json(json!({"ok": true, "result": true})).into_response()
        }
        "getFile" => {
            let file_id = json_body["file_id"].as_str().unwrap_or("file");
            let file_path = if file_id.contains("voice") {
                format!("voice/{file_id}.ogg")
            } else {
                format!("photos/{file_id}.jpg")
            };
            Json(json!({
                "ok": true,
                "result": {
                    "file_id": file_id,
                    "file_size": 4 + file_path.len(),
                    "file_path": file_path,
                }
            }))
            .into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn start_mock_telegram() -> (Arc<MockTelegram>, tokio::task::JoinHandle<()>, String) {
    let state = Arc::new(MockTelegram::default());
    let app = Router::new()
        .fallback(mock_telegram_handler)
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the mock Telegram listener");
    let addr = listener.local_addr().expect("an address");
    let base = format!("http://{addr}");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (state, task, base)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telegram_pairing_media_group_voice_inline_keyboard_and_wechat_coexistence() {
    let (_ilink, ilink_server, ilink_base) = start_mock_ilink().await;
    let (tg, tg_server, tg_base) = start_mock_telegram().await;
    let (provider_base, provider_task) = question_provider().await;

    let fixture = SingleFixture::start_with_channels(
        neha_space::config::DeploymentMode::Local,
        false,
        test_channel_config(ilink_base, Some(tg_base)),
    )
    .await;
    let cookie = fixture.set_up(false).await;
    let space_id = fixture
        ._running
        .hosting
        .cp
        .default_space_id()
        .await
        .expect("a default Space")
        .expect("the default Space id");
    let space = fixture
        ._running
        .hosting
        .cp
        .store()
        .space(space_id)
        .await
        .expect("the Space row")
        .expect("the Space");
    let host_account = fixture
        ._running
        .hosting
        .cp
        .store()
        .account(space.owner_account_id)
        .await
        .expect("the owner row")
        .expect("the owner");
    let server = fixture
        ._running
        .space_server_for_test(space_id)
        .await
        .expect("the default Space is open");
    let subject = fixture
        ._running
        .hosting
        .cp
        .subject(space_id, host_account.id);
    let owner = server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the Owner identity")
        .expect("the Owner joined the default Space");

    let created = execute_test_command(
        &server,
        &owner,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Coexist Bot".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await
    .expect("the Bot");
    let chat_id: Id = created["chat"]["id"].as_str().unwrap().parse().unwrap();
    execute_test_command(
        &server,
        &owner,
        CommandCall::ProviderAdd(ProviderAdd {
            name: Some("Scripted".to_owned()),
            protocol: ProviderProtocol::ChatCompletions,
            base_url: provider_base,
            api_key: "sk-test".to_owned(),
            declarations: vec![ModelDeclaration {
                name: "fake-model".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            default_model: Some("fake-model".to_owned()),
            thinking: None,
            vendor: None,
            metadata_vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await
    .expect("the scripted Provider");

    // 1. Connect WeChat first.
    let wx = confirm_channel_login(&fixture, &cookie).await;
    assert_eq!(wx["status"], "confirmed");

    // 2. Start Telegram pairing: validates getMe, deleteWebhook, setMyCommands.
    let tg_start = fixture
        .post(
            "/api/channels/telegram/auth/start",
            Some(&cookie),
            json!({ "bot_token": "9001:mock-tg-secret-token" }),
        )
        .await;
    assert_eq!(tg_start.status(), StatusCode::OK);
    let tg_start: Value = tg_start.json().await.expect("started telegram auth");
    let auth_id: Id = tg_start["auth_id"].as_str().unwrap().parse().unwrap();
    let deep_link = tg_start["deep_link"].as_str().unwrap();
    assert!(
        deep_link.starts_with("https://t.me/neha_mock_bot?start="),
        "deep link uses bot username: {deep_link}"
    );
    let start_code = deep_link.split("?start=").nth(1).unwrap().to_owned();
    assert_eq!(tg.delete_webhook_calls.load(Ordering::SeqCst), 1);
    assert_eq!(tg.set_commands_calls.load(Ordering::SeqCst), 1);

    // 3. A group /start must be strictly ignored during pairing.
    tg.push_updates(vec![json!({
        "update_id": 10,
        "message": {
            "message_id": 1,
            "date": 1_700_000_000,
            "chat": {"id": -100123456, "type": "supergroup"},
            "from": {"id": 777, "is_bot": false, "language_code": "en"},
            "text": format!("/start {start_code}"),
        }
    })]);
    let pending = fixture
        .get(
            &format!("/api/channels/telegram/auth/{auth_id}"),
            Some(&cookie),
        )
        .await;
    assert_eq!(pending.status(), StatusCode::OK);
    let pending: Value = pending.json().await.unwrap();
    assert_eq!(pending["status"], "wait");

    // 4. A private /start with the matching code confirms pairing.
    tg.push_updates(vec![json!({
        "update_id": 11,
        "message": {
            "message_id": 2,
            "date": 1_700_000_001,
            "chat": {"id": 777, "type": "private"},
            "from": {"id": 777, "is_bot": false, "language_code": "en"},
            "text": format!("/start {start_code}"),
        }
    })]);
    let confirmed = fixture
        .get(
            &format!("/api/channels/telegram/auth/{auth_id}"),
            Some(&cookie),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let confirmed: Value = confirmed.json().await.unwrap();
    assert_eq!(confirmed["status"], "confirmed");
    assert_eq!(
        confirmed["connection"]["external_bot_username"],
        "neha_mock_bot"
    );

    // 5. Both WeChat and Telegram coexist on GET /api/channels.
    let list = fixture.get("/api/channels", Some(&cookie)).await;
    assert_eq!(list.status(), StatusCode::OK);
    let list: Value = list.json().await.unwrap();
    let channels = list["channels"].as_array().unwrap();
    assert_eq!(
        channels.len(),
        2,
        "both WeChat and Telegram coexist: {list}"
    );
    assert!(channels.iter().any(|c| c["kind"] == "weixin"));
    assert!(channels.iter().any(|c| c["kind"] == "telegram"));

    // 6. Send foreign user + group update (both dropped) + a 2-photo media_group_id album.
    tg.push_updates(vec![
        json!({
            "update_id": 12,
            "message": {
                "message_id": 3,
                "date": 1_700_000_002,
                "chat": {"id": 999, "type": "private"},
                "from": {"id": 999, "is_bot": false},
                "text": "stranger should be ignored",
            }
        }),
        json!({
            "update_id": 13,
            "message": {
                "message_id": 4,
                "date": 1_700_000_003,
                "chat": {"id": -100555, "type": "group"},
                "from": {"id": 777, "is_bot": false},
                "text": "group should be ignored",
            }
        }),
        json!({
            "update_id": 14,
            "message": {
                "message_id": 5,
                "date": 1_700_000_004,
                "chat": {"id": 777, "type": "private"},
                "from": {"id": 777, "is_bot": false, "language_code": "en"},
                "media_group_id": "album-1",
                "caption": "compare these two photos",
                "photo": [{"file_id": "photo-1", "width": 100, "height": 100, "file_size": 4}],
            }
        }),
        json!({
            "update_id": 15,
            "message": {
                "message_id": 6,
                "date": 1_700_000_004,
                "chat": {"id": 777, "type": "private"},
                "from": {"id": 777, "is_bot": false, "language_code": "en"},
                "media_group_id": "album-1",
                "photo": [{"file_id": "photo-2", "width": 100, "height": 100, "file_size": 4}],
            }
        }),
    ]);

    // Wait for the Question card with Inline Keyboard to arrive on Telegram.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let question_card = loop {
        if let Some(msg) = tg.sent_messages().into_iter().find(|m| {
            m["text"]
                .as_str()
                .is_some_and(|t| t.contains("Which region?"))
        }) {
            break msg;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!(
                "Telegram did not receive the Question card: {:?}",
                tg.sent_messages()
            );
        }
        let _ = tokio::time::timeout(Duration::from_millis(200), tg.notify.notified()).await;
    };

    // Assert Inline Keyboard buttons exist and grab the "US" (index 1) callback_data.
    let keyboard = question_card["reply_markup"]["inline_keyboard"]
        .as_array()
        .expect("Question card must have inline_keyboard");
    let us_callback = keyboard
        .iter()
        .filter_map(Value::as_array)
        .flatten()
        .find(|btn| btn["text"].as_str() == Some("2. US"))
        .and_then(|btn| btn["callback_data"].as_str())
        .expect("US inline button with callback_data")
        .to_owned();
    let card_message_id = question_card["assigned_message_id"].as_i64().unwrap();

    // Verify the 2-photo media_group became ONE Message carrying 2 files, and foreign/group texts were dropped.
    let chat_messages = server
        .store
        .reader()
        .messages_after(chat_id, None, neha::seq::Seq::ZERO, None)
        .await
        .expect("chat messages");
    assert!(
        !chat_messages
            .iter()
            .any(|m| m.text.contains("stranger") || m.text.contains("group should")),
        "foreign user and group updates were dropped"
    );
    let album_msg = chat_messages
        .iter()
        .find(|m| m.text.contains("compare these two photos"))
        .expect("media_group album message");
    assert_eq!(
        album_msg.files.len(),
        2,
        "media_group_id batched both photos into a single Message: {:?}",
        album_msg.files
    );

    // 7. Click the Inline Keyboard button via callback_query -> answerCallbackQuery + editMessageText + final reply.
    tg.push_updates(vec![json!({
        "update_id": 16,
        "callback_query": {
            "id": "cbq-1",
            "from": {"id": 777, "is_bot": false, "language_code": "en"},
            "message": {
                "message_id": card_message_id,
                "date": 1_700_000_005,
                "chat": {"id": 777, "type": "private"},
                "text": question_card["text"],
            },
            "data": us_callback,
        }
    })]);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let answered = tg
            .answered_callbacks()
            .iter()
            .any(|c| c["callback_query_id"] == "cbq-1");
        let edited = tg
            .edited_messages()
            .iter()
            .any(|e| e["message_id"] == card_message_id);
        let finished = tg.sent_messages().iter().any(|m| {
            m["text"]
                .as_str()
                .is_some_and(|t| t.contains("Picked US and finished."))
        });
        if answered && edited && finished {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!(
                "Telegram callback settle incomplete: answered={:?}, edited={:?}, sent={:?}",
                tg.answered_callbacks(),
                tg.edited_messages(),
                tg.sent_messages()
            );
        }
        let _ = tokio::time::timeout(Duration::from_millis(200), tg.notify.notified()).await;
    }
    // Give any racing outbound settle hook a moment to fire, then prove the
    // Telegram callback produced exactly ONE editMessageText call (never double-edited).
    tokio::time::sleep(Duration::from_millis(250)).await;
    let card_edits: Vec<_> = tg
        .edited_messages()
        .into_iter()
        .filter(|e| e["message_id"] == card_message_id)
        .collect();
    assert_eq!(
        card_edits.len(),
        1,
        "Telegram callback must produce exactly 1 editMessageText call without double-editing: {card_edits:?}"
    );

    // 8. Send a voice note -> verify it downloads as a file attachment with localized voice echo.
    tg.push_updates(vec![json!({
        "update_id": 17,
        "message": {
            "message_id": 7,
            "date": 1_700_000_006,
            "chat": {"id": 777, "type": "private"},
            "from": {"id": 777, "is_bot": false, "language_code": "en"},
            "voice": {
                "file_id": "voice-1",
                "duration": 7,
                "mime_type": "audio/ogg",
                "file_size": 4,
            }
        }
    })]);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let msgs = server
            .store
            .reader()
            .messages_after(chat_id, None, neha::seq::Seq::ZERO, None)
            .await
            .expect("chat messages");
        let saved_voice_file = msgs.iter().any(|m| m.text.is_empty() && m.files.len() == 1);
        let sent_voice_echo = tg
            .sent_messages()
            .iter()
            .any(|m| m["text"].as_str().is_some_and(|t| t.contains("7s")));
        if saved_voice_file && sent_voice_echo {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!(
                "Telegram voice note was not ingested with duration echo: msgs={msgs:?}, sent={:?}",
                tg.sent_messages()
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    fixture.shutdown().await;
    provider_task.abort();
    tg_server.abort();
    ilink_server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pr4b_persisted_delivered_cards_cross_client_telegram_edit_missed_digest_and_user_locale() {
    let (ilink, ilink_server, ilink_base) = start_mock_ilink().await;
    let (tg, tg_server, tg_base) = start_mock_telegram().await;
    let (provider_base, provider_task) = question_provider().await;

    let fixture = SingleFixture::start_with_channels(
        neha_space::config::DeploymentMode::Local,
        false,
        test_channel_config(ilink_base, Some(tg_base)),
    )
    .await;
    let cookie = fixture.set_up(false).await;
    let space_id = fixture
        ._running
        .hosting
        .cp
        .default_space_id()
        .await
        .expect("a default Space")
        .expect("the default Space id");
    let space = fixture
        ._running
        .hosting
        .cp
        .store()
        .space(space_id)
        .await
        .expect("the Space row")
        .expect("the Space");
    let host_account = fixture
        ._running
        .hosting
        .cp
        .store()
        .account(space.owner_account_id)
        .await
        .expect("the owner row")
        .expect("the owner");
    let server = fixture
        ._running
        .space_server_for_test(space_id)
        .await
        .expect("the default Space is open");
    let subject = fixture
        ._running
        .hosting
        .cp
        .subject(space_id, host_account.id);
    let owner = server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the Owner identity")
        .expect("the Owner joined the default Space");

    let created = execute_test_command(
        &server,
        &owner,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Persist Bot".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await
    .expect("the Bot");
    let chat_id: Id = created["chat"]["id"].as_str().unwrap().parse().unwrap();
    execute_test_command(
        &server,
        &owner,
        CommandCall::ProviderAdd(ProviderAdd {
            name: Some("Scripted".to_owned()),
            protocol: ProviderProtocol::ChatCompletions,
            base_url: provider_base,
            api_key: "sk-test".to_owned(),
            declarations: vec![ModelDeclaration {
                name: "fake-model".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            default_model: Some("fake-model".to_owned()),
            thinking: None,
            vendor: None,
            metadata_vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await
    .expect("the scripted Provider");

    // 1. Validate PUT /api/me/locale (rejects invalid locale, accepts en-US & zh-CN).
    let bad_locale = fixture
        .put(
            "/api/me/locale",
            Some(&cookie),
            json!({ "locale": "fr-FR" }),
        )
        .await;
    assert_eq!(bad_locale.status(), StatusCode::BAD_REQUEST);
    let en_locale = fixture
        .put(
            "/api/me/locale",
            Some(&cookie),
            json!({ "locale": "en-US" }),
        )
        .await;
    assert_eq!(en_locale.status(), StatusCode::OK);
    assert_eq!(
        server
            .store
            .channels()
            .user_locale(owner.id)
            .await
            .unwrap()
            .as_deref(),
        Some("en-US")
    );

    // 2. Connect WeChat and Telegram.
    let wx_conn_id = bind_confirmed_connection(&fixture, &cookie, &server).await;
    let tg_start = fixture
        .post(
            "/api/channels/telegram/auth/start",
            Some(&cookie),
            json!({ "bot_token": "9001:mock-tg-secret-token" }),
        )
        .await;
    let tg_start: Value = tg_start.json().await.unwrap();
    let auth_id: Id = tg_start["auth_id"].as_str().unwrap().parse().unwrap();
    let start_code = tg_start["deep_link"]
        .as_str()
        .unwrap()
        .split("?start=")
        .nth(1)
        .unwrap()
        .to_owned();
    tg.push_updates(vec![json!({
        "update_id": 1,
        "message": {
            "message_id": 1,
            "date": 1_700_000_000,
            "chat": {"id": 777, "type": "private"},
            "from": {"id": 777, "is_bot": false, "language_code": "zh"},
            "text": format!("/start {start_code}"),
        }
    })]);
    let tg_confirmed: Value = fixture
        .get(
            &format!("/api/channels/telegram/auth/{auth_id}"),
            Some(&cookie),
        )
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(tg_confirmed["status"], "confirmed");
    // A brand-new second channel starts channel-only; this flow needs Telegram
    // to deliver the proactive Question card, so switch it to Smart sync.
    let tg_smart = fixture
        .patch(
            "/api/channels/telegram",
            &cookie,
            json!({"sync_mode": "smart"}),
        )
        .await;
    assert_eq!(tg_smart.status(), StatusCode::OK);

    // Because user_locales is en-US (priority 1), even WeChat /help answers in English
    // and delivers a one-time missed-notice digest recorded while the 24h window was closed.
    server
        .store
        .channels()
        .append_channel_missed_notice(
            neha_record_sql::store::StoredChannelMissedNotice {
                id: Id::new(),
                connection_id: wx_conn_id,
                kind: "task".to_owned(),
                summary: "[Ops] Task completed: Nightly backup".to_owned(),
                created_at: 1_000,
            },
            20,
        )
        .await
        .unwrap();
    ilink.push_batch(vec![json!({
        "seq": 1,
        "message_id": "wx-reopen-1",
        "from_user_id": "wx-user",
        "message_type": 1,
        "context_token": "ctx-1",
        "create_time_ms": 1_700_000_000_100u64,
        "item_list": [{"type": 1, "text_item": {"text": "/help"}}],
    })]);
    let digest_and_help = wait_for_sent_where(&ilink, Duration::from_secs(20), |text| {
        text.contains("Nightly backup")
    })
    .await;
    assert!(
        digest_and_help.iter().any(|text| text
            .contains("While your WeChat push window was closed")
            && text.contains("Nightly backup")),
        "WeChat received English missed-notice digest on window reopen: {digest_and_help:?}"
    );
    // The digest send is recorded before its rows are deleted, so wait for the
    // handler to finish clearing them and confirm they are never repeated.
    let cleared = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if server
                .store
                .channels()
                .channel_missed_notices(wx_conn_id)
                .await
                .unwrap()
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        cleared.is_ok(),
        "the delivered missed notice must be deleted after the digest send"
    );

    // 3. Switch user_locales to zh-CN -> Telegram Question card renders in Chinese,
    // and settling it from Web/Desktop triggers editMessageText clearing Telegram's keyboard!
    let zh_locale = fixture
        .put(
            "/api/me/locale",
            Some(&cookie),
            json!({ "locale": "zh-CN" }),
        )
        .await;
    assert_eq!(zh_locale.status(), StatusCode::OK);

    execute_test_command(
        &server,
        &owner,
        CommandCall::MessageSend(MessageSend {
            chat: chat_id,
            text: "ask me now".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await
    .expect("desktop message");
    neha_space::server::test_support::wake_runtime_for_test(&server);

    // Wait for Telegram Question card (rendered in Chinese per user_locales = zh-CN).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let tg_card = loop {
        if let Some(msg) = tg.sent_messages().into_iter().find(|m| {
            m["text"]
                .as_str()
                .is_some_and(|t| t.contains("Which region?"))
        }) {
            break msg;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!(
                "Telegram did not receive Question card: {:?}",
                tg.sent_messages()
            );
        }
        let _ = tokio::time::timeout(Duration::from_millis(200), tg.notify.notified()).await;
    };
    assert!(
        tg_card["text"].as_str().unwrap().contains("提问"),
        "Telegram card followed persisted user_locales = zh-CN: {}",
        tg_card["text"]
    );
    let tg_msg_id = tg_card["assigned_message_id"].as_i64().unwrap();

    // Also wait for WeChat to persist the delivered Question card, then wipe memory
    // (simulating a Space restart / 5-min Cluster passivation) and prove the SQL row
    // is present!
    let _wx_card = wait_for_sent_where(&ilink, Duration::from_secs(20), |text| {
        text.contains("Which region?")
    })
    .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let persisted_wx = server
            .store
            .channels()
            .channel_delivered_cards_for_connection(wx_conn_id)
            .await
            .unwrap();
        if !persisted_wx.is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "WeChat delivered card persisted in channel_delivered_cards"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    // Wipe in-memory delivered cache to simulate restart/passivation.
    server.channels.retain_delivered(wx_conn_id, &[]);
    assert!(server.channels.delivered_cards(wx_conn_id).is_empty());

    // Now answer the Question via bare WeChat reply (`2`) AFTER in-memory cache was wiped:
    // proves SQL-persisted `channel_delivered_cards` restores bare-reply routing AND
    // proves settling the Question triggers Telegram `editMessageText` clearing the keyboard!
    ilink.push_batch(vec![json!({
        "seq": 2,
        "message_id": "wx-bare-after-restart",
        "from_user_id": "wx-user",
        "message_type": 1,
        "context_token": "ctx-2",
        "create_time_ms": 1_700_000_000_200u64,
        "item_list": [{"type": 1, "text_item": {"text": "2"}}],
    })]);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let tg_edited = tg.edited_messages().into_iter().any(|edit| {
            edit["message_id"] == tg_msg_id
                && edit["reply_markup"]["inline_keyboard"] == json!([])
                && edit["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("已在 Neha 客户端回答") && t.contains("US"))
        });
        let wx_settled = ilink
            .sent_texts()
            .iter()
            .any(|text| text.contains("已提交你的选择"));
        let chat_finished = server
            .store
            .reader()
            .messages_after(chat_id, None, neha::seq::Seq::ZERO, None)
            .await
            .unwrap_or_default()
            .iter()
            .any(|m| m.text.contains("Picked US and finished."));
        let wx_cards_cleared = server
            .store
            .channels()
            .channel_delivered_cards_for_connection(wx_conn_id)
            .await
            .unwrap_or_default()
            .is_empty();
        if tg_edited && wx_settled && chat_finished && wx_cards_cleared {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!(
                "expected post-restart bare reply + Telegram editMessageText clear: tg_edited={:?}, wx_sent={:?}",
                tg.edited_messages(),
                ilink.sent_texts()
            );
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    fixture.shutdown().await;
    provider_task.abort();
    tg_server.abort();
    ilink_server.abort();
}
