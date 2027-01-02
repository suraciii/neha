//! Protocol-level scripted Model HTTP server for tests.
//!
//! Speaks OpenAI Chat Completions (`/v1/chat/completions`), OpenAI Responses
//! (`/v1/responses`), and Anthropic Messages (`/v1/messages`) on an ephemeral
//! loopback port, with scripted turns, step gates, and request recording.
//! Keeps zero Space or Bot-loop semantics.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse as _, Response};
use axum::routing::post;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

/// Holds a scripted Model turn until the test opens or drops its gate.
#[derive(Clone, Debug)]
pub struct Gate(Arc<watch::Sender<bool>>);

/// Server-side waiter paired with a [`Gate`].
///
/// Unblocks when [`Gate::open`] is called or when all [`Gate`] handles for
/// this waiter are dropped.
#[derive(Clone, Debug)]
pub struct GateWait(watch::Receiver<bool>);

impl Gate {
    /// Creates a closed gate.
    #[must_use]
    pub fn new() -> Self {
        let (sender, _) = watch::channel(false);
        Self(Arc::new(sender))
    }

    /// Creates a closed gate alongside its server-side [`GateWait`].
    #[must_use]
    pub fn pair() -> (Self, GateWait) {
        let (sender, receiver) = watch::channel(false);
        (Self(Arc::new(sender)), GateWait(receiver))
    }

    /// Creates a server-side [`GateWait`] without keeping the sender alive.
    #[must_use]
    pub fn waiter(&self) -> GateWait {
        GateWait(self.0.subscribe())
    }

    /// Opens the gate so waiting Model turns continue.
    pub fn open(&self) {
        self.0.send_replace(true);
    }

    /// Waits until [`Self::open`] is called.
    pub async fn wait(&self) {
        self.waiter().wait().await;
    }
}

impl GateWait {
    /// Waits until the paired [`Gate`] is opened or dropped.
    pub async fn wait(&mut self) {
        while !*self.0.borrow_and_update() {
            if self.0.changed().await.is_err() {
                break;
            }
        }
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

/// One HTTP request received by [`ScriptedModelServer`].
#[derive(Clone, Debug)]
pub struct RecordedRequest {
    /// Request path (for example `/v1/chat/completions`).
    pub path: String,
    /// HTTP request headers.
    pub headers: HeaderMap,
    /// Parsed JSON request body (or `Value::Null` if not valid JSON).
    pub body: Value,
}

impl RecordedRequest {
    /// Returns one header value as UTF-8, if present.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }
}

/// One tool call inside a Chat Completions scripted turn.
#[derive(Clone, Debug)]
pub struct ScriptedToolCall {
    /// Explicit call identifier; defaults to `call-{call_index}` or
    /// `call-{call_index}-{position}` when `None`.
    pub id: Option<String>,
    /// Tool name.
    pub name: String,
    /// Raw JSON arguments string.
    pub arguments: String,
}

impl ScriptedToolCall {
    /// Builds a tool call whose arguments are serialized from JSON.
    #[must_use]
    pub fn json(name: impl Into<String>, arguments: Value) -> Self {
        Self {
            id: None,
            name: name.into(),
            arguments: serde_json::to_string(&arguments).expect("serializable JSON arguments"),
        }
    }

    /// Builds a tool call with an explicit call id.
    #[must_use]
    pub fn with_id(id: impl Into<String>, name: impl Into<String>, arguments: Value) -> Self {
        Self {
            id: Some(id.into()),
            name: name.into(),
            arguments: serde_json::to_string(&arguments).expect("serializable JSON arguments"),
        }
    }

    /// Builds a tool call with raw (possibly invalid) JSON arguments text.
    #[must_use]
    pub fn raw(name: impl Into<String>, arguments: impl Into<String>) -> Self {
        Self {
            id: None,
            name: name.into(),
            arguments: arguments.into(),
        }
    }
}

/// One scripted Model HTTP reply.
#[derive(Clone)]
pub enum ScriptedReply {
    /// OpenAI Chat Completions text delta SSE reply.
    Text(String),
    /// OpenAI Chat Completions text delta + usage SSE reply.
    TextWithUsage {
        text: String,
        prompt: u64,
        completion: u64,
    },
    /// OpenAI Chat Completions text + usage SSE reply truncated without `[DONE]`.
    StreamEndedUsage {
        text: String,
        prompt: u64,
        completion: u64,
    },
    /// OpenAI Chat Completions tool call(s) (with optional text, usage, finish_reason).
    ToolCalls {
        calls: Vec<ScriptedToolCall>,
        text: Option<String>,
        usage: Option<(u64, u64)>,
        finish_reason: Option<String>,
    },
    /// OpenAI Chat Completions error object emitted inside a `data:` SSE frame.
    StreamError { code: String, message: String },
    /// Raw `text/event-stream` body (works for Chat Completions, Responses, and Anthropic).
    Sse(String),
    /// JSON HTTP response with an explicit status code.
    Json { status: StatusCode, body: Value },
    /// Raw HTTP response with an explicit status code, optional content type, and body.
    Raw {
        status: StatusCode,
        content_type: Option<String>,
        body: String,
    },
    /// Dynamically resolved reply evaluated when the turn is served (after any
    /// step gate opens).
    Dynamic(Arc<dyn Fn(usize) -> ScriptedReply + Send + Sync>),
}

impl std::fmt::Debug for ScriptedReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Text(text) => f.debug_tuple("Text").field(text).finish(),
            Self::TextWithUsage {
                text,
                prompt,
                completion,
            } => f
                .debug_struct("TextWithUsage")
                .field("text", text)
                .field("prompt", prompt)
                .field("completion", completion)
                .finish(),
            Self::StreamEndedUsage {
                text,
                prompt,
                completion,
            } => f
                .debug_struct("StreamEndedUsage")
                .field("text", text)
                .field("prompt", prompt)
                .field("completion", completion)
                .finish(),
            Self::ToolCalls {
                calls,
                text,
                usage,
                finish_reason,
            } => f
                .debug_struct("ToolCalls")
                .field("calls", calls)
                .field("text", text)
                .field("usage", usage)
                .field("finish_reason", finish_reason)
                .finish(),
            Self::StreamError { code, message } => f
                .debug_struct("StreamError")
                .field("code", code)
                .field("message", message)
                .finish(),
            Self::Sse(body) => f.debug_tuple("Sse").field(body).finish(),
            Self::Json { status, body } => f
                .debug_struct("Json")
                .field("status", status)
                .field("body", body)
                .finish(),
            Self::Raw {
                status,
                content_type,
                body,
            } => f
                .debug_struct("Raw")
                .field("status", status)
                .field("content_type", content_type)
                .field("body", body)
                .finish(),
            Self::Dynamic(_) => f.write_str("Dynamic(..)"),
        }
    }
}

impl ScriptedReply {
    /// Plain text Chat Completions reply.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    /// Text Chat Completions reply carrying token usage.
    #[must_use]
    pub fn text_with_usage(text: impl Into<String>, prompt: u64, completion: u64) -> Self {
        Self::TextWithUsage {
            text: text.into(),
            prompt,
            completion,
        }
    }

    /// Text + usage Chat Completions reply whose SSE stream ends without `[DONE]`.
    #[must_use]
    pub fn stream_ended_usage(text: impl Into<String>, prompt: u64, completion: u64) -> Self {
        Self::StreamEndedUsage {
            text: text.into(),
            prompt,
            completion,
        }
    }

    /// Single tool call Chat Completions reply.
    #[must_use]
    pub fn tool(name: impl Into<String>, arguments: Value) -> Self {
        Self::ToolCalls {
            calls: vec![ScriptedToolCall::json(name, arguments)],
            text: None,
            usage: None,
            finish_reason: None,
        }
    }

    /// Single tool call with usage.
    #[must_use]
    pub fn tool_with_usage(
        name: impl Into<String>,
        arguments: Value,
        prompt: u64,
        completion: u64,
    ) -> Self {
        Self::ToolCalls {
            calls: vec![ScriptedToolCall::json(name, arguments)],
            text: None,
            usage: Some((prompt, completion)),
            finish_reason: None,
        }
    }

    /// Single tool call with an explicit call id.
    #[must_use]
    pub fn tool_with_id(id: impl Into<String>, name: impl Into<String>, arguments: Value) -> Self {
        Self::ToolCalls {
            calls: vec![ScriptedToolCall::with_id(id, name, arguments)],
            text: None,
            usage: None,
            finish_reason: None,
        }
    }

    /// Multiple tool calls in one Chat Completions turn.
    #[must_use]
    pub fn tools(calls: Vec<(String, Value)>) -> Self {
        Self::ToolCalls {
            calls: calls
                .into_iter()
                .map(|(name, arguments)| ScriptedToolCall::json(name, arguments))
                .collect(),
            text: None,
            usage: None,
            finish_reason: None,
        }
    }

    /// Single tool call with raw JSON arguments text.
    #[must_use]
    pub fn raw_tool(name: impl Into<String>, arguments: impl Into<String>) -> Self {
        Self::ToolCalls {
            calls: vec![ScriptedToolCall::raw(name, arguments)],
            text: None,
            usage: None,
            finish_reason: None,
        }
    }

    /// Single tool call accompanied by visible text in the same delta.
    #[must_use]
    pub fn text_and_tool(
        name: impl Into<String>,
        arguments: Value,
        text: impl Into<String>,
    ) -> Self {
        Self::ToolCalls {
            calls: vec![ScriptedToolCall::json(name, arguments)],
            text: Some(text.into()),
            usage: None,
            finish_reason: None,
        }
    }

    /// Single tool call truncated with `finish_reason: "length"` and usage.
    #[must_use]
    pub fn truncated_tool(
        name: impl Into<String>,
        arguments: Value,
        prompt: u64,
        completion: u64,
    ) -> Self {
        Self::ToolCalls {
            calls: vec![ScriptedToolCall::json(name, arguments)],
            text: None,
            usage: Some((prompt, completion)),
            finish_reason: Some("length".to_owned()),
        }
    }

    /// HTTP `413 Payload Too Large` context-length refusal.
    #[must_use]
    pub fn too_large() -> Self {
        Self::Json {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            body: json!({"error": "context length exceeded"}),
        }
    }

    /// HTTP `400 Bad Request` with a raw JSON string body.
    #[must_use]
    pub fn bad_request(body: impl Into<String>) -> Self {
        Self::Raw {
            status: StatusCode::BAD_REQUEST,
            content_type: Some("application/json".to_owned()),
            body: body.into(),
        }
    }

    /// SSE `data:` error frame followed by `[DONE]`.
    #[must_use]
    pub fn stream_error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::StreamError {
            code: code.into(),
            message: message.into(),
        }
    }

    /// Raw `text/event-stream` reply.
    #[must_use]
    pub fn sse(body: impl Into<String>) -> Self {
        Self::Sse(body.into())
    }

    /// JSON reply with a custom HTTP status.
    #[must_use]
    pub fn json(status: StatusCode, body: Value) -> Self {
        Self::Json { status, body }
    }

    /// Plain-text HTTP status reply.
    #[must_use]
    pub fn status(status: StatusCode, body: impl Into<String>) -> Self {
        Self::Raw {
            status,
            content_type: None,
            body: body.into(),
        }
    }

    /// Dynamically resolves a reply at serving time (after any step gate opens).
    #[must_use]
    pub fn dynamic(resolver: impl Fn(usize) -> ScriptedReply + Send + Sync + 'static) -> Self {
        Self::Dynamic(Arc::new(resolver))
    }

    /// Renders this reply into an HTTP response for `call_index`.
    #[must_use]
    pub fn render(&self, call_index: usize) -> Response {
        match self {
            Self::Dynamic(resolver) => resolver(call_index).render(call_index),
            Self::Json { status, body } => Response::builder()
                .status(*status)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            Self::Raw {
                status,
                content_type,
                body,
            } => {
                let mut builder = Response::builder().status(*status);
                if let Some(content_type) = content_type {
                    builder = builder.header(CONTENT_TYPE, content_type.as_str());
                }
                builder.body(Body::from(body.clone())).unwrap()
            }
            Self::Sse(body) => event_stream(body.clone()),
            Self::StreamError { code, message } => {
                let error = json!({"error": {"code": code, "message": message}});
                event_stream(format!("data: {error}\n\ndata: [DONE]\n\n"))
            }
            Self::Text(text) => event_stream(chat_completions_text_sse(text)),
            Self::TextWithUsage {
                text,
                prompt,
                completion,
            } => event_stream(chat_completions_text_with_usage_sse(
                text,
                *prompt,
                *completion,
            )),
            Self::StreamEndedUsage {
                text,
                prompt,
                completion,
            } => {
                let chunk = json!({"choices": [{"delta": {"content": text}}]});
                let usage = json!({"choices": [], "usage": {
                    "prompt_tokens": prompt,
                    "completion_tokens": completion,
                }});
                event_stream(format!("data: {chunk}\n\ndata: {usage}\n\n"))
            }
            Self::ToolCalls {
                calls,
                text,
                usage,
                finish_reason,
            } => {
                let multiple = calls.len() > 1;
                let tool_calls: Vec<Value> = calls
                    .iter()
                    .enumerate()
                    .map(|(position, call)| {
                        let id = call.id.clone().unwrap_or_else(|| {
                            if multiple {
                                format!("call-{call_index}-{position}")
                            } else {
                                format!("call-{call_index}")
                            }
                        });
                        json!({
                            "index": position,
                            "id": id,
                            "type": "function",
                            "function": {
                                "name": call.name,
                                "arguments": call.arguments,
                            },
                        })
                    })
                    .collect();
                let mut delta = json!({"tool_calls": tool_calls});
                if let Some(text) = text {
                    delta["content"] = json!(text);
                }
                let mut choice = json!({"delta": delta});
                if let Some(finish_reason) = finish_reason {
                    choice["finish_reason"] = json!(finish_reason);
                }
                let chunk = json!({"choices": [choice]});
                let body = if let Some((prompt, completion)) = usage {
                    let usage_chunk = json!({"choices": [], "usage": {
                        "prompt_tokens": prompt,
                        "completion_tokens": completion,
                    }});
                    format!("data: {chunk}\n\ndata: {usage_chunk}\n\ndata: [DONE]\n\n")
                } else {
                    format!("data: {chunk}\n\ndata: [DONE]\n\n")
                };
                event_stream(body)
            }
        }
    }
}

/// One scripted turn, optionally held behind a [`GateWait`].
#[derive(Clone, Debug)]
pub struct ScriptedTurn {
    /// Reply served for this turn.
    pub reply: ScriptedReply,
    /// Optional gate waited on before reading and rendering `reply`.
    pub gate: Option<GateWait>,
}

impl ScriptedTurn {
    /// Creates an ungated turn.
    #[must_use]
    pub fn immediate(reply: ScriptedReply) -> Self {
        Self { reply, gate: None }
    }

    /// Creates a gated turn and returns both the turn and its [`Gate`].
    #[must_use]
    pub fn gated(reply: ScriptedReply) -> (Self, Gate) {
        let (gate, wait) = Gate::pair();
        (
            Self {
                reply,
                gate: Some(wait),
            },
            gate,
        )
    }

    /// Creates a turn attached to an existing [`GateWait`].
    #[must_use]
    pub fn with_gate(reply: ScriptedReply, gate: Option<GateWait>) -> Self {
        Self { reply, gate }
    }
}

impl From<ScriptedReply> for ScriptedTurn {
    fn from(reply: ScriptedReply) -> Self {
        Self::immediate(reply)
    }
}

/// Renders plain `data:` SSE frames without a trailing `[DONE]`.
#[must_use]
pub fn sse_data(events: &[Value]) -> String {
    let mut body = String::new();
    for event in events {
        body.push_str("data: ");
        body.push_str(&event.to_string());
        body.push_str("\n\n");
    }
    body
}

/// Renders plain `data:` SSE frames terminated by `data: [DONE]`.
#[must_use]
pub fn sse_data_done(events: &[Value]) -> String {
    let mut body = sse_data(events);
    body.push_str("data: [DONE]\n\n");
    body
}

/// Renders named `event:` + `data:` SSE frames (as Anthropic Messages sends).
#[must_use]
pub fn named_sse(events: &[(&str, Value)]) -> String {
    let mut body = String::new();
    for (name, event) in events {
        body.push_str("event: ");
        body.push_str(name);
        body.push_str("\ndata: ");
        body.push_str(&event.to_string());
        body.push_str("\n\n");
    }
    body
}

/// Wraps an SSE payload in a `200 OK` `text/event-stream` response.
#[must_use]
pub fn event_stream(body: impl Into<String>) -> Response {
    Response::builder()
        .header(CONTENT_TYPE, "text/event-stream")
        .body(Body::from(body.into()))
        .unwrap()
}

/// Builds a minimal OpenAI Chat Completions text SSE stream.
#[must_use]
pub fn chat_completions_text_sse(text: &str) -> String {
    sse_data_done(&[json!({"choices": [{"delta": {"content": text}}]})])
}

/// Builds an OpenAI Chat Completions text + usage SSE stream.
#[must_use]
pub fn chat_completions_text_with_usage_sse(text: &str, prompt: u64, completion: u64) -> String {
    sse_data_done(&[
        json!({"choices": [{"delta": {"content": text}}]}),
        json!({"choices": [], "usage": {
            "prompt_tokens": prompt,
            "completion_tokens": completion,
        }}),
    ])
}

/// Builds a minimal OpenAI Responses text SSE stream.
#[must_use]
pub fn responses_text_sse(text: &str) -> String {
    sse_data(&[
        json!({"type": "response.output_text.delta", "delta": text}),
        json!({
            "type": "response.completed",
            "response": {
                "status": "completed",
                "usage": {"input_tokens": 1, "output_tokens": 1},
            },
        }),
    ])
}

/// Builds a minimal Anthropic Messages text SSE stream.
#[must_use]
pub fn anthropic_text_sse(text: &str) -> String {
    named_sse(&[
        (
            "message_start",
            json!({"type": "message_start", "message": {
                "id": "msg_1",
                "type": "message",
                "role": "assistant",
                "content": [],
                "model": "test-model",
                "usage": {"input_tokens": 1},
            }}),
        ),
        (
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "text", "text": ""},
            }),
        ),
        (
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": text},
            }),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        (
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn"},
                "usage": {"output_tokens": 1},
            }),
        ),
        ("message_stop", json!({"type": "message_stop"})),
    ])
}

type LaneSelector = Arc<dyn Fn(&Value) -> usize + Send + Sync>;
type LaneResolver = Arc<dyn Fn(usize) -> Option<ScriptedTurn> + Send + Sync>;

enum LaneSource {
    Static(Arc<Mutex<Vec<ScriptedTurn>>>),
    Dynamic(LaneResolver),
}

struct LaneState {
    source: LaneSource,
    cursor: AtomicUsize,
}

#[derive(Clone)]
struct ServerState {
    lanes: Arc<Vec<LaneState>>,
    selector: Option<LaneSelector>,
    repeat_last: bool,
    total_requests: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    bodies: Arc<Mutex<Vec<Value>>>,
}

/// Builder for [`ScriptedModelServer`].
pub struct ScriptedModelServerBuilder {
    lanes: Vec<LaneSource>,
    selector: Option<LaneSelector>,
    repeat_last: bool,
}

impl ScriptedModelServerBuilder {
    fn set_primary_lane(&mut self, source: LaneSource) {
        if self.lanes.is_empty() {
            self.lanes.push(source);
        } else {
            self.lanes[0] = source;
        }
    }

    /// Replaces lane 0 with these scripted turns.
    #[must_use]
    pub fn turns(mut self, turns: Vec<ScriptedTurn>) -> Self {
        self.set_primary_lane(LaneSource::Static(Arc::new(Mutex::new(turns))));
        self
    }

    /// Replaces lane 0 with immediate scripted replies.
    #[must_use]
    pub fn replies(self, replies: Vec<ScriptedReply>) -> Self {
        self.turns(replies.into_iter().map(ScriptedTurn::immediate).collect())
    }

    /// Replaces lane 0 with a dynamic step resolver evaluated on each request.
    #[must_use]
    pub fn dynamic_lane(
        mut self,
        resolver: impl Fn(usize) -> Option<ScriptedTurn> + Send + Sync + 'static,
    ) -> Self {
        self.set_primary_lane(LaneSource::Dynamic(Arc::new(resolver)));
        self
    }

    /// Appends another independent reply lane (for example to separate
    /// concurrent request streams by a caller-defined predicate).
    #[must_use]
    pub fn add_lane(mut self, turns: Vec<ScriptedTurn>) -> Self {
        self.lanes
            .push(LaneSource::Static(Arc::new(Mutex::new(turns))));
        self
    }

    /// Appends a dynamic step-resolver lane.
    #[must_use]
    pub fn add_dynamic_lane(
        mut self,
        resolver: impl Fn(usize) -> Option<ScriptedTurn> + Send + Sync + 'static,
    ) -> Self {
        self.lanes.push(LaneSource::Dynamic(Arc::new(resolver)));
        self
    }

    /// Sets the classifier selecting which lane index serves each request body.
    #[must_use]
    pub fn lane_selector(
        mut self,
        selector: impl Fn(&Value) -> usize + Send + Sync + 'static,
    ) -> Self {
        self.selector = Some(Arc::new(selector));
        self
    }

    /// Controls whether exhausting a lane repeats its last turn (`true`,
    /// default) or answers with an empty SSE stream (`false`).
    #[must_use]
    pub fn repeat_last(mut self, repeat_last: bool) -> Self {
        self.repeat_last = repeat_last;
        self
    }

    /// Binds an ephemeral loopback listener and spawns the server task.
    pub async fn start(self) -> ScriptedModelServer {
        let lanes: Vec<LaneState> = if self.lanes.is_empty() {
            vec![LaneState {
                source: LaneSource::Static(Arc::new(Mutex::new(Vec::new()))),
                cursor: AtomicUsize::new(0),
            }]
        } else {
            self.lanes
                .into_iter()
                .map(|source| LaneState {
                    source,
                    cursor: AtomicUsize::new(0),
                })
                .collect()
        };
        let state = ServerState {
            lanes: Arc::new(lanes),
            selector: self.selector,
            repeat_last: self.repeat_last,
            total_requests: Arc::new(AtomicUsize::new(0)),
            requests: Arc::new(Mutex::new(Vec::new())),
            bodies: Arc::new(Mutex::new(Vec::new())),
        };
        let app = Router::new()
            .route("/v1/chat/completions", post(handle_chat_completions))
            .route("/v1/responses", post(handle_responses))
            .route("/v1/messages", post(handle_messages))
            .with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        ScriptedModelServer {
            base_url: format!("http://{addr}/v1"),
            state,
            task: Some(task),
        }
    }
}

async fn handle_chat_completions(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    dispatch(state, "/v1/chat/completions", headers, body).await
}

async fn handle_responses(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    dispatch(state, "/v1/responses", headers, body).await
}

async fn handle_messages(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    dispatch(state, "/v1/messages", headers, body).await
}

async fn dispatch(
    state: ServerState,
    path: &str,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&raw_body).unwrap_or(Value::Null);
    state.requests.lock().unwrap().push(RecordedRequest {
        path: path.to_owned(),
        headers,
        body: body.clone(),
    });
    state.bodies.lock().unwrap().push(body.clone());

    let call_index = state.total_requests.fetch_add(1, Ordering::SeqCst);
    let lane_index = state
        .selector
        .as_ref()
        .map_or(0, |selector| selector(&body))
        .min(state.lanes.len().saturating_sub(1));
    let lane = &state.lanes[lane_index];
    let step = lane.cursor.fetch_add(1, Ordering::SeqCst);

    let reply = match &lane.source {
        LaneSource::Static(turns) => {
            let (chosen, gate) = {
                let turns = turns.lock().unwrap();
                if turns.is_empty() {
                    return (StatusCode::INTERNAL_SERVER_ERROR, "unscripted provider")
                        .into_response();
                }
                if step >= turns.len() && !state.repeat_last {
                    return event_stream("");
                }
                let chosen = step.min(turns.len() - 1);
                (chosen, turns[chosen].gate.clone())
            };

            if let Some(mut gate) = gate {
                gate.wait().await;
            }

            // Re-read the reply after waiting on the gate so tests that rewrite a
            // gated turn before opening it see the updated reply.
            let turns = turns.lock().unwrap();
            turns[chosen].reply.clone()
        }
        LaneSource::Dynamic(resolver) => {
            let Some(turn) = resolver(step) else {
                return if state.repeat_last {
                    (StatusCode::INTERNAL_SERVER_ERROR, "unscripted provider").into_response()
                } else {
                    event_stream("")
                };
            };
            if let Some(mut gate) = turn.gate {
                gate.wait().await;
            }
            turn.reply
        }
    };
    reply.render(call_index)
}

/// Running protocol-level scripted Model server; aborts its task on drop.
pub struct ScriptedModelServer {
    base_url: String,
    state: ServerState,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl ScriptedModelServer {
    /// Starts a builder for custom lanes, gating, or queue exhaustion rules.
    #[must_use]
    pub fn builder() -> ScriptedModelServerBuilder {
        ScriptedModelServerBuilder {
            lanes: Vec::new(),
            selector: None,
            repeat_last: true,
        }
    }

    /// Starts a server serving immediate replies in order (repeating the last).
    pub async fn start(replies: Vec<ScriptedReply>) -> Self {
        Self::builder().replies(replies).start().await
    }

    /// Starts a server serving turns (which may carry gates) in order.
    pub async fn start_turns(turns: Vec<ScriptedTurn>) -> Self {
        Self::builder().turns(turns).start().await
    }

    /// Starts a server serving raw SSE bodies once each (empty stream once exhausted).
    pub async fn start_sse(sse_bodies: Vec<String>) -> Self {
        let replies = sse_bodies.into_iter().map(ScriptedReply::Sse).collect();
        Self::builder()
            .replies(replies)
            .repeat_last(false)
            .start()
            .await
    }

    /// Returns the `/v1` base URL for [`crate::ChatRequest::base_url`].
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Returns all recorded HTTP requests (path, headers, and JSON body).
    #[must_use]
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.state.requests.lock().unwrap().clone()
    }

    /// Returns a shared handle to the recorded requests log.
    #[must_use]
    pub fn requests_arc(&self) -> Arc<Mutex<Vec<RecordedRequest>>> {
        Arc::clone(&self.state.requests)
    }

    /// Returns all recorded JSON request bodies, in arrival order.
    #[must_use]
    pub fn bodies(&self) -> Vec<Value> {
        self.state.bodies.lock().unwrap().clone()
    }

    /// Returns a shared handle to the recorded JSON request bodies log.
    #[must_use]
    pub fn bodies_arc(&self) -> Arc<Mutex<Vec<Value>>> {
        Arc::clone(&self.state.bodies)
    }

    /// Returns how many requests the server has received across all lanes.
    #[must_use]
    pub fn request_count(&self) -> usize {
        self.state.total_requests.load(Ordering::SeqCst)
    }

    /// Replaces the reply of one turn on lane 0, preserving its gate.
    pub fn set_reply(&self, index: usize, reply: ScriptedReply) {
        self.set_lane_reply(0, index, reply);
    }

    /// Replaces the reply of one turn on `lane`, preserving its gate.
    ///
    /// # Panics
    ///
    /// Panics if `lane` is a dynamic resolver lane.
    pub fn set_lane_reply(&self, lane: usize, index: usize, reply: ScriptedReply) {
        let LaneSource::Static(turns) = &self.state.lanes[lane].source else {
            panic!("cannot call set_lane_reply on a dynamic lane");
        };
        turns.lock().unwrap()[index].reply = reply;
    }

    /// Returns the mutable turn vector for static `lane`.
    ///
    /// # Panics
    ///
    /// Panics if `lane` is a dynamic resolver lane.
    #[must_use]
    pub fn lane_turns(&self, lane: usize) -> Arc<Mutex<Vec<ScriptedTurn>>> {
        let LaneSource::Static(turns) = &self.state.lanes[lane].source else {
            panic!("cannot call lane_turns on a dynamic lane");
        };
        Arc::clone(turns)
    }

    /// Transfers ownership of the background server task out of this RAII handle.
    #[must_use]
    pub fn into_task(mut self) -> tokio::task::JoinHandle<()> {
        self.task.take().expect("server task already taken")
    }
}

impl Drop for ScriptedModelServer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ScriptedModelServer, ScriptedReply, ScriptedTurn, anthropic_text_sse, responses_text_sse,
    };
    use crate::{ChatMessage, ChatRequest, ChatRole, ModelClient, ProviderProtocol, ProviderScope};

    fn chat_request<'a>(base_url: &'a str, protocol: ProviderProtocol) -> ChatRequest<'a> {
        ChatRequest {
            base_url,
            api_key: "sk-test",
            model: "test-model",
            provider: "test-provider",
            vendor: None,
            provider_scope: ProviderScope::Space,
            messages: vec![ChatMessage::new(ChatRole::User, "hi")],
            tools: Vec::new(),
            max_output: Some(128),
            protocol,
            thinking: None,
            thinking_map: None,
            explicit_reasoning_effort: None,
            continuation: None,
            allow_empty: false,
            cache_key: None,
            disable_tools: false,
            native_web_search: None,
            static_system_bytes: None,
            on_text_delta: None,
            on_text_restart: None,
            on_rate_limit: None,
            on_first_stream_delta: None,
        }
    }

    #[tokio::test]
    async fn gate_open_before_wait_resolves_immediately() {
        let (gate, mut wait) = super::Gate::pair();
        gate.open();
        tokio::time::timeout(std::time::Duration::from_millis(200), wait.wait())
            .await
            .expect("opening a gate before any waiter subscribes must persist");
    }

    #[tokio::test]
    async fn gate_drop_unblocks_waiter_immediately() {
        let (gate, mut wait) = super::Gate::pair();
        drop(gate);
        tokio::time::timeout(std::time::Duration::from_millis(200), wait.wait())
            .await
            .expect("dropping the gate handle must unblock its waiter");
    }

    #[tokio::test]
    async fn serves_all_three_protocols_gates_turns_and_aborts_on_drop() {
        let (gated_turn, gate) = ScriptedTurn::gated(ScriptedReply::text("gated-initial"));
        let server = ScriptedModelServer::start_turns(vec![
            ScriptedTurn::immediate(ScriptedReply::sse(responses_text_sse("from-responses"))),
            ScriptedTurn::immediate(ScriptedReply::sse(anthropic_text_sse("from-anthropic"))),
            gated_turn,
        ])
        .await;
        let client = ModelClient::fast_retry().unwrap();

        let r1 = client
            .chat(chat_request(
                server.base_url(),
                ProviderProtocol::OpenAiResponses,
            ))
            .await
            .unwrap();
        assert_eq!(r1.text, "from-responses");

        let r2 = client
            .chat(chat_request(
                server.base_url(),
                ProviderProtocol::AnthropicMessages,
            ))
            .await
            .unwrap();
        assert_eq!(r2.text, "from-anthropic");

        let base = server.base_url().to_owned();
        let in_flight = tokio::spawn(async move {
            let client = ModelClient::fast_retry().unwrap();
            client
                .chat(chat_request(&base, ProviderProtocol::ChatCompletions))
                .await
                .unwrap()
        });
        while server.request_count() < 3 {
            tokio::task::yield_now().await;
        }
        server.set_reply(2, ScriptedReply::text("rewritten-after-gate"));
        gate.open();
        let r3 = in_flight.await.unwrap();
        assert_eq!(r3.text, "rewritten-after-gate");

        let recorded = server.requests();
        assert_eq!(recorded.len(), 3);
        assert_eq!(recorded[0].path, "/v1/responses");
        assert_eq!(recorded[1].path, "/v1/messages");
        assert_eq!(recorded[2].path, "/v1/chat/completions");
        assert_eq!(recorded[1].header("x-api-key"), Some("sk-test"));
        assert_eq!(recorded[2].header("authorization"), Some("Bearer sk-test"));
    }
}
