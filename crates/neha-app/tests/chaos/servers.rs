use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use neha::time::Timestamp;
use serde_json::{Value, json};
use tokio::sync::Notify;

/// The deterministic OpenAI-compatible Model used by the process chaos test.
pub struct ModelServer {
    /// The loopback base URL.
    pub url: String,
    hold_after: Arc<AtomicUsize>,
    release: Arc<Notify>,
    requests: Arc<Mutex<HashMap<String, Vec<Timestamp>>>>,
    responses: Arc<Mutex<HashMap<String, Vec<Timestamp>>>>,
}

impl ModelServer {
    /// Starts the fixture on an ephemeral port.
    pub async fn start() -> Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let hold_after = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(Notify::new());
        let requests = Arc::new(Mutex::new(HashMap::new()));
        let responses = Arc::new(Mutex::new(HashMap::new()));
        let app = Router::new().route(
            "/v1/chat/completions",
            post({
                let hold_after = Arc::clone(&hold_after);
                let release = Arc::clone(&release);
                let requests = Arc::clone(&requests);
                let responses = Arc::clone(&responses);
                move |headers, body| {
                    completion(
                        headers,
                        body,
                        Arc::clone(&hold_after),
                        Arc::clone(&release),
                        Arc::clone(&requests),
                        Arc::clone(&responses),
                    )
                }
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            url: format!("http://{addr}/v1"),
            hold_after,
            release,
            requests,
            responses,
        })
    }

    /// Holds the Model call after one completed tool result.
    pub fn hold_after_step(&self, step: usize) {
        self.hold_after.store(step, Ordering::SeqCst);
    }

    /// Releases the held Model call.
    pub fn release_step(&self) {
        self.hold_after.store(0, Ordering::SeqCst);
        self.release.notify_waiters();
    }

    /// Returns the first request timestamp for one chaos marker.
    pub fn first_request(&self, marker: &str) -> Option<Timestamp> {
        self.requests
            .lock()
            .unwrap()
            .get(marker)
            .and_then(|times| times.first().copied())
    }

    /// Returns the first response timestamp for one chaos marker.
    pub fn first_response(&self, marker: &str) -> Option<Timestamp> {
        self.responses
            .lock()
            .unwrap()
            .get(marker)
            .and_then(|times| times.first().copied())
    }
}

async fn completion(
    headers: HeaderMap,
    body: axum::extract::Json<Value>,
    hold_after: Arc<AtomicUsize>,
    release: Arc<Notify>,
    requests: Arc<Mutex<HashMap<String, Vec<Timestamp>>>>,
    responses: Arc<Mutex<HashMap<String, Vec<Timestamp>>>>,
) -> Response {
    if !headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("Bearer "))
    {
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .body(Body::empty())
            .unwrap();
    }
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let last_user = messages
        .iter()
        .rev()
        .find(|message| message["role"].as_str() == Some("user"));
    let prompt = last_user
        .map(|message| text_of(&message["content"]))
        .unwrap_or_default();
    let marker = prompt
        .split_once("CHAOS_RUN:")
        .map(|(_, marker)| marker.split_whitespace().next().unwrap_or_default())
        .filter(|marker| !marker.is_empty());
    // Queue gives every chaos round its own Run. Standing Work may still read
    // queued chaos Messages from history, but they are not its commands.
    let marker = marker.filter(|_| {
        !messages
            .iter()
            .any(|message| text_of(&message["content"]).contains("Standing Work instruction:"))
    });
    if let Some(marker) = marker {
        requests
            .lock()
            .unwrap()
            .entry(marker.to_owned())
            .or_default()
            .push(Timestamp::now());
    }
    let completed = marker.map_or(0, |marker| {
        messages
            .iter()
            .filter(|message| {
                message["role"].as_str() == Some("tool")
                    && message["tool_call_id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with(&format!("call-{marker}-")))
            })
            .count()
    });
    if marker.is_some() && completed > 0 && completed == hold_after.load(Ordering::SeqCst) {
        release.notified().await;
    }
    let chunks = if let Some(marker) = marker {
        if completed < 3 {
            let step = completed + 1;
            let command = format!("sleep 1; echo {marker}-step{step} >> steps.log");
            vec![json!({
                "id": "chatcmpl-chaos",
                "object": "chat.completion.chunk",
                "created": 0,
                "model": "smoke-model",
                "choices": [{
                    "index": 0,
                    "delta": {
                        "role": "assistant",
                        "tool_calls": [{
                            "index": 0,
                            "id": format!("call-{marker}-{step}"),
                            "type": "function",
                            "function": {
                                "name": "shell",
                                "arguments": serde_json::to_string(&json!({"command": command})).unwrap()
                            }
                        }]
                    },
                    "finish_reason": null
                }]
            })]
        } else {
            vec![json!({
                "id": "chatcmpl-chaos",
                "object": "chat.completion.chunk",
                "created": 0,
                "model": "smoke-model",
                "choices": [{
                    "index": 0,
                    "delta": {"role": "assistant", "content": "chaos complete"},
                    "finish_reason": null
                }]
            })]
        }
    } else {
        vec![json!({
            "id": "chatcmpl-chaos",
            "object": "chat.completion.chunk",
            "created": 0,
            "model": "smoke-model",
            "choices": [{
                "index": 0,
                "delta": {"role": "assistant", "content": "standing work complete"},
                "finish_reason": null
            }]
        })]
    };
    let finish = json!({
        "id": "chatcmpl-chaos",
        "object": "chat.completion.chunk",
        "created": 0,
        "model": "smoke-model",
        "choices": [{"index": 0, "delta": {}, "finish_reason": if marker.is_some() && completed < 3 { "tool_calls" } else { "stop" }}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    });
    let mut body = String::new();
    for chunk in chunks {
        body.push_str(&format!("data: {chunk}\n\n"));
    }
    body.push_str(&format!("data: {finish}\n\ndata: [DONE]\n\n"));
    if let Some(marker) = marker {
        responses
            .lock()
            .unwrap()
            .entry(marker.to_owned())
            .or_default()
            .push(Timestamp::now());
    }
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .body(Body::from(body))
        .unwrap()
}

fn text_of(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_owned();
    }
    content
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

#[derive(Default)]
struct SupervisorState {
    workers: Mutex<HashMap<String, (String, String)>>,
    created_at: Mutex<HashMap<String, Timestamp>>,
}

/// The mock Supervisor that captures the real Worker token from the Space.
pub struct SupervisorServer {
    addr: SocketAddr,
    state: Arc<SupervisorState>,
}

impl SupervisorServer {
    /// Starts the fixture on an ephemeral port.
    pub async fn start() -> Result<Self> {
        let state = Arc::new(SupervisorState::default());
        let app = Router::new()
            .route("/v1/workers", post(create_worker))
            .route("/v1/workers/{computer}/start", post(start_worker))
            .route("/v1/workers/{computer}/stop", post(stop_worker))
            .route(
                "/v1/workers/{computer}",
                axum::routing::delete(delete_worker),
            )
            .route("/v1/workers/{computer}/reset", get(reset_state))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { addr, state })
    }

    /// Returns the base URL the Space uses.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Returns the token and Workspace captured for one Computer.
    pub fn worker(&self, computer: &str) -> Option<(String, String)> {
        self.state.workers.lock().unwrap().get(computer).cloned()
    }

    /// Returns when the Supervisor token for one Computer was created.
    pub fn worker_created_at(&self, computer: &str) -> Option<Timestamp> {
        self.state.created_at.lock().unwrap().get(computer).copied()
    }
}

async fn create_worker(
    State(state): State<Arc<SupervisorState>>,
    axum::extract::Json(body): axum::extract::Json<Value>,
) -> StatusCode {
    let computer = body["computer"].as_str().unwrap_or_default();
    let token = body["token"].as_str().unwrap_or_default();
    let workspace = body["workspace"].as_str().unwrap_or_default();
    if !computer.is_empty() && !token.is_empty() {
        state.workers.lock().unwrap().insert(
            computer.to_owned(),
            (token.to_owned(), workspace.to_owned()),
        );
        state
            .created_at
            .lock()
            .unwrap()
            .insert(computer.to_owned(), Timestamp::now());
        return StatusCode::NO_CONTENT;
    }
    StatusCode::BAD_REQUEST
}

async fn start_worker(
    State(_state): State<Arc<SupervisorState>>,
    Path(_computer): Path<String>,
) -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn stop_worker(
    State(_state): State<Arc<SupervisorState>>,
    Path(_computer): Path<String>,
) -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn delete_worker(
    State(_state): State<Arc<SupervisorState>>,
    Path(_computer): Path<String>,
) -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn reset_state(
    State(_state): State<Arc<SupervisorState>>,
    Path(_computer): Path<String>,
) -> axum::Json<Value> {
    axum::Json(json!({"state": "none", "generation": 0}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn standing_work_ignores_a_stale_chaos_marker_and_hold() {
        let messages = json!([
            {
                "role": "system",
                "content": "Standing Work instruction:\nstanding work"
            },
            {"role": "user", "content": "CHAOS_RUN:r3"},
            {
                "role": "tool",
                "tool_call_id": "call-r3-1",
                "content": "previous step"
            }
        ]);
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer test".parse().unwrap());
        let requests = Arc::new(Mutex::new(HashMap::new()));
        let responses = Arc::new(Mutex::new(HashMap::new()));
        let response = tokio::time::timeout(
            Duration::from_millis(100),
            completion(
                headers,
                axum::extract::Json(messages),
                Arc::new(AtomicUsize::new(1)),
                Arc::new(Notify::new()),
                Arc::clone(&requests),
                Arc::clone(&responses),
            ),
        )
        .await
        .expect("Standing Work must not wait for the chaos hold");
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("standing work complete"));
        assert!(!body.contains("tool_calls"));
        assert!(!body.contains("r3-step1"));
        assert!(requests.lock().unwrap().is_empty());
        assert!(responses.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn standing_work_ignores_an_unseen_queued_chaos_marker() {
        let model = ModelServer::start().await.unwrap();
        model.hold_after_step(1);
        let client = reqwest::Client::new();
        let url = format!("{}/chat/completions", model.url);
        let first = client
            .post(&url)
            .bearer_auth("test")
            .json(&json!({
                "messages": [{"role": "user", "content": "CHAOS_RUN:r3"}]
            }))
            .send()
            .await
            .unwrap();
        assert!(first.text().await.unwrap().contains("r3-step1"));

        let response = tokio::time::timeout(
            Duration::from_millis(100),
            client
                .post(&url)
                .bearer_auth("test")
                .json(&json!({
                "messages": [
                    {
                        "role": "system",
                        "content": "Standing Work instruction:\nstanding work"
                    },
                        {"role": "user", "content": "CHAOS_RUN:r4"}
                    ]
                }))
                .send(),
        )
        .await
        .expect("Standing Work must not execute a queued chaos command")
        .unwrap();
        let body = response.text().await.unwrap();
        assert!(body.contains("standing work complete"));
        assert!(!body.contains("tool_calls"));
        assert!(!body.contains("r4-step1"));
    }
}
