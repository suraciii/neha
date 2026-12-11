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
use neha::surface::{BotCreate, CommandCall};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::execute_test_command;
use super::single_origin::SingleFixture;

#[derive(Default)]
struct MockIlink {
    batches: Mutex<VecDeque<Vec<Value>>>,
    sent: Mutex<Vec<Value>>,
    sent_notify: Notify,
    base: Mutex<String>,
    updates: AtomicU64,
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wechat_connection_answers_and_a_replayed_message_stays_one() {
    // 1. A process-local iLink server whose status is already confirmed.
    let ilink = Arc::new(MockIlink::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the mock iLink listener");
    let mock_base = format!("http://{}", listener.local_addr().expect("an address"));
    *ilink.base.lock().expect("base") = mock_base.clone();
    let router = Router::new()
        .fallback(mock_ilink)
        .with_state(Arc::clone(&ilink));
    let mock_server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    neha_space::channel::service::set_test_api_base(Some(mock_base.clone()));
    crate::hosting::channel::enable_manager_for_test();

    // 2. A Local deployment with its default Space and owner.
    let fixture = SingleFixture::start(neha_space::config::DeploymentMode::Local, false).await;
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
    execute_test_command(
        &server,
        &owner,
        CommandCall::UserPrimaryBotSet { bot: Some(bot) },
    )
    .await
    .expect("the Primary Bot");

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

    // The manager reconciles every five seconds; the reply proves the full loop.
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
        text.contains("任务失败") || text.contains("任务已完成")
    })
    .await;
    assert!(
        sent.iter()
            .any(|text| text.contains("任务失败") || text.contains("任务已完成")),
        "the terminal Run result reached WeChat: {sent:?}"
    );
    let delivered = ilink.sent_texts().len();
    assert!(
        ilink.updates.load(Ordering::SeqCst) >= 2,
        "the second poll replayed the message"
    );

    // A third delivery of the same protocol message adds no Message, no Run,
    // and no WeChat delivery: the connection records the routed message id.
    ilink.push_batch(vec![json!({
        "seq": 3,
        "message_id": "message-hello",
        "from_user_id": "wx-user",
        "message_type": 1,
        "context_token": "context-3",
        "create_time_ms": 1_700_000_000_001u64,
        "item_list": [{"type": 1, "text_item": {"text": "hello"}}],
    })]);
    tokio::time::sleep(Duration::from_secs(2)).await;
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

    neha_space::channel::service::set_test_api_base(None);
    mock_server.abort();
}
