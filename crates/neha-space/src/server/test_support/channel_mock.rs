//! Loopback WeChat/Telegram HTTP fake for channel delivery tests.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State as AxumState;
use axum::response::IntoResponse as _;
use axum::{Json, Router};
use serde_json::{Value, json};

/// One mock channel endpoint recording sent texts and Telegram edits.
#[derive(Default)]
pub struct MockChannel {
    weixin_sent: Mutex<Vec<String>>,
    telegram_edits: Mutex<Vec<String>>,
    fail_weixin_send: AtomicBool,
    fail_telegram_edit: AtomicBool,
    notify: tokio::sync::Notify,
}

impl MockChannel {
    /// Starts a loopback server and returns its base URL and task handle.
    pub async fn start() -> (Arc<Self>, String, tokio::task::JoinHandle<()>) {
        let state = Arc::new(Self::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("the mock channel listener");
        let base = format!("http://{}", listener.local_addr().expect("a mock address"));
        let router = Router::new()
            .fallback(handle)
            .with_state(Arc::clone(&state));
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        (state, base, task)
    }

    /// Returns the WeChat texts sent so far.
    pub fn sent_texts(&self) -> Vec<String> {
        self.weixin_sent.lock().expect("mock sent texts").clone()
    }

    /// Returns how many Telegram `editMessageText` calls succeeded.
    pub fn telegram_edit_count(&self) -> usize {
        self.telegram_edits
            .lock()
            .expect("mock telegram edits")
            .len()
    }

    /// Makes every WeChat send answer HTTP 500 while `fail` is true.
    pub fn fail_weixin_send(&self, fail: bool) {
        self.fail_weixin_send.store(fail, Ordering::SeqCst);
    }

    /// Makes every Telegram edit answer HTTP 500 while `fail` is true.
    pub fn fail_telegram_edit(&self, fail: bool) {
        self.fail_telegram_edit.store(fail, Ordering::SeqCst);
    }

    /// Waits until one WeChat text matches `predicate`, bounded by `timeout`.
    pub async fn wait_for_text(
        &self,
        timeout: Duration,
        predicate: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let sent = self.sent_texts();
            if sent.iter().any(|text| predicate(text)) {
                return sent;
            }
            if tokio::time::Instant::now() >= deadline {
                return sent;
            }
            let _ = tokio::time::timeout(Duration::from_millis(50), self.notify.notified()).await;
        }
    }
}

async fn handle(
    AxumState(state): AxumState<Arc<MockChannel>>,
    request: axum::extract::Request,
) -> axum::response::Response {
    let path = request.uri().path().to_owned();
    let body = axum::body::to_bytes(request.into_body(), 1024 * 1024)
        .await
        .unwrap_or_default();
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if path.ends_with("/sendmessage") {
        if state.fail_weixin_send.load(Ordering::SeqCst) {
            return axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        if let Some(text) = value
            .pointer("/msg/item_list/0/text_item/text")
            .and_then(Value::as_str)
        {
            state
                .weixin_sent
                .lock()
                .expect("mock sent texts")
                .push(text.to_owned());
        }
        state.notify.notify_waiters();
        return Json(json!({"ret": 0})).into_response();
    }
    if path.ends_with("/editMessageText") {
        if state.fail_telegram_edit.load(Ordering::SeqCst) {
            return axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        if let Some(text) = value.get("text").and_then(Value::as_str) {
            state
                .telegram_edits
                .lock()
                .expect("mock telegram edits")
                .push(text.to_owned());
        }
        state.notify.notify_waiters();
        return Json(json!({"ok": true, "result": true})).into_response();
    }
    if path.ends_with("/sendMessage") {
        return Json(json!({"ok": true, "result": {"message_id": 1}})).into_response();
    }
    if path.ends_with("/getconfig") {
        return Json(json!({"ret": 0, "typing_ticket": "typing-ticket"})).into_response();
    }
    Json(json!({"ret": 0, "ok": true, "result": {}})).into_response()
}
