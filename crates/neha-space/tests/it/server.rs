//! The Space server's integration tests: real servers, real records, real sockets.
//!
//! These were the `#[cfg(test)] mod tests` of `src/server.rs`; the pure unit
//! tests of private helpers stayed there. Everything a test needs from inside
//! the module comes from `neha_space::test_support::server`.

mod access;
mod accounts;
mod approval_records;
mod approvals;
mod attention;
mod auto_review;
mod auxiliary;
mod billing;
mod board;
mod bot_pull;
mod bots;
mod command_replay;
mod compaction;
mod computers;
mod conversations;
mod delivery;
mod email;
mod export;
mod files;
mod history;
mod lifecycle;
mod mcp;
mod mcp_apps;
mod mcp_auth;
mod mcp_refresh;
mod memory;
mod operations;
mod packages;
mod page;
mod pairing;
mod planning;
mod primary_bot;
mod providers;
mod question_expiry;
mod run_lifecycle;
mod run_limits;
mod runs;
#[cfg(unix)]
mod s7;
mod screen_control;
mod screen_input;
mod screen_local;
mod screen_resolution;
mod screen_tools;
mod screen_viewing;
mod skills;
mod space_management;
mod ssh_runs;
mod standing_work;
mod startup;
mod subagents;
mod subscriptions;
mod tools;
mod vault;
mod voice;
mod workers;

use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use neha::surface::{ClientFrame, PROTOCOL_VERSION, ServerFrame};
use serde_json::json;
use sqlx::Connection as _;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use neha_blob::blobs::test_s3;
use neha_record_sql::store::{AppendRequest, ContinuationWrite, Store};
use neha_space::config::S3Storage;
use neha_space::home::Home;
use neha_space::secrets::Secrets;
use neha_space::test_support::server::{CatchUpError, catch_up};
use neha_space::{
    Running, ServerError, SpaceServer, start, start_with_ui, start_with_ui_public,
    start_with_worker_config,
};

use crate::next_frame;

/// One process-wide loopback HTTP client for test helpers.
///
/// Using an empty root cert store skips loading and parsing `/etc/ssl/certs`
/// (~150 root CAs) on Linux while still failing closed on any HTTPS request.
pub(crate) fn http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        reqwest::Client::builder()
            .tls_certs_only(std::iter::empty())
            .build()
            .expect("loopback HTTP client")
    });
    &CLIENT
}

pub(crate) async fn running() -> (tempfile::TempDir, Running, String) {
    let dir = tempfile::tempdir().unwrap();
    let home = test_home(dir.path());
    let running = crate::start(home, 0).await.unwrap();
    (dir, running, String::new())
}

/// Starts a fresh Space whose `config.toml` is written first.
async fn running_with_config(config: &str) -> (tempfile::TempDir, Running, String) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), config).unwrap();
    let running = crate::start(test_home(dir.path()), 0).await.unwrap();
    (dir, running, String::new())
}

/// Returns the `config.toml` that points a Space at one S3 test prefix.
fn s3_config(storage: &S3Storage) -> String {
    format!(
        "[storage]\nbackend = \"s3\"\nbucket = \"{}\"\nregion = \"{}\"\n\
             prefix = \"{}\"\nendpoint = \"{}\"\n",
        storage.bucket, storage.region, storage.prefix, storage.endpoint
    )
}

pub(crate) async fn join(
    running: &Running,
    invite: &str,
    name: &str,
    password: &str,
) -> serde_json::Value {
    let _ = (invite, password);
    neha_space::test_support::server::sign_in(running, name).await
}

use neha::error::ErrorCode;
use neha::file::MAX_FILE_BYTES;
use neha::id::Id;
use neha::record::{Author, ComputerSharing, EventDraft, EventKind, InFlightMode};
use neha::seq::Seq;
use neha::surface::{
    BotComputer, BotCreate, BotUpdate, CommandCall, ComputerCreate, ComputerUpdate, MessageSend,
    ModelDeclaration, ModelOverrideField, ModelOverrides, ModelSet, ModelSpec, ProviderAdd,
    ProviderConnect, ProviderPreview, ProviderProtocol, ProviderTest, ProviderUpdate, Thinking,
    ThinkingApi, ThinkingLevel, ThinkingLevelInput, ThinkingOption, VaultSet, VaultUpdate,
};
use neha::vault::{VaultBots, VaultKind};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn fake_provider() -> (String, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;

    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello from fake\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{}}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3}}\n\n",
        "data: [DONE]\n\n",
    );
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |_request: axum::body::Bytes| async move {
            Response::builder()
                .header(CONTENT_TYPE, "text/event-stream")
                .body(Body::from(body))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}/v1"), task)
}

/// Holds a scripted reply until the test opens its gate.
#[derive(Debug, Clone)]
struct Gate(std::sync::Arc<tokio::sync::watch::Sender<bool>>);

impl Gate {
    fn open(&self) {
        let _ = self.0.send(true);
    }
}

async fn wait_for_gate(mut gate: tokio::sync::watch::Receiver<bool>) {
    loop {
        if *gate.borrow_and_update() {
            break;
        }
        if gate.changed().await.is_err() {
            break;
        }
    }
}

#[derive(Clone)]
enum ScriptedReply {
    Text(String),
    Hold {
        text: String,
    },
    /// A tool call the Provider sends only once the test opens the gate.
    HoldTool {
        name: String,
        arguments: Value,
    },
    /// A refusal inside a data frame the Provider sends once the test opens
    /// the gate.
    HoldStreamError {
        code: String,
        message: String,
    },
    /// Tool calls the Provider sends only once the test opens the gate.
    HoldTools(Vec<(String, Value)>),
    Tool {
        name: String,
        arguments: Value,
    },
    ToolWithUsage {
        name: String,
        arguments: Value,
        prompt: u64,
        completion: u64,
    },
    ToolWithId {
        id: String,
        name: String,
        arguments: Value,
    },
    Tools(Vec<(String, Value)>),
    RawTool {
        name: String,
        arguments: String,
    },
    TruncatedTool {
        name: String,
        arguments: Value,
    },
    TruncatedToolWithUsage {
        name: String,
        arguments: Value,
        prompt: u64,
        completion: u64,
    },
    StreamEndedUsage {
        text: String,
    },
    TextWithUsage {
        text: String,
        prompt: u64,
        completion: u64,
    },
    /// The Provider refuses the request as larger than its context.
    TooLarge,
    /// The Provider rejects the request as malformed, with this body.
    BadRequest(String),
    /// The Provider reports this error inside a plain data frame.
    StreamError {
        code: String,
        message: String,
    },
}

/// Whether one scripted reply calls an Automation tool.
fn reply_calls_automation_tool(reply: &ScriptedReply) -> bool {
    let is_automation = neha_loop::tools::is_automation;
    match reply {
        ScriptedReply::Tool { name, .. }
        | ScriptedReply::ToolWithUsage { name, .. }
        | ScriptedReply::ToolWithId { name, .. }
        | ScriptedReply::HoldTool { name, .. }
        | ScriptedReply::RawTool { name, .. }
        | ScriptedReply::TruncatedTool { name, .. }
        | ScriptedReply::TruncatedToolWithUsage { name, .. } => is_automation(name),
        ScriptedReply::Tools(calls) | ScriptedReply::HoldTools(calls) => {
            calls.iter().any(|(name, _)| is_automation(name))
        }
        _ => false,
    }
}

/// Inserts the loader step that loads the Automation tools before each
/// scripted Automation call.
///
/// An ordinary conversation opens without the `automation_*` tools and loads
/// them through `load_tools`. A fresh Run after another Run needs its own
/// load, so the step sits before each Automation call, as its own Model turn:
/// a reply's calls are all checked against the offer it started with.
fn with_automation_loader_step(script: Vec<ScriptedReply>) -> Vec<ScriptedReply> {
    let names = neha_loop::tools::AUTOMATION_NAMES;
    let mut loaded = Vec::with_capacity(script.len() + 1);
    for reply in script {
        if reply_calls_automation_tool(&reply) {
            loaded.push(tools(&[("load_tools", json!({"tools": names}))]));
        }
        loaded.push(reply);
    }
    loaded
}

/// A scripted Provider whose replies run in order; a `Hold` reply waits
/// for the test to open the returned gate, so a test can keep a run in
/// flight without sleeping.
async fn gated_provider(
    script: Vec<ScriptedReply>,
) -> (
    String,
    tokio::task::JoinHandle<()>,
    Vec<Gate>,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
) {
    let (base, task, gates, recorded, _script) = gated_provider_with_script(script).await;

    (base, task, gates, recorded)
}

fn build_script_gates(
    script: &[ScriptedReply],
) -> (Vec<Gate>, Vec<Option<tokio::sync::watch::Receiver<bool>>>) {
    let mut gates = Vec::new();
    let mut waits = Vec::new();
    for reply in script {
        if matches!(
            reply,
            ScriptedReply::Hold { .. }
                | ScriptedReply::HoldTool { .. }
                | ScriptedReply::HoldStreamError { .. }
                | ScriptedReply::HoldTools(_)
        ) {
            let (sender, receiver) = tokio::sync::watch::channel(false);
            gates.push(Gate(std::sync::Arc::new(sender)));
            waits.push(Some(receiver));
        } else {
            waits.push(None);
        }
    }
    (gates, waits)
}

async fn render_scripted_reply(
    reply: ScriptedReply,
    index: usize,
    wait: Option<tokio::sync::watch::Receiver<bool>>,
) -> axum::response::Response {
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;

    let body = match reply {
        ScriptedReply::TooLarge => {
            return Response::builder()
                .status(axum::http::StatusCode::PAYLOAD_TOO_LARGE)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from("{\"error\":\"context length exceeded\"}"))
                .unwrap();
        }
        ScriptedReply::BadRequest(body) => {
            return Response::builder()
                .status(axum::http::StatusCode::BAD_REQUEST)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap();
        }
        ScriptedReply::StreamError { code, message } => {
            let error = json!({"error": {"code": code, "message": message}});
            format!("data: {error}\n\ndata: [DONE]\n\n")
        }
        ScriptedReply::Text(text) => {
            let chunk = json!({"choices":[{"delta":{"content":text}}]});
            format!("data: {chunk}\n\ndata: [DONE]\n\n")
        }
        ScriptedReply::Hold { text } => {
            let gate = wait.expect("a Hold reply has a gate");
            wait_for_gate(gate).await;
            let chunk = json!({"choices":[{"delta":{"content":text}}]});
            format!("data: {chunk}\n\ndata: [DONE]\n\n")
        }
        ScriptedReply::HoldStreamError { code, message } => {
            let gate = wait.expect("a Hold reply has a gate");
            wait_for_gate(gate).await;
            let error = json!({"error": {"code": code, "message": message}});
            format!("data: {error}\n\ndata: [DONE]\n\n")
        }
        ScriptedReply::HoldTool { name, arguments } => {
            let gate = wait.expect("a Hold reply has a gate");
            wait_for_gate(gate).await;
            let chunk = json!({"choices":[{"delta":{"tool_calls":[{
                "index": 0,
                "id": format!("call-{index}"),
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": serde_json::to_string(&arguments).unwrap(),
                }
            }]}}]});
            format!("data: {chunk}\n\ndata: [DONE]\n\n")
        }
        ScriptedReply::HoldTools(calls) => {
            let gate = wait.expect("a Hold reply has a gate");
            wait_for_gate(gate).await;
            let tool_calls: Vec<Value> = calls
                .iter()
                .enumerate()
                .map(|(position, (name, arguments))| {
                    json!({
                        "index": position,
                        "id": format!("call-{index}-{position}"),
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": serde_json::to_string(arguments).unwrap(),
                        }
                    })
                })
                .collect();
            let chunk = json!({"choices":[{"delta":{"tool_calls": tool_calls}}]});
            format!("data: {chunk}\n\ndata: [DONE]\n\n")
        }
        ScriptedReply::Tool { name, arguments } => {
            let chunk = json!({"choices":[{"delta":{"tool_calls":[{
                "index": 0,
                "id": format!("call-{index}"),
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": serde_json::to_string(&arguments).unwrap(),
                }
            }]}}]});
            format!("data: {chunk}\n\ndata: [DONE]\n\n")
        }
        ScriptedReply::ToolWithUsage {
            name,
            arguments,
            prompt,
            completion,
        } => {
            let chunk = json!({"choices":[{"delta":{"tool_calls":[{
                "index": 0,
                "id": format!("call-{index}"),
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": serde_json::to_string(&arguments).unwrap(),
                }
            }]}}]});
            let usage = json!({"choices":[],"usage":{
                "prompt_tokens": prompt,
                "completion_tokens": completion
            }});
            format!("data: {chunk}\n\ndata: {usage}\n\ndata: [DONE]\n\n")
        }
        ScriptedReply::ToolWithId {
            id,
            name,
            arguments,
        } => {
            let chunk = json!({"choices":[{"delta":{"tool_calls":[{
                "index": 0,
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": serde_json::to_string(&arguments).unwrap(),
                }
            }]}}]});
            format!("data: {chunk}\n\ndata: [DONE]\n\n")
        }
        ScriptedReply::Tools(calls) => {
            let tool_calls: Vec<Value> = calls
                .iter()
                .enumerate()
                .map(|(position, (name, arguments))| {
                    json!({
                        "index": position,
                        "id": format!("call-{index}-{position}"),
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": serde_json::to_string(arguments).unwrap(),
                        }
                    })
                })
                .collect();
            let chunk = json!({"choices":[{"delta":{"tool_calls": tool_calls}}]});
            format!("data: {chunk}\n\ndata: [DONE]\n\n")
        }
        ScriptedReply::RawTool { name, arguments } => {
            let chunk = json!({"choices":[{"delta":{"tool_calls":[{
                "index": 0,
                "id": format!("call-{index}"),
                "type": "function",
                "function": {"name": name, "arguments": arguments},
            }]}}]});
            format!("data: {chunk}\n\ndata: [DONE]\n\n")
        }
        ScriptedReply::TruncatedToolWithUsage {
            name,
            arguments,
            prompt,
            completion,
        } => {
            let chunk = json!({"choices":[{
                "delta": {"tool_calls":[{
                    "index": 0,
                    "id": format!("call-{index}"),
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": serde_json::to_string(&arguments).unwrap(),
                    },
                }]},
                "finish_reason": "length",
            }]});
            let usage = json!({"choices":[],"usage":{
                "prompt_tokens": prompt,
                "completion_tokens": completion,
            }});
            format!("data: {chunk}\n\ndata: {usage}\n\ndata: [DONE]\n\n")
        }
        ScriptedReply::StreamEndedUsage { text } => {
            let chunk = json!({"choices":[{"delta":{"content":text}}]});
            let usage = json!({"choices":[],"usage":{
                "prompt_tokens": 40,
                "completion_tokens": 12,
            }});
            format!("data: {chunk}\n\ndata: {usage}\n\n")
        }
        ScriptedReply::TextWithUsage {
            text,
            prompt,
            completion,
        } => {
            let chunk = json!({"choices":[{"delta":{"content":text}}]});
            let usage = json!({"choices":[],"usage":{
                "prompt_tokens": prompt,
                "completion_tokens": completion,
            }});
            format!("data: {chunk}\n\ndata: {usage}\n\ndata: [DONE]\n\n")
        }
        ScriptedReply::TruncatedTool { name, arguments } => {
            let chunk = json!({"choices":[{
                "delta": {"tool_calls":[{
                    "index": 0,
                    "id": format!("call-{index}"),
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": serde_json::to_string(&arguments).unwrap(),
                    },
                }]},
                "finish_reason": "length",
            }]});
            let usage = json!({"choices":[],"usage":{
                "prompt_tokens": 40,
                "completion_tokens": 12,
            }});
            format!("data: {chunk}\n\ndata: {usage}\n\ndata: [DONE]\n\n")
        }
    };
    Response::builder()
        .header(CONTENT_TYPE, "text/event-stream")
        .body(Body::from(body))
        .unwrap()
}

fn is_subagent_request(body: &Value) -> bool {
    body.get("messages")
        .and_then(Value::as_array)
        .and_then(|messages| messages.first())
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .is_some_and(|content| content.contains("You work in the background for the parent Bot."))
}

/// A scripted Provider that keeps parent and Subagent replies on independent
/// queues, so concurrent child turns can never steal a parent's gate or reply.
async fn subagent_gated_provider(
    parent_script: Vec<ScriptedReply>,
    child_script: Vec<ScriptedReply>,
) -> (
    String,
    tokio::task::JoinHandle<()>,
    Vec<Gate>,
    Vec<Gate>,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
) {
    let (base, task, parent_gates, child_gates, recorded, _parent_script) =
        subagent_gated_provider_with_script(parent_script, child_script).await;
    (base, task, parent_gates, child_gates, recorded)
}

/// Like [`subagent_gated_provider`], also exposing the mutable parent script
/// for tests that fill in a spawned Subagent id after the first turn.
async fn subagent_gated_provider_with_script(
    parent_script: Vec<ScriptedReply>,
    child_script: Vec<ScriptedReply>,
) -> (
    String,
    tokio::task::JoinHandle<()>,
    Vec<Gate>,
    Vec<Gate>,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    std::sync::Arc<std::sync::Mutex<Vec<ScriptedReply>>>,
) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Json;
    use axum::Router;
    use axum::routing::post;

    // Only a main Run may load the Automation group; a Subagent's script is
    // never given a loader step.
    let parent_script = with_automation_loader_step(parent_script);
    let (parent_gates, parent_waits) = build_script_gates(&parent_script);
    let (child_gates, child_waits) = build_script_gates(&child_script);
    let parent_waits = Arc::new(parent_waits);
    let child_waits = Arc::new(child_waits);
    let parent_script = Arc::new(std::sync::Mutex::new(parent_script));
    let returned_parent_script = Arc::clone(&parent_script);
    let child_script = Arc::new(std::sync::Mutex::new(child_script));
    let parent_requests = Arc::new(AtomicUsize::new(0));
    let child_requests = Arc::new(AtomicUsize::new(0));
    let total_requests = Arc::new(AtomicUsize::new(0));
    let recorded = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&recorded);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let parent_script = Arc::clone(&parent_script);
            let child_script = Arc::clone(&child_script);
            let parent_waits = Arc::clone(&parent_waits);
            let child_waits = Arc::clone(&child_waits);
            let parent_requests = Arc::clone(&parent_requests);
            let child_requests = Arc::clone(&child_requests);
            let total_requests = Arc::clone(&total_requests);
            let seen = Arc::clone(&seen);
            async move {
                let subagent = is_subagent_request(&body);
                seen.lock().unwrap().push(body);
                let call_index = total_requests.fetch_add(1, Ordering::SeqCst);
                let (reply, wait) = if subagent {
                    let index = child_requests.fetch_add(1, Ordering::SeqCst);
                    let guard = child_script.lock().unwrap();
                    let chosen = index.min(guard.len().saturating_sub(1));
                    (
                        guard.get(chosen).cloned().expect("a child scripted reply"),
                        child_waits.get(chosen).cloned().flatten(),
                    )
                } else {
                    let index = parent_requests.fetch_add(1, Ordering::SeqCst);
                    let guard = parent_script.lock().unwrap();
                    let chosen = index.min(guard.len().saturating_sub(1));
                    (
                        guard.get(chosen).cloned().expect("a parent scripted reply"),
                        parent_waits.get(chosen).cloned().flatten(),
                    )
                };
                render_scripted_reply(reply, call_index, wait).await
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (
        format!("http://{addr}/v1"),
        task,
        parent_gates,
        child_gates,
        recorded,
        returned_parent_script,
    )
}

/// A scripted Provider that also hands back its reply script.
///
/// A test that learns an identifier from a tool result rewrites a later
/// `HoldTool` reply before opening its gate.
async fn gated_provider_with_script(
    script: Vec<ScriptedReply>,
) -> (
    String,
    tokio::task::JoinHandle<()>,
    Vec<Gate>,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    std::sync::Arc<std::sync::Mutex<Vec<ScriptedReply>>>,
) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Json;
    use axum::Router;
    use axum::routing::post;

    let script = with_automation_loader_step(script);
    let (gates, waits) = build_script_gates(&script);
    let waits = Arc::new(waits);
    let script = Arc::new(std::sync::Mutex::new(script));
    let returned_script = Arc::clone(&script);
    let requests = Arc::new(AtomicUsize::new(0));
    let recorded = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&recorded);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let script = Arc::clone(&script);
            let requests = Arc::clone(&requests);
            let waits = Arc::clone(&waits);
            let seen = Arc::clone(&seen);
            async move {
                seen.lock().unwrap().push(body);
                let index = requests.fetch_add(1, Ordering::SeqCst);
                let chosen = index.min(script.lock().unwrap().len().saturating_sub(1));
                let reply = script
                    .lock()
                    .unwrap()
                    .get(chosen)
                    .cloned()
                    .expect("a scripted reply");
                render_scripted_reply(reply, index, waits.get(chosen).cloned().flatten()).await
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (
        format!("http://{addr}/v1"),
        task,
        gates,
        recorded,
        returned_script,
    )
}

async fn scripted_provider(script: Vec<ScriptedReply>) -> (String, tokio::task::JoinHandle<()>) {
    let (base, task, _gates, _recorded) = gated_provider(script).await;

    (base, task)
}

fn hold(text: &str) -> ScriptedReply {
    ScriptedReply::Hold {
        text: text.to_owned(),
    }
}

/// A tool call the scripted Provider sends when the test opens its gate.
fn hold_tool(name: &str, arguments: Value) -> ScriptedReply {
    ScriptedReply::HoldTool {
        name: name.to_owned(),
        arguments,
    }
}

/// A refused request the scripted Provider answers when the test opens its
/// gate.
fn hold_stream_error(code: &str, message: &str) -> ScriptedReply {
    ScriptedReply::HoldStreamError {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

/// Tool calls the scripted Provider sends when the test opens its gate.
fn hold_tools(calls: &[(&str, Value)]) -> ScriptedReply {
    ScriptedReply::HoldTools(
        calls
            .iter()
            .map(|(name, arguments)| ((*name).to_owned(), arguments.clone()))
            .collect(),
    )
}

fn tool(name: &str, arguments: Value) -> ScriptedReply {
    ScriptedReply::Tool {
        name: name.to_owned(),
        arguments,
    }
}

/// A `screen_act` call that runs one action without a trailing picture.
fn act(action: Value) -> Value {
    json!({"actions": [action], "observe": false})
}

fn text(text: &str) -> ScriptedReply {
    ScriptedReply::Text(text.to_owned())
}

fn tools(calls: &[(&str, Value)]) -> ScriptedReply {
    ScriptedReply::Tools(
        calls
            .iter()
            .map(|(name, arguments)| ((*name).to_owned(), arguments.clone()))
            .collect(),
    )
}

fn tool_with_id(id: &str, name: &str, arguments: Value) -> ScriptedReply {
    ScriptedReply::ToolWithId {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments,
    }
}

fn raw_tool(name: &str, arguments: String) -> ScriptedReply {
    ScriptedReply::RawTool {
        name: name.to_owned(),
        arguments,
    }
}

fn truncated_tool(name: &str, arguments: Value) -> ScriptedReply {
    ScriptedReply::TruncatedTool {
        name: name.to_owned(),
        arguments,
    }
}

/// Renders one SSE event carrying JSON data.
fn sse(event: &str, data: Value) -> String {
    format!("event: {event}\ndata: {data}\n\n")
}

/// The script and the requests one [`protocol_provider`] serves.
#[derive(Clone, Default)]
struct ProtocolProvider {
    /// The raw SSE replies, in order.
    replies: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
    /// Every JSON request body, in order.
    recorded: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
}

impl ProtocolProvider {
    /// Returns the next scripted SSE reply.
    fn next_reply(&self) -> String {
        self.replies.lock().unwrap().pop_front().unwrap_or_default()
    }
}

async fn protocol_reply(
    axum::extract::State(provider): axum::extract::State<ProtocolProvider>,
    axum::Json(body): axum::Json<Value>,
) -> axum::response::Response {
    provider.recorded.lock().unwrap().push(body);
    axum::response::Response::builder()
        .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
        .body(axum::body::Body::from(provider.next_reply()))
        .unwrap()
}

/// A scripted Provider speaking one wire protocol, and the requests it saw.
///
/// Every call pops the next raw SSE reply, so a test drives one run step
/// per reply without sleeping or reaching the network.
async fn protocol_provider(
    protocol: ProviderProtocol,
    replies: Vec<String>,
) -> (
    String,
    tokio::task::JoinHandle<()>,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
) {
    use axum::Router;
    use axum::routing::post;

    let route = match protocol {
        ProviderProtocol::ChatCompletions => "/v1/chat/completions",
        ProviderProtocol::OpenAiResponses => "/v1/responses",
        ProviderProtocol::AnthropicMessages => "/v1/messages",
    };
    let provider = ProtocolProvider {
        replies: std::sync::Arc::new(std::sync::Mutex::new(replies.into())),
        recorded: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
    };
    let recorded = std::sync::Arc::clone(&provider.recorded);
    let app = Router::new()
        .route(route, post(protocol_reply))
        .with_state(provider);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}/v1"), task, recorded)
}

type GatedReply = (String, Option<Gate>);
type GatedReplies = std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<GatedReply>>>;

/// A scripted protocol Provider where each reply may wait on its gate.
#[derive(Clone, Default)]
struct GatedProtocolProvider {
    replies: GatedReplies,
    recorded: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
}

async fn gated_protocol_reply(
    axum::extract::State(provider): axum::extract::State<GatedProtocolProvider>,
    axum::Json(body): axum::Json<Value>,
) -> axum::response::Response {
    provider.recorded.lock().unwrap().push(body);
    let (body, gate) = provider
        .replies
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or_default();
    if let Some(gate) = gate {
        let mut receiver = gate.0.subscribe();
        wait_for_gate(receiver.clone()).await;
        let _ = receiver.borrow_and_update();
    }
    axum::response::Response::builder()
        .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
        .body(axum::body::Body::from(body))
        .unwrap()
}

async fn gated_protocol_provider(
    protocol: ProviderProtocol,
    replies: Vec<(String, Option<Gate>)>,
) -> (
    String,
    tokio::task::JoinHandle<()>,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
) {
    use axum::Router;
    use axum::routing::post;

    let route = match protocol {
        ProviderProtocol::ChatCompletions => "/v1/chat/completions",
        ProviderProtocol::OpenAiResponses => "/v1/responses",
        ProviderProtocol::AnthropicMessages => "/v1/messages",
    };
    let provider = GatedProtocolProvider {
        replies: std::sync::Arc::new(std::sync::Mutex::new(replies.into())),
        recorded: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
    };
    let recorded = std::sync::Arc::clone(&provider.recorded);
    let app = Router::new()
        .route(route, post(gated_protocol_reply))
        .with_state(provider);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}/v1"), task, recorded)
}

pub(crate) async fn open_socket(running: &Running, token: &str) -> Socket {
    open_socket_with(running, token, &[neha::surface::MESSAGE_FILES_CAPABILITY]).await
}

/// Opens an authenticated socket without greeting the Space, as a client that
/// connected and then stalled does.
async fn open_silent_socket(running: &Running, token: &str) -> Socket {
    let mut request = format!("ws://{}/api/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    socket
}

async fn open_socket_with(running: &Running, token: &str, capabilities: &[&str]) -> Socket {
    let mut request = format!("ws://{}/api/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: capabilities
                    .iter()
                    .map(|capability| (*capability).to_owned())
                    .collect(),
                time_zone: None,
                release: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let _hello = next_frame(&mut socket, None).await;
    socket
}

async fn try_command(
    socket: &mut Socket,
    id: Id,
    command: CommandCall,
) -> Result<(Option<Seq>, Value), (ErrorCode, String)> {
    let is_send = matches!(command, CommandCall::MessageSend(_));
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command { id, command })
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
    let mut committed = None;
    loop {
        match next_frame(socket, None).await {
            ServerFrame::Accepted { .. } => {}
            ServerFrame::Committed { seq, .. } => committed = Some(seq),
            ServerFrame::Confirmed { result, .. } => {
                return Ok((committed, if is_send { send_view(&result) } else { result }));
            }
            ServerFrame::Error { code, message, .. } => return Err((code, message)),
            ServerFrame::Heartbeat { .. }
            | ServerFrame::Event { .. }
            | ServerFrame::Snapshot { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

async fn command(socket: &mut Socket, id: Id, command: CommandCall) -> Value {
    match try_command(socket, id, command).await {
        Ok((_, value)) => value,
        Err((code, message)) => panic!("command failed: {code:?}: {message}"),
    }
}

/// Sends a command and keeps the event frames that arrive before its answer.
///
/// The server broadcasts a command's events from a task of its own, so a frame
/// can reach the socket on either side of the command's answer. A test that
/// reads events only after the answer loses the ones delivered first: they were
/// consumed while waiting for `Confirmed`. This variant returns them instead,
/// so a test can assert on the events whichever side of the answer they were
/// delivered.
/// Sends a command and returns the raw wire result, before the test helpers
/// project it into the pre-receipt shape.
async fn command_wire(socket: &mut Socket, id: Id, command: CommandCall) -> Value {
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command { id, command })
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
    loop {
        match next_frame(socket, None).await {
            ServerFrame::Accepted { .. }
            | ServerFrame::Committed { .. }
            | ServerFrame::Heartbeat { .. }
            | ServerFrame::Event { .. }
            | ServerFrame::Snapshot { .. } => {}
            ServerFrame::Confirmed { result, .. } => return result,
            ServerFrame::Error { code, message, .. } => {
                panic!("command failed: {code:?}: {message}")
            }
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

async fn command_with_events(
    socket: &mut Socket,
    id: Id,
    command: CommandCall,
) -> (Value, Vec<neha::record::Event>) {
    let is_send = matches!(command, CommandCall::MessageSend(_));
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command { id, command })
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
    let mut events = Vec::new();
    loop {
        match next_frame(socket, None).await {
            ServerFrame::Accepted { .. } => {}
            ServerFrame::Committed { .. } => {}
            ServerFrame::Confirmed { result, .. } => {
                return (if is_send { send_view(&result) } else { result }, events);
            }
            ServerFrame::Error { code, message, .. } => {
                panic!("command failed: {code:?}: {message}")
            }
            ServerFrame::Event { event } => events.push(event),
            ServerFrame::Snapshot { .. } | ServerFrame::Heartbeat { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

fn provider_add(base_url: String) -> CommandCall {
    CommandCall::ProviderAdd(ProviderAdd {
        name: None,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        declarations: Vec::new(),
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url,
        api_key: "sk-test".to_owned(),
        models: vec![ModelSpec {
            name: "test-model".to_owned(),
            context_limit: 128_000,
            max_output: 8_192,
            reads_images: false,
            thinks: false,

            tools: true,
            thinking: None,
            thinking_levels: Vec::new(),
        }],
        default_model: Some("test-model".to_owned()),
        thinking: None,

        vendor: None,
        discover: false,
        personal: false,
    })
}

/// The `ProviderAdd` that connects one Model that reads images.
fn provider_add_images(base_url: String) -> CommandCall {
    CommandCall::ProviderAdd(ProviderAdd {
        name: None,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        declarations: Vec::new(),
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url,
        api_key: "sk-test".to_owned(),
        models: vec![ModelSpec {
            name: "test-model".to_owned(),
            context_limit: 128_000,
            max_output: 8_192,
            reads_images: true,
            thinks: false,
            tools: true,
            thinking_levels: Vec::new(),
            thinking: None,
        }],
        default_model: Some("test-model".to_owned()),
        thinking: None,
        vendor: None,
        discover: false,
        personal: false,
    })
}

/// The `ProviderAdd` that connects a Model that reads images and one that
/// does not, defaulting to the reading one.
fn provider_add_reading_and_text(base_url: String) -> CommandCall {
    let model = |name: &str, reads_images: bool| ModelSpec {
        name: name.to_owned(),
        context_limit: 128_000,
        max_output: 8_192,
        reads_images,
        thinks: false,
        tools: true,
        thinking_levels: Vec::new(),
        thinking: None,
    };
    CommandCall::ProviderAdd(ProviderAdd {
        name: None,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        declarations: Vec::new(),
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url,
        api_key: "sk-test".to_owned(),
        models: vec![model("reading", true), model("text-only", false)],
        default_model: Some("reading".to_owned()),
        thinking: None,
        vendor: None,
        discover: false,
        personal: false,
    })
}

/// The `ProviderAdd` that connects two Models, defaulting to the first.
fn provider_add_two(base_url: String) -> CommandCall {
    let model = |name: &str| ModelSpec {
        name: name.to_owned(),
        context_limit: 128_000,
        max_output: 8_192,
        reads_images: false,
        thinks: false,
        tools: true,
        thinking: None,
        thinking_levels: Vec::new(),
    };
    CommandCall::ProviderAdd(ProviderAdd {
        name: None,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        declarations: Vec::new(),
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url,
        api_key: "sk-test".to_owned(),
        models: vec![model("alpha"), model("beta")],
        default_model: Some("alpha".to_owned()),
        thinking: None,
        vendor: None,
        discover: false,
        personal: false,
    })
}

/// The `ProviderAdd` that connects one Model over the given protocol.
fn provider_add_on(
    base_url: String,
    protocol: ProviderProtocol,
    thinks: bool,
    thinking: Option<ThinkingLevel>,
) -> CommandCall {
    CommandCall::ProviderAdd(ProviderAdd {
        name: None,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        declarations: Vec::new(),
        metadata_vendor: None,
        protocol,
        base_url,
        api_key: "sk-test".to_owned(),
        models: vec![ModelSpec {
            name: "test-model".to_owned(),
            context_limit: 128_000,
            max_output: 8_192,
            reads_images: false,
            thinks,

            tools: true,
            thinking: None,
            thinking_levels: Vec::new(),
        }],
        default_model: Some("test-model".to_owned()),
        thinking,

        vendor: None,
        discover: false,
        personal: false,
    })
}

async fn admin(running: &Running, invite: &str) -> (Socket, String) {
    let session = join(running, invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let socket = open_socket(running, &token).await;

    (socket, token)
}

/// Returns the session a joined test client signed in with.
async fn signed_in_session(running: &Running, token: &str) -> Id {
    neha_space::test_support::server::authenticated(running, token)
        .await
        .session
        .id
}

/// Signs a CLI-shaped client in and returns the session response.
async fn login_client(running: &Running, name: &str, kind: &str, label: &str) -> serde_json::Value {
    let _ = (kind, label);
    neha_space::test_support::server::sign_in(running, name).await
}

/// Adds an account with its recorded User, as an invitation join does, and
/// returns the account's token.
///
/// The integration tests need more than one account; the product makes the
/// second one by joining an invitation, so the fixture writes both the account
/// and the `neha.user.joined` event the join would write.
/// A session a test passes when it calls the command layer directly.
fn test_session() -> neha_space::identity::Session {
    neha_space::identity::Session {
        id: Id::new(),
        kind: "test".to_owned(),
        name: "test".to_owned(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
    }
}

async fn add_joined_account(running: &Running, name: &str) -> String {
    add_joined_member(running, name).await.1
}

/// Adds an account with its recorded User and returns its identifier and
/// token, as an invitation join does.
async fn add_joined_member(running: &Running, name: &str) -> (Id, String) {
    let session = neha_space::test_support::server::sign_in(running, name).await;
    let id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let token = session["token"].as_str().unwrap().to_owned();
    (id, token)
}

/// Seeds the account a prebuilt record names, so the Space can serve it.
///
/// Fixtures that start a Space on a record they wrote themselves need the
/// account row too; the start-up repair refuses a record without it.
async fn seed_account(home: &Home, id: Id, name: &str) {
    let identity = neha_space::identity::Identity::open(home).await.unwrap();
    let pool = neha_space::test_support::identity::pool(&identity);
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at, role) \
         VALUES (?, ?, '', 0, 0, 'member')",
    )
    .bind(id.to_string())
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO account_identities (account_id, issuer, subject, created_at) \
         VALUES (?, 'neha-host', ?, 0)",
    )
    .bind(id.to_string())
    .bind(format!("test:{id}"))
    .execute(pool)
    .await
    .unwrap();
}

async fn admin_socket(running: &Running, invite: &str) -> Socket {
    admin(running, invite).await.0
}

async fn raw_socket(running: &Running, token: &str) -> Socket {
    let mut request = format!("ws://{}/api/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    socket
}

async fn raw_http(addr: std::net::SocketAddr, request: &str) -> String {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

async fn recording_provider() -> (
    String,
    tokio::task::JoinHandle<()>,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
) {
    use std::sync::Arc;
    use std::sync::Mutex;

    use axum::Json;
    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;

    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello from fake\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{}}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3}}\n\n",
        "data: [DONE]\n\n",
    );
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(request): Json<Value>| {
            let recorded = Arc::clone(&recorded);
            async move {
                recorded.lock().unwrap().push(request);
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(body))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}/v1"), task, seen)
}

fn provider_base(base_url: String) -> CommandCall {
    provider_add(base_url)
}

async fn failing_provider() -> (String, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::routing::post;

    let app = Router::new().route(
        "/v1/chat/completions",
        post(|_request: axum::body::Bytes| async { (axum::http::StatusCode::UNAUTHORIZED, "no") }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}/v1"), task)
}

async fn huge_provider() -> (String, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;

    let content = "x".repeat(neha::surface::MAX_FRAME_BYTES + 1024);
    let body = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{content}\"}}}}]}}\n\n\
             data: [DONE]\n\n"
    );
    let app = Router::new().route(
        "/v1/chat/completions",
        // Drain the full request body before closing the connection; leaving
        // unread request bytes in the loopback receive buffer causes Linux to
        // emit TCP RST on close and abort the client's 1 MiB SSE read.
        post(move |_request: axum::body::Bytes| {
            let body = body.clone();
            async move {
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(body))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}/v1"), task)
}

async fn tool_bot(socket: &mut Socket, base: String) -> (Id, Id, Id) {
    tool_bot_on(socket, base, ProviderProtocol::ChatCompletions, false, None).await
}

/// Creates a Hosted Bot on its own Space Computer and returns it with its
/// Chat.
async fn hosted_bot(socket: &mut Socket) -> (Id, Id, Id) {
    let bot = command(
        socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot_id: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let computer: Id = serde_json::from_value(bot["computer"]["id"].clone()).unwrap();

    (bot_id, chat, computer)
}

/// Creates a Bot on a fresh paired Computer and connects its device, so a test
/// can take the Computer offline and let work queue without the pump starting
/// it. Returns the Chat, the Computer, the machine token, and the device.
async fn paired_queued_bot(
    socket: &mut Socket,
    running: &Running,
    machine: String,
    base_url: String,
) -> (Id, Id, String, Socket) {
    command(socket, Id::new(), provider_add(base_url)).await;
    let (computer, machine) = paired_computer_with_token(socket, running, &machine).await;
    let created = command(socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let device = connect_computer(running, &machine, computer).await;
    wait_online(socket, computer).await;

    (chat, computer, machine, device)
}

/// Takes a paired Computer offline so its Bot's pump queues work.
async fn take_offline(socket: &mut Socket, mut device: Socket, computer: Id) {
    device.close(None).await.unwrap();
    wait_offline(socket, computer).await;
}

/// Connects a Provider speaking `protocol` and creates the Hosted Bot the
/// tool tests run.
async fn tool_bot_on(
    socket: &mut Socket,
    base: String,
    protocol: ProviderProtocol,
    thinks: bool,
    thinking: Option<ThinkingLevel>,
) -> (Id, Id, Id) {
    command(
        socket,
        Id::new(),
        provider_add_on(base, protocol, thinks, thinking),
    )
    .await;
    hosted_bot(socket).await
}

/// Connects a Provider whose Model reads images and creates the Hosted Bot
/// the screen tests run.
async fn reading_tool_bot(socket: &mut Socket, base: String) -> (Id, Id, Id) {
    command(socket, Id::new(), provider_add_images(base)).await;
    hosted_bot(socket).await
}

/// Sends a Message and returns the command's queued run.
async fn submit(socket: &mut Socket, chat: Id, text: &str, file: Option<Id>) -> Value {
    submit_mode(socket, chat, text, file, None).await
}

/// Sends a Message with an optional one-shot in-flight mode.
async fn submit_mode(
    socket: &mut Socket,
    chat: Id,
    text: &str,
    file: Option<Id>,
    in_flight_mode: Option<InFlightMode>,
) -> Value {
    command(
        socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: text.to_owned(),
            file,
            files: Vec::new(),

            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await
}

/// The pre-receipt view of a Message result, for tests that predate it.
///
/// The wire result is the `targets` receipt; these tests read the old single
/// Run and Group fields, so keep both projections in one place until they are
/// rewritten.
fn send_view(result: &Value) -> Value {
    let Some(targets) = result["targets"].as_array() else {
        return result.clone();
    };
    let first = targets.first();
    let runs = targets
        .iter()
        .map(|target| {
            json!({
                "bot": target["bot"],
                "run": target["run"],
                "position": target["position"].as_u64().unwrap_or(1),
            })
        })
        .collect::<Vec<_>>();
    let mut view = json!({
        "message": result["message"],
        "sender": result["sender"],
        "status": first.and_then(|target| target["kind"].as_str()).unwrap_or("sent"),
        "runs": runs,
        "settled": true,
    });
    if let Some(first) = first {
        view["run"] = first["run"].clone();
        if let Some(position) = first["position"].as_u64() {
            view["position"] = json!(position);
        }
        if let Some(cwd) = first["cwd"].as_str() {
            view["cwd"] = json!(cwd);
        }
        if matches!(first["kind"].as_str(), Some("answered" | "expired")) {
            view["question"] = first["question"].clone();
        }
    }
    view
}

/// Sends a Message that names the directory the run works in.
async fn submit_in(socket: &mut Socket, chat: Id, text: &str, cwd: &str) -> Value {
    command(
        socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),

            cwd: Some(cwd.to_owned()),
            cwd_writable: Some(true),
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await
}

fn run_of(result: &Value) -> Id {
    if let Some(run) = result["run"].as_str() {
        return run.parse().expect("a run identifier");
    }
    serde_json::from_value(result["targets"][0]["run"].clone()).expect("a run identifier")
}

/// Waits for the next test signal that matches, bounded by `deadline`.
///
/// A lagged broadcast is a wake-up: the caller re-reads its view, which is
/// enough after events were dropped.
async fn wait_for_test_signal<T: Clone>(
    receiver: &mut tokio::sync::broadcast::Receiver<T>,
    deadline: tokio::time::Instant,
    matches: impl Fn(&T) -> bool,
    failure: &str,
) {
    loop {
        match tokio::time::timeout_at(deadline, receiver.recv()).await {
            Ok(Ok(signal)) if matches(&signal) => return,
            Ok(Ok(_)) => {}
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => return,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => panic!("{failure}"),
            Err(_) => panic!("{failure}"),
        }
    }
}

/// The hang guard for an event-driven wait.
///
/// A loaded nextest run can schedule a settlement well past five seconds; the
/// wait itself wakes on the event, so this only bounds a genuinely lost one.
fn wait_deadline() -> tokio::time::Instant {
    tokio::time::Instant::now() + Duration::from_secs(30)
}

/// Waits until a run is in a status and returns its view.
async fn wait_status(socket: &mut Socket, run: Id, status: &str) -> Value {
    let mut events = neha_space::test_support::server::subscribe_test_events();
    let deadline = wait_deadline();
    loop {
        let shown = show_run(socket, run).await;
        if shown["status"] == status {
            return shown;
        }
        wait_for_test_signal(
            &mut events,
            deadline,
            |event: &neha::record::Event| event.data["run"] == json!(run),
            &format!(
                "run {run} never became {status} (last status: {})",
                shown["status"]
            ),
        )
        .await;
    }
}

/// Waits until a run ends and returns its view.
async fn wait_run(socket: &mut Socket, run: Id) -> Value {
    let mut events = neha_space::test_support::server::subscribe_test_events();
    let deadline = wait_deadline();
    loop {
        let shown = show_run(socket, run).await;
        if matches!(shown["status"].as_str(), Some("succeeded" | "failed")) {
            return shown;
        }
        wait_for_test_signal(
            &mut events,
            deadline,
            |event: &neha::record::Event| {
                event.kind == neha::record::EventKind::RunFinished
                    && event.data["run"] == json!(run)
            },
            &format!("run {run} did not finish"),
        )
        .await;
    }
}

/// Waits for the run a command queued and returns the result a client used
/// to receive when a command ran its run before confirming.
async fn finish(socket: &mut Socket, chat: Id, queued: Value) -> Value {
    let run = run_of(&queued);
    let shown = wait_run(socket, run).await;
    let messages = command(
        socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    let reply = shown["reply"].clone();
    let text = messages
        .as_array()
        .and_then(|messages| {
            messages
                .iter()
                .find(|message| message["id"] == reply)
                .map(|message| message["text"].clone())
        })
        .unwrap_or(Value::Null);
    json!({
        "run": run,
        "message": shown["message"],
        "status": shown["status"],
        "reply": shown["reply"],
        "text": text,
        "usage": shown["usage"],
    })
}

/// Allows the first Local use of a run that waits in a Chat.
///
/// A Local Computer asks before its first action for a Bot and acting
/// User; tests that exercise the action itself answer that ask first.
async fn allow_first_use(socket: &mut Socket, chat: Id) -> Id {
    let mut events = neha_space::test_support::server::subscribe_test_events();
    let deadline = wait_deadline();
    loop {
        let approvals = command(
            socket,
            Id::new(),
            CommandCall::ApprovalList { chat: Some(chat) },
        )
        .await;
        if let Some(first) = approvals.as_array().and_then(|list| list.first()) {
            let approval: Id = serde_json::from_value(first["approval"].clone()).unwrap();
            command(
                socket,
                Id::new(),
                CommandCall::ApprovalDecide {
                    approval,
                    allow: true,
                    lasting: false,
                    outgoing_draft: None,
                },
            )
            .await;

            return approval;
        }
        wait_for_test_signal(
            &mut events,
            deadline,
            |event: &neha::record::Event| {
                event.kind == neha::record::EventKind::ApprovalRequested
                    && event.data["chat"] == json!(chat)
            },
            "the run never asked for its first Local use",
        )
        .await;
    }
}

async fn send(socket: &mut Socket, chat: Id, text: &str) -> Value {
    let queued = submit(socket, chat, text, None).await;
    finish(socket, chat, queued).await
}

/// Sends a Message and expects its Run to fail with `reason` in the Bot's
/// reply.
async fn failed_send(socket: &mut Socket, chat: Id, text: &str, reason: &str) {
    let result = send(socket, chat, text).await;
    assert_eq!(result["status"], "failed");
    let messages = command(
        socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    let reply = messages.as_array().unwrap().last().unwrap()["text"]
        .as_str()
        .unwrap();
    assert!(reply.contains(reason), "{reply}");
}

async fn send_file(socket: &mut Socket, chat: Id, file: Id) -> Value {
    let queued = submit(socket, chat, "", Some(file)).await;
    finish(socket, chat, queued).await
}

async fn show_run(socket: &mut Socket, run: Id) -> Value {
    command(socket, Id::new(), CommandCall::RunShow { run }).await
}

/// Returns the ChatList snapshot of one Chat.
async fn chat_view(socket: &mut Socket, chat: Id) -> Value {
    let chats = command(socket, Id::new(), CommandCall::ChatList).await;
    chats
        .as_array()
        .and_then(|views| views.iter().find(|view| view["id"] == json!(chat)))
        .cloned()
        .unwrap_or_else(|| panic!("ChatList has no Chat {chat}"))
}

/// Reads the record of a stopped Space.
async fn record(root: &std::path::Path) -> Vec<neha::record::Event> {
    let store = Store::open(&Home::open(root).unwrap()).await.unwrap();
    let events = store.events_from(Seq::ZERO, 10_000).await.unwrap().events;
    store.close().await.unwrap();

    events
}

/// Returns the cursor of the one event of a kind that names a run.
fn event_seq(events: &[neha::record::Event], kind: EventKind, run: Id) -> Seq {
    events
        .iter()
        .find(|event| event.kind == kind && event.data["run"] == json!(run))
        .unwrap_or_else(|| panic!("no {kind:?} event of run {run}"))
        .seq
}

/// The first OpenAI Responses reply: a reasoning item and a `write_file` call.
fn responses_write_file_reply() -> String {
    let arguments = r#"{"path":"note.txt","content":"hello"}"#;
    [
        sse(
            "response.output_item.added",
            json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "call_1",
                    "name": "write_file",
                    "arguments": "",
                },
            }),
        ),
        sse(
            "response.function_call_arguments.delta",
            json!({
                "type": "response.function_call_arguments.delta",
                "item_id": "fc_1",
                "output_index": 0,
                "delta": arguments,
            }),
        ),
        sse(
            "response.output_item.done",
            json!({
                "type": "response.output_item.done",
                "output_index": 0,
                "item": {
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "call_1",
                    "name": "write_file",
                    "arguments": arguments,
                },
            }),
        ),
        sse(
            "response.completed",
            json!({
                "type": "response.completed",
                "response": {
                    "id": "resp_1",
                    "status": "completed",
                    "output": [
                        {"type": "reasoning", "id": "rs_1", "summary": []},
                        {
                            "type": "function_call",
                            "id": "fc_1",
                            "call_id": "call_1",
                            "name": "write_file",
                            "arguments": arguments,
                        },
                    ],
                    "usage": {
                        "input_tokens": 120,
                        "output_tokens": 30,
                        "input_tokens_details": {
                            "cached_tokens": 20,
                            "cache_write_tokens": 5,
                        },
                        "output_tokens_details": {"reasoning_tokens": 10},
                    },
                },
            }),
        ),
    ]
    .concat()
}

/// The first OpenAI Responses reply with a whitespace tool-call id: a
/// reasoning item and a `remember` call. Its native state pairs the raw id, so
/// a normalized turn must not reuse it.
fn responses_blank_call_id_reply() -> String {
    let arguments = r#"{"kind":"note","scope":"owner","text":"A"}"#;
    [
        sse(
            "response.output_item.added",
            json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {"type": "reasoning", "id": "rs_blank", "summary": []},
            }),
        ),
        sse(
            "response.output_item.added",
            json!({
                "type": "response.output_item.added",
                "output_index": 1,
                "item": {
                    "type": "function_call",
                    "id": "fc_blank",
                    "call_id": "   ",
                    "name": "remember",
                    "arguments": "",
                },
            }),
        ),
        sse(
            "response.function_call_arguments.delta",
            json!({
                "type": "response.function_call_arguments.delta",
                "item_id": "fc_blank",
                "output_index": 1,
                "delta": arguments,
            }),
        ),
        sse(
            "response.output_item.done",
            json!({
                "type": "response.output_item.done",
                "output_index": 1,
                "item": {
                    "type": "function_call",
                    "id": "fc_blank",
                    "call_id": "   ",
                    "name": "remember",
                    "arguments": arguments,
                },
            }),
        ),
        sse(
            "response.completed",
            json!({
                "type": "response.completed",
                "response": {
                    "id": "resp_blank",
                    "status": "completed",
                    "output": [
                        {"type": "reasoning", "id": "rs_blank", "summary": []},
                        {
                            "type": "function_call",
                            "id": "fc_blank",
                            "call_id": "   ",
                            "name": "remember",
                            "arguments": arguments,
                        },
                    ],
                    "usage": {
                        "input_tokens": 10,
                        "output_tokens": 5,
                    },
                },
            }),
        ),
    ]
    .concat()
}

/// The second OpenAI Responses reply: the final text.
fn responses_text_reply() -> String {
    let message = json!({
        "type": "message",
        "id": "msg_1",
        "role": "assistant",
        "status": "completed",
        "content": [{"type": "output_text", "text": "done"}],
    });
    [
        sse(
            "response.output_text.delta",
            json!({
                "type": "response.output_text.delta",
                "item_id": "msg_1",
                "output_index": 0,
                "delta": "done",
            }),
        ),
        sse(
            "response.output_item.done",
            json!({
                "type": "response.output_item.done",
                "output_index": 0,
                "item": message,
            }),
        ),
        sse(
            "response.completed",
            json!({
                "type": "response.completed",
                "response": {
                    "id": "resp_2",
                    "status": "completed",
                    "output": [message],
                    "usage": {"input_tokens": 150, "output_tokens": 12},
                },
            }),
        ),
    ]
    .concat()
}

/// The first Anthropic Messages reply: thinking, then a `write_file` call.
fn anthropic_write_file_reply() -> String {
    let arguments = r#"{"path":"note.txt","content":"hello"}"#;
    [
        sse(
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": "msg_1",
                    "type": "message",
                    "role": "assistant",
                    "content": [],
                    "model": "test-model",
                    "usage": {
                        "input_tokens": 100,
                        "cache_read_input_tokens": 10,
                        "cache_creation_input_tokens": 5,
                        "output_tokens": 1,
                    },
                },
            }),
        ),
        sse(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "thinking", "thinking": ""},
            }),
        ),
        sse(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "thinking_delta", "thinking": "I should write the note."},
            }),
        ),
        sse(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "signature_delta", "signature": "sig-abc"},
            }),
        ),
        sse(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        sse(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 1,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_1",
                    "name": "write_file",
                    "input": {},
                },
            }),
        ),
        sse(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 1,
                "delta": {"type": "input_json_delta", "partial_json": arguments},
            }),
        ),
        sse(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 1}),
        ),
        sse(
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": {"stop_reason": "tool_use"},
                "usage": {
                    "output_tokens": 20,
                    "output_tokens_details": {"thinking_tokens": 6},
                },
            }),
        ),
        sse("message_stop", json!({"type": "message_stop"})),
    ]
    .concat()
}

/// The second Anthropic Messages reply: the final text.
fn anthropic_text_reply() -> String {
    [
        sse(
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": "msg_2",
                    "type": "message",
                    "role": "assistant",
                    "content": [],
                    "model": "test-model",
                    "usage": {
                        "input_tokens": 140,
                        "cache_read_input_tokens": 30,
                        "cache_creation_input_tokens": 3,
                        "output_tokens": 1,
                    },
                },
            }),
        ),
        sse(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "text", "text": ""},
            }),
        ),
        sse(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": "done"},
            }),
        ),
        sse(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        sse(
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn"},
                "usage": {
                    "output_tokens": 12,
                    "output_tokens_details": {"thinking_tokens": 2},
                },
            }),
        ),
        sse("message_stop", json!({"type": "message_stop"})),
    ]
    .concat()
}

/// A Chat Completions reply with one text part.
fn chat_text_reply(text: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}}}}]}}\n\ndata: [DONE]\n\n")
}

/// A provider with two Models: one plain and one that thinks.
/// The `ProviderAdd` that connects one Model with the given limits.
fn provider_add_limits(base_url: String, context_limit: u32, max_output: u32) -> CommandCall {
    CommandCall::ProviderAdd(ProviderAdd {
        name: None,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        declarations: Vec::new(),
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url,
        api_key: "sk-test".to_owned(),
        models: vec![ModelSpec {
            name: "test-model".to_owned(),
            context_limit,
            max_output,
            reads_images: false,
            thinks: false,
            tools: true,
            thinking: None,
            thinking_levels: Vec::new(),
        }],
        default_model: Some("test-model".to_owned()),
        thinking: None,
        vendor: None,
        discover: false,
        personal: false,
    })
}

fn provider_add_models(base_url: String, models: Vec<ModelSpec>) -> CommandCall {
    CommandCall::ProviderAdd(ProviderAdd {
        name: None,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        declarations: Vec::new(),
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url,
        api_key: "sk-test".to_owned(),
        models,
        default_model: Some("fast".to_owned()),
        thinking: None,
        vendor: None,
        discover: false,
        personal: false,
    })
}

fn model_spec(name: &str, thinks: bool, tools: bool, levels: Vec<ThinkingLevel>) -> ModelSpec {
    ModelSpec {
        name: name.to_owned(),
        context_limit: 128_000,
        max_output: 8_192,
        reads_images: false,
        thinks,
        tools,
        thinking: None,
        thinking_levels: levels,
    }
}

/// Serves one small models.dev catalog with an ETag.
async fn fake_catalog() -> (String, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::http::StatusCode;
    use axum::http::header::{CONTENT_TYPE, ETAG, IF_NONE_MATCH};
    use axum::response::{IntoResponse, Response};
    use axum::routing::get;

    let body = json!({
        "fake": {
            "id": "fake",
            "name": "Fake",
            "npm": "@ai-sdk/openai-compatible",
            "api": "http://127.0.0.1:9/v1",
            "env": ["FAKE_KEY"],
            "models": {
                "fake-tool": {
                    "id": "fake-tool",
                    "name": "Fake Tool",
                    "reasoning": true,
                    "reasoning_options": [{"type": "effort", "values": ["low", "high"]}],
                    "tool_call": true,
                    "attachment": false,
                    "limit": {"context": 1000, "output": 100},
                    "release_date": "2026-01-01",
                },
                "fake-plain": {
                    "id": "fake-plain",
                    "name": "Fake Plain",
                    "tool_call": false,
                    "attachment": false,
                    "limit": {"context": 1000, "output": 100},
                },
            },
        },
        "unsupported": {
            "id": "unsupported",
            "name": "Unsupported",
            "npm": "@ai-sdk/google",
            "models": {
                "other": {
                    "id": "other",
                    "name": "Other",
                    "tool_call": true,
                    "limit": {"context": 1000, "output": 100},
                },
            },
        },
    })
    .to_string();
    let app = Router::new().route(
        "/api.json",
        get(move |headers: axum::http::HeaderMap| {
            let body = body.clone();
            async move {
                let if_none_match = headers
                    .get(IF_NONE_MATCH)
                    .and_then(|value| value.to_str().ok());
                if if_none_match == Some("\"v1\"") {
                    return StatusCode::NOT_MODIFIED.into_response();
                }
                Response::builder()
                    .header(CONTENT_TYPE, "application/json")
                    .header(ETAG, "\"v1\"")
                    .body(axum::body::Body::from(body))
                    .unwrap()
                    .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}/api.json"), task)
}

/// Serves a one-Provider catalog whose Model a test can change between
/// refreshes; every response gets a fresh ETag.
async fn mutable_catalog(
    initial: Value,
) -> (
    String,
    std::sync::Arc<std::sync::Mutex<Value>>,
    tokio::task::JoinHandle<()>,
) {
    use axum::Router;
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::routing::get;

    let current = std::sync::Arc::new(std::sync::Mutex::new(initial));
    let etags = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = {
        let current = std::sync::Arc::clone(&current);
        let etags = std::sync::Arc::clone(&etags);
        Router::new().route(
            "/catalog",
            get(move || {
                let current = std::sync::Arc::clone(&current);
                let etags = std::sync::Arc::clone(&etags);
                async move {
                    let body = current.lock().expect("the catalog body").to_string();
                    let etag = format!(
                        "\"{}\"",
                        etags.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    );
                    let mut headers = HeaderMap::new();
                    headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
                    headers.insert(header::ETAG, etag.parse().unwrap());
                    (StatusCode::OK, headers, body)
                }
            }),
        )
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}/catalog"), current, task)
}

/// A catalog whose kept Model, `m1`, changes capabilities while another
/// tool-calling Model keeps the catalog usable for the vendor.
fn mutable_catalog_body(reasoning: Option<&[&str]>, tool_call: bool) -> Value {
    let mut model = json!({
        "id": "m1",
        "name": "M1",
        "tool_call": tool_call,
        "attachment": false,
        "release_date": "2026-12-01",
        "limit": {"context": 1000, "output": 100},
    });
    if let Some(values) = reasoning {
        model["reasoning"] = json!(true);
        model["reasoning_options"] = json!([{"type": "effort", "values": values}]);
    }
    let other = json!({
        "id": "m2",
        "name": "M2",
        "tool_call": true,
        "attachment": false,
        "release_date": "2025-01-01",
        "limit": {"context": 1000, "output": 100},
    });
    json!({
        "mut": {
            "id": "mut",
            "name": "Mutable",
            "npm": "@ai-sdk/openai-compatible",
            "api": "http://127.0.0.1:9/v1",
            "env": ["MUT_KEY"],
            "models": {"m1": model, "m2": other},
        }
    })
}

/// Returns the Provider a command's result names.
fn provider_id(result: &Value) -> Id {
    serde_json::from_value(result["provider"].clone()).unwrap()
}

/// Returns the Models a command's result names.
fn model_ids(result: &Value) -> Vec<Id> {
    result["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| serde_json::from_value(model["id"].clone()).unwrap())
        .collect()
}

/// A declared Model that names its thinking mapping instead of legacy levels.
fn mapped_model(name: &str, levels: Vec<(ThinkingLevel, Option<ThinkingApi>)>) -> ModelSpec {
    ModelSpec {
        name: name.to_owned(),
        context_limit: 128_000,
        max_output: 8_192,
        reads_images: false,
        thinks: true,
        tools: true,
        thinking: Some(Thinking {
            levels: levels
                .into_iter()
                .map(|(level, api)| ThinkingOption { level, api })
                .collect(),
        }),
        thinking_levels: Vec::new(),
    }
}

/// A Provider add that declares one Model with the mapping the test names.
fn mapped_provider_add(
    protocol: ProviderProtocol,
    base_url: String,
    model: ModelSpec,
) -> CommandCall {
    let default_model = Some(model.name.clone());
    CommandCall::ProviderAdd(ProviderAdd {
        name: None,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        declarations: Vec::new(),
        metadata_vendor: None,
        protocol,
        base_url,
        api_key: "sk-test".to_owned(),
        models: vec![model],
        default_model,
        thinking: None,
        vendor: None,
        discover: false,
        personal: false,
    })
}

/// The base vocabulary a client written before a Model carried a thinking
/// mapping understands.
///
/// These decoders are strict on purpose: `deny_unknown_fields` rejects the
/// newer `thinking` field, and the five-level enum rejects `off`. A frame only
/// decodes when the Space projected the event onto the base shape, so only the
/// fields a test reads are marked otherwise.
#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum LegacyThinkingLevel {
    Minimal,
    Low,
    Medium,
    High,
    Max,
}

fn legacy_tools_default() -> bool {
    true
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct LegacyModelData {
    id: String,
    name: String,
    context_limit: u32,
    max_output: u32,
    reads_images: bool,
    #[serde(default)]
    thinks: bool,
    #[serde(default = "legacy_tools_default")]
    tools: bool,
    #[serde(default)]
    thinking_levels: Vec<LegacyThinkingLevel>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct LegacyProviderAdded {
    provider: String,
    #[serde(default)]
    vendor: Option<String>,
    protocol: String,
    base_url: String,
    models: Vec<LegacyModelData>,
    #[serde(default)]
    default_model: Option<String>,
    #[serde(default)]
    thinking: Option<LegacyThinkingLevel>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct LegacyProviderModelsUpdated {
    provider: String,
    models: Vec<LegacyModelData>,
    #[serde(default)]
    default_model: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct LegacyBotCreated {
    bot: String,
    owner: String,
    name: String,
    computer: String,
    chat: String,
    #[serde(default)]
    thinking: Option<LegacyThinkingLevel>,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct LegacyBotUpdated {
    bot: String,
    #[serde(default)]
    full_access: Option<bool>,
    #[serde(default)]
    full_access_version: Option<u16>,
    #[serde(default)]
    grants: Option<Vec<String>>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    thinking: Option<LegacyThinkingLevel>,
    #[serde(default)]
    reset_model: bool,
    #[serde(default)]
    reset_thinking: bool,
}

/// Decodes one event's data as the strict base decoder would.
fn legacy_data<T: serde::de::DeserializeOwned>(event: &neha::record::Event) -> T {
    serde_json::from_value(event.data.clone()).unwrap_or_else(|error| {
        panic!(
            "a base client cannot decode the delivered {:?}: {error}",
            event.kind
        )
    })
}

/// Reads the live subscription until it delivers the named event.
///
/// The deadline is a hang guard, not a latency budget: a loaded nextest run can
/// schedule a delivery well past five seconds. It wraps the whole read loop, so
/// heartbeats cannot keep resetting it.
async fn next_live_event(
    socket: &mut Socket,
    kind: neha::record::EventKind,
) -> neha::record::Event {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            match next_frame(socket, None).await {
                ServerFrame::Event { event } if event.kind == kind => return event,
                ServerFrame::Event { .. } | ServerFrame::Heartbeat { .. } => {}
                other => panic!("unexpected frame waiting for {kind:?}: {other:?}"),
            }
        }
    })
    .await
    .expect("the subscription delivers a live event")
}

/// Asserts a live socket delivers no event (only heartbeats) for a moment.
async fn assert_no_live_event(socket: &mut Socket) {
    let silent = tokio::time::timeout(std::time::Duration::from_millis(300), async {
        loop {
            match next_frame(socket, None).await {
                ServerFrame::Heartbeat { .. } => {}
                other => return other,
            }
        }
    })
    .await;
    assert!(
        silent.is_err(),
        "an older reader receives no empty Bot refresh"
    );
}

/// Reads the live subscription until it delivers one Bot's create.
///
/// A Space that could already run a Bot offers its Owner one on connecting, so
/// a test that creates a Bot of its own reads past that offer.
async fn next_live_bot_created(socket: &mut Socket, bot: Id) -> neha::record::Event {
    loop {
        let event = next_live_event(socket, neha::record::EventKind::BotCreated).await;
        if event.data["bot"] == json!(bot) {
            return event;
        }
    }
}

/// Subscribes a socket from the named cursor and returns the snapshot's events.
async fn subscribe_events(socket: &mut Socket, cursor: Seq) -> Vec<neha::record::Event> {
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: Some(cursor),
                tail: false,
                limit: Some(100),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let mut events = Vec::new();
    loop {
        match next_frame(socket, None).await {
            ServerFrame::Snapshot { events: page, .. } => {
                events.extend(page);
                return events;
            }
            ServerFrame::Heartbeat { .. } => {}
            other => panic!("unexpected frame before the snapshot: {other:?}"),
        }
    }
}

/// The levels a Model list shows for one Model, as `(level, value)` pairs.
fn thinking_levels_of(model: &Value) -> Vec<(String, Option<String>)> {
    model["thinking"]["levels"]
        .as_array()
        .map(|levels| {
            levels
                .iter()
                .map(|option| {
                    let level = option["level"].as_str().unwrap_or_default().to_owned();
                    let api = match option.get("api") {
                        Some(Value::String(value)) => Some(value.clone()),
                        Some(Value::Number(value)) => Some(value.to_string()),
                        _ => None,
                    };
                    (level, api)
                })
                .collect()
        })
        .unwrap_or_default()
}

// The SHA-256 of `abc`, from FIPS 180-2.
const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

async fn create_bot(socket: &mut Socket) -> (Id, Id, Id) {
    let bot = command(
        socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;

    (
        serde_json::from_value(bot["bot"]["id"].clone()).unwrap(),
        serde_json::from_value(bot["chat"]["id"].clone()).unwrap(),
        serde_json::from_value(bot["computer"]["id"].clone()).unwrap(),
    )
}

async fn upload(
    running: &Running,
    token: &str,
    chat: Id,
    name: &str,
    media_type: &str,
    bytes: Vec<u8>,
) -> reqwest::Response {
    http_client()
        .post(format!("{}/api/chats/{chat}/files", running.url()))
        .query(&[("name", name), ("media_type", media_type)])
        .bearer_auth(token)
        .body(bytes)
        .send()
        .await
        .unwrap()
}

async fn download(running: &Running, token: &str, file: Id) -> reqwest::Response {
    http_client()
        .get(format!("{}/api/files/{file}", running.url()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

async fn file_list(socket: &mut Socket, chat: Id) -> Vec<Value> {
    command(
        socket,
        Id::new(),
        CommandCall::FileList {
            chat,
            before_seq: None,
            limit: None,
        },
    )
    .await
    .as_array()
    .cloned()
    .unwrap()
}

async fn sign_in(running: &Running, name: &str) -> String {
    neha_space::test_support::server::sign_in(running, name).await["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

// ---- Real Computers -------------------------------------------------

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use std::sync::Arc;

use neha_computer::channel::{
    CHANNEL_VERSION, ControlEvent, DeviceFrame, HostFrame, MIN_CHANNEL_VERSION, WireAction,
    WirePicture,
};
use neha_computer::{Action, ActionStatus, ToolOutput};

use neha_space::computer_link::{AccessCapabilities, Answer};
use neha_space::identity::{PAIRING_POLL_SECS, PAIRING_TTL_SECS};

use neha_space::test_support::server::MAX_PAIRING_FIELD_BYTES;

/// The workspace a fake real Computer reports.
const MACHINE_WORKSPACE: &str = "/home/ada/.neha/workspace";

/// Returns one Bot's directory inside its Hosted Computer's Workspace.
async fn bot_folder(socket: &mut Socket, bot: Id) -> String {
    let shown = command(socket, Id::new(), CommandCall::BotShow { bot }).await;
    shown["bot"]["workspace_dir"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| bot.to_string())
}

async fn hosted_workspace(
    socket: &mut Socket,
    running: &Running,
    computer: Id,
    bot: Id,
) -> std::path::PathBuf {
    running
        .server_home()
        .join("workspaces")
        .join(computer.to_string())
        .join(bot_folder(socket, bot).await)
}

fn machine_token() -> String {
    URL_SAFE_NO_PAD.encode([7_u8; 32])
}

fn machine_poll() -> String {
    URL_SAFE_NO_PAD.encode([9_u8; 32])
}

/// Returns the base64url SHA-256 digest a CLI sends at device-login start.
/// The body a fake machine sends to start pairing.
fn pair_body(machine: &str, workspace: &str, token: &str, poll_secret: &str) -> Value {
    json!({
        "machine": machine,
        "workspace": workspace,
        "token": token,
        "poll_secret": poll_secret,
    })
}

async fn pair_start(running: &Running, body: &Value) -> reqwest::Response {
    http_client()
        .post(format!("{}/api/computers/pair", running.url()))
        .json(body)
        .send()
        .await
        .unwrap()
}

/// Starts pairing a fake machine over HTTP and returns its device and code.
async fn pair_machine(running: &Running) -> (String, String) {
    pair_machine_as(running, "laptop", MACHINE_WORKSPACE).await
}

/// Starts pairing a fake machine with the given name and workspace.
async fn pair_machine_as(running: &Running, machine: &str, workspace: &str) -> (String, String) {
    let response = pair_start(
        running,
        &pair_body(machine, workspace, &machine_token(), &machine_poll()),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    let device = body["device"].as_str().unwrap().to_owned();
    let code = body["code"].as_str().unwrap().to_owned();
    assert!(!device.is_empty());
    assert_eq!(code.len(), 8);

    (device, code)
}

async fn poll_pairing(running: &Running, device: &str, secret: &str) -> reqwest::Response {
    http_client()
        .post(format!("{}/api/computers/pair/{device}", running.url()))
        .json(&json!({"secret": secret}))
        .send()
        .await
        .unwrap()
}

fn add_computer(code: &str) -> CommandCall {
    CommandCall::ComputerAdd {
        code: code.to_owned(),
    }
}

/// Sends one command without waiting for its answer.
async fn send_command(socket: &mut Socket, id: Id, command: CommandCall) {
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command { id, command })
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
}

/// Waits until the server accepts a command it was sent.
async fn expect_accepted(socket: &mut Socket, id: Id) {
    loop {
        match next_frame(socket, None).await {
            ServerFrame::Accepted { id: answered } => {
                assert_eq!(answered, id);
                return;
            }
            ServerFrame::Heartbeat { .. }
            | ServerFrame::Event { .. }
            | ServerFrame::Snapshot { .. } => {}
            other => panic!("expected Accepted for {id}, got {other:?}"),
        }
    }
}

/// Waits for a sent command's answer.
async fn expect_answer(socket: &mut Socket, id: Id) -> Result<Value, (ErrorCode, String)> {
    loop {
        match next_frame(socket, None).await {
            ServerFrame::Committed { .. } => {}
            ServerFrame::Confirmed {
                id: answered,
                result,
            } => {
                assert_eq!(answered, id);
                return Ok(result);
            }
            ServerFrame::Error {
                id: Some(answered),
                code,
                message,
            } => {
                assert_eq!(answered, id);
                return Err((code, message));
            }
            ServerFrame::Error { id: None, .. }
            | ServerFrame::Heartbeat { .. }
            | ServerFrame::Event { .. }
            | ServerFrame::Snapshot { .. } => {}
            other => panic!("expected an answer for {id}, got {other:?}"),
        }
    }
}

/// Opens a home whose local ticket stays inside this test's directory.
pub(crate) fn test_home(root: &std::path::Path) -> Home {
    test_home_in(root, &root.join("config"))
}

/// Opens a test home that shares `config` with other test Spaces.
fn test_home_in(root: &std::path::Path, config: &std::path::Path) -> Home {
    neha_space::test_support::server::open_home_with_ticket_directory(root, config).unwrap()
}

fn add_bot(name: &str, computer: Option<Id>) -> CommandCall {
    add_bot_on(name, computer.map(BotComputer::Id))
}

fn add_bot_on(name: &str, computer: Option<BotComputer>) -> CommandCall {
    CommandCall::BotCreate(BotCreate {
        description: None,
        name: name.to_owned(),
        computer,
        thinking: None,

        model: None,
        picture: None,

        instructions: None,
    })
}

/// Points the acting User's Primary Bot at `bot`, which carries the Space
/// management capability.
fn user_primary_bot_set(bot: Id) -> CommandCall {
    CommandCall::UserPrimaryBotSet { bot: Some(bot) }
}

/// Returns a distinct machine token so a Space can pair several fakes.
fn machine_token_n(seed: u8) -> String {
    URL_SAFE_NO_PAD.encode([seed; 32])
}

/// Pairs a fake machine whose token is `token` and returns its Computer.
async fn paired_computer_with_token(
    socket: &mut Socket,
    running: &Running,
    token: &str,
) -> (Id, String) {
    let response = pair_start(
        running,
        &pair_body("laptop", MACHINE_WORKSPACE, token, &machine_poll()),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    let code = body["code"].as_str().unwrap().to_owned();
    let added = command(socket, Id::new(), add_computer(&code)).await;
    let computer: Id = serde_json::from_value(added["id"].clone()).unwrap();
    assert_eq!(added["kind"], "local");

    (computer, token.to_owned())
}

/// Pairs a fake machine and approves it, returning its Computer and token.
async fn paired_computer(socket: &mut Socket, running: &Running) -> (Id, String) {
    let (device, code) = pair_machine(running).await;
    let added = command(socket, Id::new(), add_computer(&code)).await;
    let computer: Id = serde_json::from_value(added["id"].clone()).unwrap();
    assert_eq!(added["kind"], "local");
    assert_eq!(added["online"], false);

    let approved = poll_pairing(running, &device, &machine_poll()).await;
    assert_eq!(approved.status(), reqwest::StatusCode::OK);
    let approved: Value = approved.json().await.unwrap();
    assert_eq!(approved["state"], "approved");
    assert_eq!(approved["computer"], json!(computer));

    (computer, machine_token())
}

/// Pairs a fake machine, approves it, and connects it as a sandboxed
/// runtime that serves the whole access model.
async fn paired_computer_online(socket: &mut Socket, running: &Running) -> (Id, Socket) {
    let (computer, machine) = paired_computer(socket, running).await;
    let device = connect_computer(running, &machine, computer).await;
    wait_online(socket, computer).await;
    (computer, device)
}

#[tokio::test]
async fn a_local_greeting_keeps_its_managed_office_python_until_disconnected_or_without_it() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let office_python = "/home/ada/.neha/runtime/office/bin/python";

    let mut device = raw_computer(&running, &machine).await;
    send_hello_with_report(
        &mut device,
        CHANNEL_VERSION,
        &computer.to_string(),
        true,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        Some(office_python.to_owned()),
    )
    .await;
    wait_online(&mut socket, computer).await;
    assert_eq!(
        command_context(&running)
            .links
            .local_office_python(computer),
        Some(office_python.to_owned()),
        "a Local Computer greeting publishes its verified managed Python"
    );
    device.close(None).await.unwrap();
    wait_offline(&mut socket, computer).await;
    assert_eq!(
        command_context(&running)
            .links
            .local_office_python(computer),
        None,
        "disconnecting clears the managed Python"
    );

    // A path outside the Host's bounds is dropped.
    let mut invalid = raw_computer(&running, &machine).await;
    send_hello_with_report(
        &mut invalid,
        CHANNEL_VERSION,
        &computer.to_string(),
        true,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        Some("/home/ada/.neha/runtime/office/bin/python\ninjected".to_owned()),
    )
    .await;
    wait_online(&mut socket, computer).await;
    assert_eq!(
        command_context(&running)
            .links
            .local_office_python(computer),
        None,
        "a greeting path with a control character is refused"
    );
    invalid.close(None).await.unwrap();
    wait_offline(&mut socket, computer).await;

    // A greeting written before the field existed reports no managed Python.
    let mut older = raw_computer(&running, &machine).await;
    send_hello_with_report(
        &mut older,
        CHANNEL_VERSION,
        &computer.to_string(),
        true,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        None,
    )
    .await;
    wait_online(&mut socket, computer).await;
    assert_eq!(
        command_context(&running)
            .links
            .local_office_python(computer),
        None,
        "an older greeting without office_python reports none"
    );
}

/// Connects a fake machine with a Computer token, before sending Hello.
async fn raw_computer(running: &Running, token: &str) -> Socket {
    try_raw_computer(running, token).await.unwrap()
}

/// Tries the channel handshake without panicking, to assert a refusal.
async fn try_raw_computer(
    running: &Running,
    token: &str,
) -> Result<Socket, tokio_tungstenite::tungstenite::Error> {
    let mut request = format!("ws://{}/api/computer/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (socket, _) = tokio_tungstenite::connect_async(request).await?;

    Ok(socket)
}

/// Sends a Hello frame as a fake machine would.
async fn send_hello(socket: &mut Socket, version: u32, computer: &str, sandbox: bool) {
    send_hello_with(
        socket,
        version,
        computer,
        sandbox,
        AccessCapabilities::SUPPORTED,
    )
    .await;
}

/// Sends a Hello frame that declares which access this machine serves.
async fn send_hello_with(
    socket: &mut Socket,
    version: u32,
    computer: &str,
    sandbox: bool,
    access: AccessCapabilities,
) {
    send_hello_with_origin(socket, version, computer, sandbox, access, None).await;
}

async fn send_hello_with_origin(
    socket: &mut Socket,
    version: u32,
    computer: &str,
    sandbox: bool,
    access: AccessCapabilities,
    origin: Option<String>,
) {
    send_hello_with_report(
        socket, version, computer, sandbox, access, origin, None, None,
    )
    .await;
}

/// Sends a Hello that also reports the machine's read allowlist and, when
/// present, its managed office Python interpreter.
#[allow(clippy::too_many_arguments)]
async fn send_hello_with_report(
    socket: &mut Socket,
    version: u32,
    computer: &str,
    sandbox: bool,
    access: AccessCapabilities,
    origin: Option<String>,
    read_isolation: Option<neha_computer::channel::ReadIsolationReport>,
    office_python: Option<String>,
) {
    send_hello_with_report_workspace(
        socket,
        version,
        computer,
        MACHINE_WORKSPACE,
        sandbox,
        access,
        origin,
        read_isolation,
        office_python,
    )
    .await;
}

/// Sends a Hello whose reported workspace the test chooses.
#[allow(clippy::too_many_arguments)]
async fn send_hello_with_report_workspace(
    socket: &mut Socket,
    version: u32,
    computer: &str,
    workspace: &str,
    sandbox: bool,
    access: AccessCapabilities,
    origin: Option<String>,
    read_isolation: Option<neha_computer::channel::ReadIsolationReport>,
    office_python: Option<String>,
) {
    let frame = DeviceFrame::Hello {
        app_control_driver: Default::default(),
        version,
        computer: computer.to_owned(),
        workspace: workspace.to_owned(),
        sandbox,
        supports_grants: Some(access.grants),
        supports_full_access: Some(access.full_access),
        supports_cwd: Some(access.supports_cwd),
        path_style: Some(access.path_style),
        supports_screen: None,
        supports_local_viewing: false,
        supports_local_control: false,
        supports_app_control: false,
        supports_text_input: version >= neha_computer::channel::CONTROL_INPUT_VERSION,
        supports_horizontal_wheel: version >= neha_computer::channel::CONTROL_INPUT_VERSION,
        supports_app_scroll_target: version >= neha_computer::channel::CHANNEL_VERSION,
        os: (version >= neha_computer::channel::CONTROL_INPUT_VERSION)
            .then_some(neha_computer::channel::PlatformOs::Linux),
        read_isolation: read_isolation.map(Box::new),
        permissions: vec![],
        origin,
        // Each test connection is its own generation, so a replacement in a
        // test clears the old connection's sessions like a real one does.
        connection: Some(neha::id::Id::new().to_string()),
        mcp_servers: vec![],
        mcp_error: None,
        office_python,
    };
    socket
        .send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
        .await
        .unwrap();
}

/// Connects a fake machine and greets as the Computer the token names.
async fn connect_computer(running: &Running, token: &str, computer: Id) -> Socket {
    connect_computer_with(running, token, computer, AccessCapabilities::SUPPORTED).await
}

/// Connects a fake machine that serves a particular access model.
async fn connect_computer_with(
    running: &Running,
    token: &str,
    computer: Id,
    access: AccessCapabilities,
) -> Socket {
    connect_computer_with_origin(running, token, computer, access, None).await
}

/// Connects a fake machine that reports the Space origin it reaches.
async fn connect_computer_with_origin(
    running: &Running,
    token: &str,
    computer: Id,
    access: AccessCapabilities,
    origin: Option<String>,
) -> Socket {
    connect_computer_with_report(running, token, computer, access, origin, None).await
}

/// Connects a fake machine that reports a read allowlist.
async fn connect_computer_with_report(
    running: &Running,
    token: &str,
    computer: Id,
    access: AccessCapabilities,
    origin: Option<String>,
    read_isolation: Option<neha_computer::channel::ReadIsolationReport>,
) -> Socket {
    let mut socket = raw_computer(running, token).await;
    send_hello_with_report(
        &mut socket,
        CHANNEL_VERSION,
        &computer.to_string(),
        true,
        access,
        origin,
        read_isolation,
        None,
    )
    .await;

    socket
}

/// Returns the next frame the Space sends a Computer, answering heartbeats.
async fn next_host_frame(socket: &mut Socket) -> HostFrame {
    loop {
        let message = socket.next().await.unwrap().unwrap();
        let Message::Text(text) = message else {
            continue;
        };
        let frame: HostFrame = serde_json::from_str(text.as_str()).unwrap();
        if frame == HostFrame::Ping {
            let _ = socket
                .send(Message::Text(
                    serde_json::to_string(&DeviceFrame::Pong).unwrap().into(),
                ))
                .await;
            continue;
        }
        if frame != HostFrame::Welcome {
            return frame;
        }
    }
}

/// Returns the next text frame a Computer receives as raw JSON, skipping
/// heartbeats and the welcome, so a test can assert a field is absent.
async fn next_raw_host_frame(socket: &mut Socket) -> serde_json::Value {
    loop {
        let message = socket.next().await.unwrap().unwrap();
        let Message::Text(text) = message else {
            continue;
        };
        let frame: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
        if frame["type"] == json!("ping") {
            let _ = socket
                .send(Message::Text(
                    serde_json::to_string(&DeviceFrame::Pong).unwrap().into(),
                ))
                .await;
            continue;
        }
        if frame["type"] == json!("welcome") {
            continue;
        }
        return frame;
    }
}

async fn send_device(socket: &mut Socket, frame: DeviceFrame) {
    socket
        .send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
        .await
        .unwrap();
}

/// Opens a viewer's connection to one Bot's screen.
async fn open_viewer(running: &Running, bot: Id, token: &str) -> Socket {
    let mut request = format!("ws://{}/api/screens/{bot}", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    tokio_tungstenite::connect_async(request).await.unwrap().0
}

/// Waits for the Space's request to serve one Bot's screen.
async fn next_screen_open(device: &mut Socket) -> (String, String) {
    loop {
        if let HostFrame::ScreenOpen { session, bot } = next_host_frame(device).await {
            return (session, bot);
        }
    }
}

/// Waits for the Space to state who controls a screen.
async fn next_control_mode(device: &mut Socket) -> HostFrame {
    loop {
        if let frame @ HostFrame::ControlMode { .. } = next_host_frame(device).await {
            return frame;
        }
    }
}

/// Waits for one viewer input event to reach the Computer.
async fn next_control(device: &mut Socket) -> HostFrame {
    loop {
        if let frame @ HostFrame::Control { .. } = next_host_frame(device).await {
            return frame;
        }
    }
}

/// Waits for the notices one viewer leaving inside its grace sends: the screen
/// closes, and the Computer is told the screen is held with no connected
/// session, so its desktop stays up for the account that may come back.
async fn expect_held_through_grace(device: &mut Socket, session: &str) {
    let mut closed = false;
    let mut held = false;
    while !closed || !held {
        match next_host_frame(device).await {
            HostFrame::ControlMode {
                session: notice,
                controlled,
                held: lease,
                ..
            } => {
                assert_eq!(notice, session);
                assert!(!controlled, "the grace routes no viewer's input");
                assert!(lease, "the grace keeps the screen held for its User");
                held = true;
            }
            HostFrame::ScreenClose {
                session: closed_session,
            } => {
                assert_eq!(closed_session, session);
                closed = true;
            }
            other => panic!("expected the grace's notices, got {other:?}"),
        }
    }
}

/// Sends one message on a viewer's screen connection.
async fn send_viewer(viewer: &mut Socket, message: serde_json::Value) {
    viewer
        .send(Message::Text(message.to_string().into()))
        .await
        .unwrap();
}

/// Returns the next JSON text frame a viewer receives.
///
/// Startup phases are additive hints about a wait that already existed, and
/// the capabilities frame describes the daemon behind the screen: a reader of
/// the control protocol skips both, exactly as an older page ignores a frame
/// type it does not know.
async fn next_viewer_text(viewer: &mut Socket) -> serde_json::Value {
    loop {
        match viewer.next().await.unwrap().unwrap() {
            Message::Text(text) => {
                let value: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
                if matches!(
                    value.get("type").and_then(serde_json::Value::as_str),
                    Some("phase" | "capabilities")
                ) {
                    continue;
                }
                return value;
            }
            Message::Binary(bytes) => panic!("a viewer received a picture, not words: {bytes:?}"),
            _ => continue,
        }
    }
}

/// Returns the capabilities frame a viewer receives once its screen is open.
///
/// The frame is sent before the control protocol, so a test reads it before
/// any claim; startup phases are skipped as the protocol readers do.
async fn next_viewer_capabilities(viewer: &mut Socket) -> serde_json::Value {
    loop {
        match viewer.next().await.unwrap().unwrap() {
            Message::Text(text) => {
                let value: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
                if value.get("type") == Some(&json!("phase")) {
                    continue;
                }
                return value;
            }
            Message::Binary(bytes) => panic!("a viewer received a picture, not words: {bytes:?}"),
            _ => continue,
        }
    }
}

/// Returns the next startup phase a worker-backed viewer is told.
async fn next_viewer_phase(viewer: &mut Socket) -> String {
    loop {
        match viewer.next().await.unwrap().unwrap() {
            Message::Text(text) => {
                let value: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
                if value.get("type") == Some(&json!("phase")) {
                    return value["phase"]
                        .as_str()
                        .expect("a phase frame names its phase")
                        .to_owned();
                }
            }
            Message::Binary(bytes) => {
                panic!("a viewer received a picture, not a phase: {bytes:?}")
            }
            _ => continue,
        }
    }
}

/// Takes control from one viewer.
async fn claim(viewer: &mut Socket) {
    send_viewer(viewer, json!({"type": "control", "action": "claim"})).await;
}

/// Gives control back from one viewer.
async fn release(viewer: &mut Socket) {
    send_viewer(viewer, json!({"type": "control", "action": "release"})).await;
}

/// Asserts the Space tells a viewer who holds its screen.
async fn expect_control_state(viewer: &mut Socket, controlled: bool) {
    assert_eq!(
        next_viewer_text(viewer).await,
        json!({"type": "control", "controlled": controlled})
    );
}

/// Asserts no viewer input reaches a Computer for a while.
async fn expect_no_control(device: &mut Socket) {
    let quiet = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            if let Some(Ok(Message::Text(text))) = device.next().await
                && let Ok(HostFrame::Control { .. }) =
                    serde_json::from_str::<HostFrame>(text.as_str())
            {
                return;
            }
        }
    })
    .await;
    assert!(
        quiet.is_err(),
        "a viewer without control sent input to the Computer"
    );
}

/// The screen control events the record holds, oldest first.
async fn screen_control_events(running: &Running) -> Vec<serde_json::Value> {
    let store = running.test_fields().store;
    let page = store
        .events_from(Seq::ZERO, 100_000)
        .await
        .expect("the record is read");
    page.events
        .iter()
        .filter(|event| event.kind == EventKind::ScreenControl)
        .map(|event| event.data.clone())
        .collect()
}

/// Waits for the record to hold `count` screen control events.
async fn await_screen_control_events(running: &Running, count: usize) -> Vec<serde_json::Value> {
    for _ in 0..100 {
        let changes = screen_control_events(running).await;
        if changes.len() >= count {
            return changes;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the record did not reach {count} screen control events");
}

/// Waits until one screen's control waits inside its reconnect grace.
async fn wait_for_control_grace(running: &Running, computer: Id, bot: Id) {
    for _ in 0..500 {
        if running
            .test_fields()
            .screens
            .grace_deadline(computer, bot)
            .is_some()
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the screen's control never started its reconnect grace");
}

async fn reply_action(socket: &mut Socket, id: u64, status: ActionStatus, text: &str) {
    let frame = DeviceFrame::Result {
        id,
        status,
        output: ToolOutput::full(text),
        picture: None,
    };
    socket
        .send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
        .await
        .unwrap();
}

async fn reply_shell_action(socket: &mut Socket, id: u64, exit_code: i32, stdout: &str) {
    let frame = DeviceFrame::Result {
        id,
        status: if exit_code == 0 {
            ActionStatus::Succeeded
        } else {
            ActionStatus::Failed
        },
        output: ToolOutput {
            text: format!("exit code: {exit_code}\nstdout:\n{stdout}\n"),
            truncated: false,
            omitted_bytes: 0,
            shell: Some(Box::new(neha_computer::ShellOutput {
                exit_code: Some(exit_code),
                stdout_sha256: String::new(),
                stdout: stdout.to_owned(),
                stdout_truncated: false,
                stdout_complete: true,
            })),
        },
        picture: None,
    };
    socket
        .send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
        .await
        .unwrap();
}

/// Waits until a channel closes; returns whether it did.
async fn closed(socket: &mut Socket) -> bool {
    matches!(
        tokio::time::timeout(std::time::Duration::from_secs(2), socket.next()).await,
        Ok(None) | Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_)))
    )
}

fn online_of(listed: &Value, computer: Id) -> bool {
    listed
        .as_array()
        .and_then(|views| views.iter().find(|view| view["id"] == json!(computer)))
        .is_some_and(|view| view["online"] == json!(true))
}

/// Waits until a Computer's channel is up.
async fn wait_online(socket: &mut Socket, computer: Id) {
    let mut links = neha_space::test_support::server::subscribe_test_links();
    let deadline = wait_deadline();
    loop {
        let listed = command(socket, Id::new(), CommandCall::ComputerList).await;
        if online_of(&listed, computer) {
            return;
        }
        wait_for_test_signal(
            &mut links,
            deadline,
            |changed| *changed == computer,
            &format!("Computer {computer} never came online"),
        )
        .await;
    }
}

/// Waits until a Computer's channel is gone.
async fn wait_offline(socket: &mut Socket, computer: Id) {
    let mut links = neha_space::test_support::server::subscribe_test_links();
    let deadline = wait_deadline();
    loop {
        let listed = command(socket, Id::new(), CommandCall::ComputerList).await;
        if !online_of(&listed, computer) {
            return;
        }
        wait_for_test_signal(
            &mut links,
            deadline,
            |changed| *changed == computer,
            &format!("Computer {computer} stayed online"),
        )
        .await;
    }
}

fn local_ticket_file(dir: &std::path::Path) -> std::path::PathBuf {
    neha_space::identity::ticket::path(&test_home(dir)).expect("a test configuration directory")
}

/// A Bot on a paired local Computer whose daemon is connected.
struct LocalBot {
    socket: Socket,
    token: String,
    device: Socket,
    computer: Id,
    machine: String,
    bot: Id,
    chat: Id,
    provider_task: tokio::task::JoinHandle<()>,
}

async fn local_bot(running: &Running, invite: &str, script: Vec<ScriptedReply>) -> LocalBot {
    let (socket, token) = admin(running, invite).await;
    local_bot_with(running, socket, token, machine_token_n(40), script).await
}

fn windows_access(grants: bool, cwd: bool) -> AccessCapabilities {
    AccessCapabilities {
        grants,
        full_access: false,
        supports_cwd: cwd,
        path_style: neha::folder::PathStyle::Windows,
        sandboxed: true,
    }
}

async fn local_bot_with(
    running: &Running,
    socket: Socket,
    token: String,
    machine: String,
    script: Vec<ScriptedReply>,
) -> LocalBot {
    local_bot_with_access(
        running,
        socket,
        token,
        machine,
        script,
        AccessCapabilities::SUPPORTED,
    )
    .await
}

async fn local_bot_with_access(
    running: &Running,
    socket: Socket,
    token: String,
    machine: String,
    script: Vec<ScriptedReply>,
    access: AccessCapabilities,
) -> LocalBot {
    local_bot_with_access_report(running, socket, token, machine, script, access, None).await
}

/// Runs one local Bot whose machine reports a read allowlist.
async fn local_bot_with_access_report(
    running: &Running,
    mut socket: Socket,
    token: String,
    machine: String,
    script: Vec<ScriptedReply>,
    access: AccessCapabilities,
    read_isolation: Option<neha_computer::channel::ReadIsolationReport>,
) -> LocalBot {
    let (base, provider_task) = scripted_provider(script).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer_with_token(&mut socket, running, &machine).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let device =
        connect_computer_with_report(running, &machine, computer, access, None, read_isolation)
            .await;
    wait_online(&mut socket, computer).await;

    LocalBot {
        socket,
        token: token.clone(),
        device,
        computer,
        machine,
        bot,
        chat,
        provider_task,
    }
}

/// Runs one local Bot whose Provider records every request it reads.
/// Runs one local Bot whose Provider also hands back its reply script.
async fn local_bot_recording_gated_script(
    running: &Running,
    invite: &str,
    script: Vec<ScriptedReply>,
) -> (
    LocalBot,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    Vec<Gate>,
    std::sync::Arc<std::sync::Mutex<Vec<ScriptedReply>>>,
) {
    let (mut socket, token) = admin(running, invite).await;
    let (base, provider_task, gates, recorded, script) = gated_provider_with_script(script).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) =
        paired_computer_with_token(&mut socket, running, &machine_token_n(44)).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let device = connect_computer(running, &machine, computer).await;
    wait_online(&mut socket, computer).await;

    (
        LocalBot {
            socket,
            token,
            device,
            computer,
            machine,
            bot,
            chat,
            provider_task,
        },
        recorded,
        gates,
        script,
    )
}

async fn local_bot_recording(
    running: &Running,
    invite: &str,
    script: Vec<ScriptedReply>,
) -> (LocalBot, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
    let (local, recorded, _gates) = local_bot_recording_gated(running, invite, script).await;
    (local, recorded)
}

/// Runs one local Bot whose Provider records requests and exposes reply gates.
async fn local_bot_recording_gated(
    running: &Running,
    invite: &str,
    script: Vec<ScriptedReply>,
) -> (
    LocalBot,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    Vec<Gate>,
) {
    local_bot_recording_gated_report(running, invite, script, None).await
}

/// Runs one local Bot whose Provider records every request it reads, on a
/// machine that reports a read allowlist.
async fn local_bot_recording_gated_report(
    running: &Running,
    invite: &str,
    script: Vec<ScriptedReply>,
    read_isolation: Option<neha_computer::channel::ReadIsolationReport>,
) -> (
    LocalBot,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    Vec<Gate>,
) {
    let (mut socket, token) = admin(running, invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(script).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) =
        paired_computer_with_token(&mut socket, running, &machine_token_n(44)).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let device = connect_computer_with_report(
        running,
        &machine,
        computer,
        AccessCapabilities::SUPPORTED,
        None,
        read_isolation,
    )
    .await;
    wait_online(&mut socket, computer).await;

    (
        LocalBot {
            socket,
            token,
            device,
            computer,
            machine,
            bot,
            chat,
            provider_task,
        },
        recorded,
        gates,
    )
}

async fn approvals_in(socket: &mut Socket, chat: Option<Id>) -> Vec<Value> {
    match command(socket, Id::new(), CommandCall::ApprovalList { chat }).await {
        Value::Array(list) => list,
        other => panic!("expected approvals, got {other}"),
    }
}

/// Waits for the approval of one run; the pump writes it after the reply.
async fn approval_for_run(socket: &mut Socket, run: Id) -> Value {
    for _ in 0..500 {
        let approvals = approvals_in(socket, None).await;
        if let Some(found) = approvals.into_iter().find(|view| view["run"] == json!(run)) {
            return found;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    panic!("run {run} never asked for an approval");
}

fn command_context(running: &Running) -> neha_space::commands::CommandContext<'_> {
    running.command_context()
}

async fn decide_approval(socket: &mut Socket, approval: Id, allow: bool, lasting: bool) -> Value {
    command(
        socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval,
            allow,
            lasting,
            outgoing_draft: None,
        },
    )
    .await
}

fn add_rule_to_server(
    bot: Id,
    effect: neha::record::RuleEffect,
    tool: &str,
    server: &str,
) -> CommandCall {
    CommandCall::RuleAdd {
        bot,
        effect,
        tool: tool.to_owned(),
        command_prefix: None,
        path_prefix: None,
        skill: None,
        script: None,
        server: Some(server.to_owned()),
        computer: None,
    }
}

fn add_rule(
    bot: Id,
    effect: neha::record::RuleEffect,
    tool: &str,
    command_prefix: Option<&str>,
    path_prefix: Option<&str>,
) -> CommandCall {
    CommandCall::RuleAdd {
        bot,
        effect,
        tool: tool.to_owned(),
        command_prefix: command_prefix.map(ToOwned::to_owned),
        path_prefix: path_prefix.map(ToOwned::to_owned),
        skill: None,
        script: None,
        server: None,
        computer: None,
    }
}

fn bot_update(
    bot: Id,
    full_access: Option<bool>,
    grants: Option<Vec<String>>,
    grant_add: Option<&str>,
    grant_remove: Option<&str>,
) -> CommandCall {
    CommandCall::BotUpdate(neha::surface::BotUpdate {
        description: None,
        clear_description: false,
        picture: None,
        bot,
        name: None,
        reset_model: false,
        reset_thinking: false,
        full_access,
        full_access_consent: (full_access == Some(true))
            .then_some(neha::record::FULL_ACCESS_CONSENT_VERSION),
        grants,
        grant_add: grant_add.map(ToOwned::to_owned),
        read_grants: None,
        read_grant_add: None,
        read_grant_remove: None,
        grant_remove: grant_remove.map(ToOwned::to_owned),

        model: None,
        thinking: None,
        response_mode: None,
        manage_bots: None,

        instructions: None,
        clear_instructions: false,
        computer: None,
    })
}

/// Returns the one `neha.run.access` event an event names.
///
/// The Run starts asynchronously after the message command answers, so a
/// loaded machine can look before the start and its access event land. Wait
/// for the record instead of sampling it once.
async fn run_access_event(running: &Running, run: Id) -> neha::record::Event {
    for _ in 0..300 {
        let found = running
            .test_fields()
            .store
            .events_from(Seq::ZERO, 100_000)
            .await
            .unwrap()
            .events
            .into_iter()
            .find(|event| event.kind == EventKind::RunAccess && event.data["run"] == json!(run));
        if let Some(event) = found {
            return event;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("run {run} recorded no access")
}

/// Answers the next action a fake Computer receives.
async fn answer_next_action(device: &mut Socket, output: &str) -> WireAction {
    let (id, _bot, action) = match next_host_frame(device).await {
        HostFrame::Action {
            id, bot, action, ..
        } => (id, bot, action),
        other => panic!("expected an action, got {other:?}"),
    };
    reply_action(device, id, ActionStatus::Succeeded, output).await;

    action
}

/// Answers the next action and returns its directory and write access.
async fn answer_next_action_with_access(
    device: &mut Socket,
    output: &str,
) -> (
    WireAction,
    Option<String>,
    neha_computer::channel::AccessFrame,
) {
    let (id, action, working_dir, access) = match next_host_frame(device).await {
        HostFrame::Action {
            id,
            action,
            working_dir,
            access,
            ..
        } => (id, action, working_dir, access),
        other => panic!("expected an action, got {other:?}"),
    };
    reply_action(device, id, ActionStatus::Succeeded, output).await;

    (action, working_dir, access)
}

/// Returns whether no approval appears for a Chat while a run works.
///
/// Each poll finishes its command, so a poll never cancels a frame the
/// next command would read as its answer.
async fn waits_without_approval(socket: &mut Socket, chat: Id) -> bool {
    for _ in 0..50 {
        if !approvals_in(socket, Some(chat)).await.is_empty() {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    true
}

/// Returns the `action.started` events of one run.
async fn started_actions(running: &Running, run: Id) -> Vec<neha::record::Event> {
    running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.kind == EventKind::ActionStarted && event.data["run"] == json!(run))
        .collect()
}

/// Returns the approval requests of one run.
async fn requested_approvals(running: &Running, run: Id) -> Vec<neha::record::Event> {
    running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events
        .into_iter()
        .filter(|event| {
            event.kind == EventKind::ApprovalRequested && event.data["run"] == json!(run)
        })
        .collect()
}

async fn last_message(socket: &mut Socket, chat: Id) -> Value {
    let messages = command(
        socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;

    messages.as_array().unwrap().last().unwrap().clone()
}

async fn approvals_of(socket: &mut Socket, bot: Id) -> Vec<Value> {
    let list = command(socket, Id::new(), CommandCall::RuleList { bot: Some(bot) }).await;

    list.as_array().cloned().unwrap()
}

// The Vault's integration tests: a Bot asks for a credential, the acting User
// saves it, and the saved entry reaches the Bot's actions through their
// environment without ever entering the record or the Model's context.

/// Reads the live record of a running Space.
async fn live_record(running: &Running) -> Vec<neha::record::Event> {
    running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events
}

/// Reads one identifier out of a command result or an event field.
fn id_of(value: &Value) -> Id {
    serde_json::from_value(value.clone()).expect("an identifier")
}

/// Returns the events of one kind whose data names one run.
fn events_of_run(
    events: &[neha::record::Event],
    kind: EventKind,
    run: Id,
) -> Vec<&neha::record::Event> {
    events
        .iter()
        .filter(|event| event.kind == kind && event.data["run"] == json!(run))
        .collect()
}

/// Returns the events of one kind, in record order.
fn events_of_kind(events: &[neha::record::Event], kind: EventKind) -> Vec<&neha::record::Event> {
    events.iter().filter(|event| event.kind == kind).collect()
}

/// Asserts that a plaintext never appears in any of these JSON values.
fn assert_no_plaintext(what: &str, plaintext: &str, values: &[Value]) {
    for value in values {
        let shown = value.to_string();
        assert!(
            !shown.contains(plaintext),
            "{what} carries the plaintext value: {shown}"
        );
    }
}

/// Asserts that every spelling of a short value in one JSON value sits inside
/// the replacement marker.
///
/// The value itself spells part of "[redacted]", so a leaf may hold it only as
/// part of a marker: the counts must agree, and a leaf that leaks the value
/// outside a marker fails. Keys are not scanned: a record's field names
/// ("action") are not secrets.
fn assert_value_only_inside_markers(what: &str, plaintext: &str, value: &Value) {
    match value {
        Value::String(text) => assert_eq!(
            text.matches(plaintext).count(),
            text.matches("[redacted]").count(),
            "{what} spells the plain value outside the marker: {text:?}"
        ),
        Value::Array(items) => {
            for item in items {
                assert_value_only_inside_markers(what, plaintext, item);
            }
        }
        Value::Object(entries) => {
            for value in entries.values() {
                assert_value_only_inside_markers(what, plaintext, value);
            }
        }
        Value::Number(_) | Value::Bool(_) | Value::Null => {}
    }
}

/// Asserts that no string value in one JSON value carries one plaintext.
///
/// Keys are not scanned: a record's field names ("action") are not secrets.
fn assert_no_string_leaf(what: &str, plaintext: &str, value: &Value) {
    match value {
        Value::String(text) => assert!(
            !text.contains(plaintext),
            "{what} carries {plaintext:?}: {text:?}"
        ),
        Value::Array(items) => {
            for item in items {
                assert_no_string_leaf(what, plaintext, item);
            }
        }
        Value::Object(entries) => {
            for value in entries.values() {
                assert_no_string_leaf(what, plaintext, value);
            }
        }
        Value::Number(_) | Value::Bool(_) | Value::Null => {}
    }
}

/// Saves one secret entry for the caller and returns its identifier.
async fn save_secret(socket: &mut Socket, name: &str, label: &str, hint: &str, value: &str) -> Id {
    let saved = command(
        socket,
        Id::new(),
        CommandCall::VaultSet(VaultSet {
            kind: VaultKind::Secret,
            name: name.to_owned(),
            label: label.to_owned(),
            hint: hint.to_owned(),
            value: Some(value.to_owned().into()),
            template: None,
            schema: None,
            values: None,
            secrets: None,
            bots: None,
        }),
    )
    .await;

    id_of(&saved["entry"])
}

/// The sealed generation the projection names for one entry.
fn projected_generation(running: &Running, entry: Id) -> Option<Id> {
    running
        .test_fields()
        .state
        .read()
        .unwrap()
        .vault_entry(entry)
        .and_then(|entry| entry.sealed)
}

/// Reads one entry's current stored value.
async fn projected_vault_value(running: &Running, entry: Id) -> Option<neha::vault::SecretString> {
    let fields = running.test_fields();
    let (owner, sealed) = {
        let state = fields.state.read().unwrap();
        let view = state.vault_entry(entry)?;
        (view.owner, view.sealed?)
    };
    let rows = fields.store.vault_values_for(&[entry]).await.unwrap();
    let row = rows.get(&entry)?;
    fields
        .secrets
        .open_vault_value(entry, owner, sealed, &row.ciphertext)
        .ok()
}

/// The number of current stored rows for one entry.
async fn vault_row_count(running: &Running, entry: Id) -> usize {
    running
        .test_fields()
        .store
        .vault_values_for(&[entry])
        .await
        .unwrap()
        .len()
}

async fn stored_vault_ciphertext(running: &Running, entry: Id) -> Vec<u8> {
    running
        .test_fields()
        .store
        .vault_values_for(&[entry])
        .await
        .unwrap()
        .get(&entry)
        .expect("the stored row")
        .ciphertext
        .clone()
}

/// Overwrites one entry's stored row with bytes that do not open.
async fn corrupt_named_generation(running: &Running, entry: Id) {
    let mut connection = sqlx::SqliteConnection::connect(
        running
            .test_fields()
            .home
            .db_path()
            .to_string_lossy()
            .as_ref(),
    )
    .await
    .unwrap();
    sqlx::query("UPDATE vault_values SET ciphertext = ? WHERE entry = ?")
        .bind(b"not a sealed Vault value".to_vec())
        .bind(entry.to_string())
        .execute(&mut connection)
        .await
        .unwrap();
}

/// Seeds one Vault entry as a record written before sealed generations names it.
///
/// Old records name no generation and have no imported SQLite row after the
/// upgrade, so they are deliberately unreadable until the User replaces them.
async fn seed_legacy_vault_entry(running: &Running, owner: Id, name: &str) -> Id {
    let entry = Id::new();
    running
        .append_for_test(
            AppendRequest::new(
                Id::new(),
                format!("legacy-vault:{entry}"),
                vec![
                    EventDraft::new(
                        EventKind::VaultSaved,
                        Author::User(owner),
                        json!({
                            "entry": entry,
                            "owner": owner,
                            "kind": "secret",
                            "name": name,
                            "label": "Legacy key",
                            "hint": "A record from before generations.",
                            "bots": "all",
                            "request": null,
                            "replaced": null,
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_result(json!({"entry": entry, "user": owner})),
        )
        .await
        .unwrap();

    entry
}

/// The `VaultSaved` shape a baseline client published, before `sealed`.
///
/// It rejects any field it does not name, so a client still running it cannot
/// decode an event that carries the generation reference.
// The fields exist so the published decoder can accept the projected
// event; decoding is the assertion, so none is read afterwards.
#[allow(dead_code)]
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BaselineVaultSaved {
    entry: Id,
    owner: Id,
    kind: VaultKind,
    name: String,
    label: String,
    hint: String,
    bots: VaultBots,
    #[serde(default)]
    request: Option<Id>,
    #[serde(default)]
    replaced: Option<Id>,
}

/// Waits for the next projected `VaultSaved` of one entry, and whether it came
/// in a catch-up snapshot or as a live event.
async fn next_vault_saved(socket: &mut Socket, entry: Id) -> (bool, neha::record::Event) {
    loop {
        match next_frame(socket, None).await {
            ServerFrame::Snapshot { events, .. } => {
                if let Some(event) = events.into_iter().find(|event| {
                    event.kind == EventKind::VaultSaved && event.data["entry"] == json!(entry)
                }) {
                    return (true, event);
                }
            }
            ServerFrame::Event { event }
                if event.kind == EventKind::VaultSaved && event.data["entry"] == json!(entry) =>
            {
                return (false, event);
            }
            _ => {}
        }
    }
}

/// Returns the one pending credential request the caller must answer.
async fn pending_credential(socket: &mut Socket) -> Value {
    let listed = command(socket, Id::new(), CommandCall::VaultList { chat: None }).await;
    let requests = listed["requests"].as_array().expect("a Vault listing");
    assert_eq!(requests.len(), 1, "one request waits: {listed}");

    requests[0].clone()
}

/// Returns the encoded forms a shell or an HTTP request may print for a value.
fn encoded_forms(value: &str) -> Vec<String> {
    let standard = base64::engine::general_purpose::STANDARD;
    let standard_no_pad = base64::engine::general_purpose::STANDARD_NO_PAD;
    let url_safe = base64::engine::general_purpose::URL_SAFE;
    vec![
        standard.encode(value),
        standard_no_pad.encode(value),
        url_safe.encode(value),
        URL_SAFE_NO_PAD.encode(value),
        percent_encoded(value),
    ]
}

/// Returns the percent-encoded form of one value, as an HTTP client prints it.
fn percent_encoded(value: &str) -> String {
    let unchanged =
        |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
    let mut encoded = String::with_capacity(value.len() * 3);
    for byte in value.bytes() {
        if unchanged(byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }

    encoded
}

/// Asserts that a plaintext appears in no file under a directory.
fn assert_not_on_disk(root: &std::path::Path, plaintext: &str) {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else if let Ok(bytes) = std::fs::read(&path)
                && bytes
                    .windows(plaintext.len())
                    .any(|window| window == plaintext.as_bytes())
            {
                found.push(path);
            }
        }
    }
    assert!(
        found.is_empty(),
        "the plaintext value is stored in {found:?}"
    );
}

/// Subscribes one greeted socket to the record from the beginning.
async fn subscribe(socket: &mut Socket) {
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: false,
                limit: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
}

// ---- Screen tools and the first use of a screen (PR B) ----

/// The worker token a fake Supervisor receives, by Computer.
type WorkerTokens = std::sync::Arc<std::sync::Mutex<Vec<(Id, String)>>>;

/// A fake Supervisor: it records each worker's token and starts nothing.
///
/// The test connects the worker's own channel, so a screen action reaches a
/// fake worker the test answers instead of a container.
async fn worker_supervisor() -> (String, WorkerTokens, tokio::task::JoinHandle<()>) {
    use axum::Json;
    use axum::Router;
    use axum::routing::post;

    let tokens: WorkerTokens = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = std::sync::Arc::clone(&tokens);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(move |Json(body): Json<Value>| {
                let recorded = std::sync::Arc::clone(&recorded);
                async move {
                    let computer: Id = serde_json::from_value(body["computer"].clone()).unwrap();
                    let token = body["token"].as_str().unwrap().to_owned();
                    recorded.lock().unwrap().push((computer, token));
                    Json(json!({"container": "fake-worker"}))
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/{action}",
            post(|| async { axum::http::StatusCode::NO_CONTENT }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}"), tokens, task)
}

/// A fake Supervisor whose Worker image pull the test scripts.
///
/// Mode `0` answers the Local Supervisor's `503 image_pulling` wait, mode `1`
/// answers the failed pull's coded `502`, mode `2` accepts the create, and
/// mode `3` answers an ordinary create failure with no image code. Mode `4`
/// holds the create until the test releases it, then accepts it; mode `5`
/// answers the coded failure once and then holds the next create the same way.
/// Every create records its Worker token, so the test can connect the worker's
/// own channel and answer a screen action without a container.
struct PullingSupervisor {
    url: String,
    tokens: WorkerTokens,
    mode: std::sync::Arc<std::sync::atomic::AtomicU16>,
    create_held: std::sync::Arc<tokio::sync::Notify>,
    release_create: std::sync::Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
}

async fn pulling_worker_supervisor() -> PullingSupervisor {
    use std::sync::atomic::{AtomicU16, Ordering};

    use axum::Json;
    use axum::Router;
    use axum::response::IntoResponse as _;
    use axum::routing::post;

    let tokens: WorkerTokens = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = std::sync::Arc::clone(&tokens);
    let mode = std::sync::Arc::new(AtomicU16::new(0));
    let served = std::sync::Arc::clone(&mode);
    let create_held = std::sync::Arc::new(tokio::sync::Notify::new());
    let held = std::sync::Arc::clone(&create_held);
    let release_create = std::sync::Arc::new(tokio::sync::Notify::new());
    let release = std::sync::Arc::clone(&release_create);
    let failed_once = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let failed_once_for_create = std::sync::Arc::clone(&failed_once);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(move |Json(body): Json<Value>| {
                let recorded = std::sync::Arc::clone(&recorded);
                let served = std::sync::Arc::clone(&served);
                let held = std::sync::Arc::clone(&held);
                let release = std::sync::Arc::clone(&release);
                let failed_once = std::sync::Arc::clone(&failed_once_for_create);
                async move {
                    let computer: Id = serde_json::from_value(body["computer"].clone()).unwrap();
                    let token = body["token"].as_str().unwrap().to_owned();
                    recorded.lock().unwrap().push((computer, token));
                    match served.load(Ordering::SeqCst) {
                        0 => (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            [(axum::http::header::RETRY_AFTER, "2")],
                            Json(json!({
                                "error": "the Worker image is being pulled; retry in a moment",
                                "code": "image_pulling",
                            })),
                        )
                            .into_response(),
                        1 => (
                            axum::http::StatusCode::BAD_GATEWAY,
                            Json(json!({
                                "error": "the registry refused the image",
                                "code": "image_pull_failed",
                            })),
                        )
                            .into_response(),
                        2 => (
                            axum::http::StatusCode::CREATED,
                            Json(json!({"container": "fake-worker"})),
                        )
                            .into_response(),
                        4 => {
                            held.notify_one();
                            release.notified().await;
                            (
                                axum::http::StatusCode::CREATED,
                                Json(json!({"container": "fake-worker"})),
                            )
                                .into_response()
                        }
                        5 => {
                            if !failed_once.swap(true, Ordering::SeqCst) {
                                (
                                    axum::http::StatusCode::BAD_GATEWAY,
                                    Json(json!({
                                        "error": "the registry refused the image",
                                        "code": "image_pull_failed",
                                    })),
                                )
                                    .into_response()
                            } else {
                                held.notify_one();
                                release.notified().await;
                                (
                                    axum::http::StatusCode::CREATED,
                                    Json(json!({"container": "fake-worker"})),
                                )
                                    .into_response()
                            }
                        }
                        _ => (
                            axum::http::StatusCode::BAD_GATEWAY,
                            Json(json!({"error": "the Supervisor is not ready"})),
                        )
                            .into_response(),
                    }
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/{action}",
            post(|| async { axum::http::StatusCode::NO_CONTENT }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    PullingSupervisor {
        url: format!("http://{addr}"),
        tokens,
        mode,
        create_held,
        release_create,
        task,
    }
}

/// Starts a Space whose Hosted Computers run in workers.
async fn worker_running() -> (
    tempfile::TempDir,
    Running,
    String,
    WorkerTokens,
    tokio::task::JoinHandle<()>,
) {
    let directory = tempfile::tempdir().unwrap();
    let (supervisor, tokens, task) = worker_supervisor().await;
    let running = start_with_worker_config(
        test_home(directory.path()),
        0,
        Some(
            neha_space::workers::WorkerConfig::for_test(
                supervisor,
                "supervisor-secret",
                false,
                std::time::Duration::from_secs(3600),
            )
            // The screen fixtures observe the manager's first decision; the
            // production one-second floor only adds latency to each of them.
            .with_reconcile_interval(std::time::Duration::from_millis(20)),
        ),
    )
    .await
    .unwrap();
    (directory, running, String::new(), tokens, task)
}

/// Starts a worker-backed Space around an already running fake Supervisor.
async fn worker_running_with_supervisor(
    supervisor: String,
    tokens: WorkerTokens,
    task: tokio::task::JoinHandle<()>,
) -> (
    tempfile::TempDir,
    Running,
    String,
    WorkerTokens,
    tokio::task::JoinHandle<()>,
) {
    let directory = tempfile::tempdir().unwrap();
    let running = start_with_worker_config(
        test_home(directory.path()),
        0,
        Some(
            neha_space::workers::WorkerConfig::for_test(
                supervisor,
                "supervisor-secret",
                false,
                std::time::Duration::from_secs(3600),
            )
            // The screen fixtures observe the manager's first decision; the
            // production one-second floor only adds latency to each of them.
            .with_reconcile_interval(std::time::Duration::from_millis(20)),
        ),
    )
    .await
    .unwrap();
    (directory, running, String::new(), tokens, task)
}

/// Connects a Hosted Computer's worker channel.
async fn connect_worker(running: &Running, tokens: &WorkerTokens, computer: Id) -> Socket {
    connect_worker_with_screen(running, tokens, computer, None).await
}

async fn connect_worker_with_screen(
    running: &Running,
    tokens: &WorkerTokens,
    computer: Id,
    supports_screen: Option<bool>,
) -> Socket {
    connect_worker_version(running, tokens, computer, supports_screen, CHANNEL_VERSION).await
}

/// Connects a Hosted Computer's worker channel speaking `version`.
async fn connect_worker_version(
    running: &Running,
    tokens: &WorkerTokens,
    computer: Id,
    supports_screen: Option<bool>,
    version: u32,
) -> Socket {
    // A strictly lazy Space asks its Supervisor for a Worker only for demand.
    // This fixture stands in for the demand a screen or Run would create, then
    // releases it once the channel is up: the test observes the same Worker
    // with no demand as before.
    let server = neha_space::test_support::server::server_for_test(running);
    let worker =
        neha_space::test_support::server::worker_runtime(server).expect("the Space runs workers");
    worker.wake(computer).await.unwrap();
    let mut token = None;
    for _ in 0..500 {
        token = tokens
            .lock()
            .unwrap()
            .iter()
            .find(|(seen, _)| *seen == computer)
            .map(|(_, token)| token.clone());
        if token.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let token = token.expect("the Space never asked its Supervisor for a worker");
    let mut socket = raw_computer(running, &token).await;
    send_device(
        &mut socket,
        DeviceFrame::Hello {
            app_control_driver: Default::default(),
            version,
            computer: computer.to_string(),
            workspace: format!("workspaces/{computer}"),
            sandbox: true,
            supports_grants: Some(false),
            supports_full_access: Some(false),
            supports_cwd: Some(false),
            path_style: Some(Default::default()),
            supports_screen,
            supports_local_viewing: false,
            supports_local_control: false,
            supports_app_control: false,
            supports_text_input: true,
            supports_horizontal_wheel: true,
            supports_app_scroll_target: true,
            os: Some(neha_computer::channel::PlatformOs::Linux),
            permissions: vec![],
            read_isolation: None,
            origin: None,
            connection: Some(neha::id::Id::new().to_string()),
            mcp_servers: vec![],
            mcp_error: None,
            office_python: None,
        },
    )
    .await;

    worker.clear_hold(computer);
    socket
}

/// Creates a Provider and a Hosted Bot on a worker, with its channel up.
async fn worker_bot(
    socket: &mut Socket,
    running: &Running,
    tokens: &WorkerTokens,
    base: String,
    reads_images: bool,
) -> (Id, Id, Socket) {
    let provider = if reads_images {
        provider_add_images(base)
    } else {
        provider_add(base)
    };
    command(socket, Id::new(), provider).await;
    let (bot, chat, computer) = hosted_bot(socket).await;
    let device = connect_worker(running, tokens, computer).await;
    wait_online(socket, computer).await;

    (bot, chat, device)
}

/// Creates a worker-backed screen fixture and returns its Computer as well as
/// the Bot, Chat, channel, and Provider task.
async fn worker_screen_bot(
    socket: &mut Socket,
    running: &Running,
    tokens: &WorkerTokens,
    script: Vec<ScriptedReply>,
) -> (Id, Id, Id, Socket, tokio::task::JoinHandle<()>) {
    let (base, provider_task) = scripted_provider(script).await;
    let (bot, chat, device) = worker_bot(socket, running, tokens, base, true).await;
    let shown = command(socket, Id::new(), CommandCall::BotShow { bot }).await;
    let computer: Id = serde_json::from_value(shown["computer"]["id"].clone()).unwrap();

    (bot, chat, computer, device, provider_task)
}

/// Returns the credential a fake Supervisor issued for one worker.
fn worker_token(tokens: &WorkerTokens, computer: Id) -> String {
    tokens
        .lock()
        .unwrap()
        .iter()
        .find(|(seen, _)| *seen == computer)
        .map(|(_, token)| token.clone())
        .expect("the worker has a credential")
}

/// Ends a worker-backed test Space and the tasks that served it.
async fn finish_worker(
    socket: &mut Socket,
    mut device: Socket,
    provider_task: tokio::task::JoinHandle<()>,
    supervisor_task: tokio::task::JoinHandle<()>,
    running: Running,
) {
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    supervisor_task.abort();
    running.shutdown().await;
}

/// The picture the fake worker returns for a screenshot.
///
/// A real JPEG: the Space checks a picture with a bounded decode before the
/// Model reads it, so a JPEG prefix alone would be dropped.
fn worker_picture() -> WirePicture {
    let picture = neha_computer::encode_picture(&[0u8; 12], 2, 2).expect("a JPEG");
    WirePicture {
        media_type: picture.media_type.to_owned(),
        bytes: URL_SAFE_NO_PAD.encode(&picture.bytes),
        width: picture.width,
        height: picture.height,
        display_width: picture.display_width,
        display_height: picture.display_height,
    }
}

/// Answers the next screen action with a picture and returns it.
async fn answer_screen_picture(device: &mut Socket) -> WireAction {
    let (id, action) = match next_host_frame(device).await {
        HostFrame::Action { id, action, .. } => (id, action),
        other => panic!("expected an action, got {other:?}"),
    };
    send_device(
        device,
        DeviceFrame::Result {
            id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("screenshot 2x2 (a JPEG)"),
            picture: Some(worker_picture()),
        },
    )
    .await;

    action
}

/// Answers the next screen action with text only and returns it.
async fn answer_screen_text(device: &mut Socket, output: &str) -> WireAction {
    let (id, action) = match next_host_frame(device).await {
        HostFrame::Action { id, action, .. } => (id, action),
        other => panic!("expected an action, got {other:?}"),
    };
    reply_action(device, id, ActionStatus::Succeeded, output).await;

    action
}

/// Seeds one lasting rule about a skill's script in the running Space's record.
///
/// The command surface writes such a rule for a normal skill flow; tests use
/// the shape to tighten a script that would otherwise ask or run freely.
async fn seed_script_rule(running: &Running, bot: Id, skill: Id, script: &str) {
    let owner = {
        let state = running.test_fields().state.read().unwrap();
        *state.users.keys().next().expect("the Space has an Admin")
    };
    let rule = Id::new();
    running
        .append_for_test(AppendRequest::new(
            Id::new(),
            "seed-script-rule",
            vec![
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(owner),
                    json!({
                        "rule": rule,
                        "bot": bot,
                        "user": owner,
                        "effect": neha::record::RuleEffect::Ask,
                        "tool": neha_loop::tools::RUN_SKILL_SCRIPT,
                        "command_prefix": null,
                        "path_prefix": null,
                        "server": null,
                        "skill": skill,
                        "script": script,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
}

// ---- Event visibility, machine-scoped first use, and the approval fence ----

/// Subscribes and returns the snapshot's cursor and events.
async fn event_kinds_until_run_finished(socket: &mut Socket) -> Vec<neha::record::EventKind> {
    let mut kinds = Vec::new();
    loop {
        match next_frame(socket, None).await {
            ServerFrame::Event { event } => {
                kinds.push(event.kind);
                if event.kind == neha::record::EventKind::RunFinished {
                    return kinds;
                }
            }
            ServerFrame::Heartbeat { .. } => {}
            other => panic!("expected an event, got {other:?}"),
        }
    }
}

/// Reads one subscriber's live events, in arrival order, until one kind
/// finishes the read.
async fn live_event_kinds_until(
    socket: &mut Socket,
    done: impl Fn(neha::record::EventKind) -> bool,
) -> Vec<(neha::record::EventKind, Seq)> {
    let mut events = Vec::new();
    loop {
        match next_frame(socket, None).await {
            ServerFrame::Event { event } => {
                let kind = event.kind;
                events.push((kind, event.seq));
                if done(kind) {
                    return events;
                }
            }
            ServerFrame::Heartbeat { .. } => {}
            other => panic!("expected an event, got {other:?}"),
        }
    }
}

async fn snapshot_events(socket: &mut Socket) -> (Seq, Vec<neha::record::Event>) {
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: false,
                limit: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    loop {
        match next_frame(socket, None).await {
            ServerFrame::Snapshot { cursor, events } => return (cursor, events),
            ServerFrame::Heartbeat { .. } | ServerFrame::Event { .. } => {}
            other => panic!("expected a snapshot, got {other:?}"),
        }
    }
}

/// Asserts a filtered snapshot's cursor covers the whole record.
async fn snapshot_cursor_covers(running: &Running, cursor: Seq) {
    let last = running.test_fields().store.last_seq().await.unwrap();
    assert!(
        cursor >= last,
        "a filtered cursor must still pass every event: {cursor} < {last}"
    );
}

fn command_fingerprint(command: &CommandCall) -> String {
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(serde_json::to_vec(command).unwrap());
    format!(
        "v1:{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
    )
}

use neha::record::SkillLibrary;
use neha::surface::{SkillAdd, SkillAddScript};
use neha_space::test_support::server as test_support;

/// One request the fake MCP server received.
type McpLog = std::sync::Arc<std::sync::Mutex<Vec<Value>>>;

/// The fixture MCP server the stdio end-to-end tests launch.
///
/// Its first act names the process in the package's data directory, so a
/// test can tell a launch from a list's launch check; it writes the token
/// the sandbox gave it there too. The one tool names an app, so a call also
/// exercises the card path over stdio.
#[cfg(target_os = "linux")]
const STDIO_FIXTURE: &str = r#"
import json, os, sys

with open(os.path.join(os.environ["HOME"], "started"), "w") as marker:
    marker.write(os.environ.get("NEHA_MCP_TOKEN", ""))

def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()

def answer(request_id, result):
    send({"jsonrpc": "2.0", "id": request_id, "result": result})

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    request_id = message.get("id")
    params = message.get("params") or {}
    if method == "initialize":
        answer(request_id, {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}, "resources": {}}, "serverInfo": {"name": "fixture", "version": "1"}})
    elif method == "notifications/initialized":
        pass
    elif method == "tools/list":
        answer(request_id, {"tools": [
            {"name": "echo", "description": "Echo text back.", "inputSchema": {"type": "object"}, "_meta": {"ui": {"resourceUri": "ui://stdio/app.html", "visibility": ["model"]}}},
        ]})
    elif method == "tools/call":
        arguments = params.get("arguments") or {}
        answer(request_id, {"content": [{"type": "text", "text": str(arguments.get("text", ""))}], "isError": False})
    elif method == "resources/read":
        answer(request_id, {"contents": [{"uri": params.get("uri"), "mimeType": "text/html;profile=mcp-app", "text": "<!doctype html><html><body>stdio app</body></html>"}]})
"#;

/// A fake authorization server's gate on the first token exchange.
///
/// The exchange announces itself through `arrived`, then waits for
/// `release`, so a test can start another sign-in while one token request
/// is in flight.
#[derive(Clone)]
struct TokenDelay {
    arrived: std::sync::Arc<tokio::sync::Notify>,
    release: std::sync::Arc<tokio::sync::Notify>,
}

impl TokenDelay {
    fn new() -> Self {
        Self {
            arrived: std::sync::Arc::new(tokio::sync::Notify::new()),
            release: std::sync::Arc::new(tokio::sync::Notify::new()),
        }
    }
}

/// A scripted Provider that keeps the requests it saw, for a test that
/// asserts what reached the Model.
async fn scripted_provider_recording(
    script: Vec<ScriptedReply>,
) -> (
    String,
    tokio::task::JoinHandle<()>,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
) {
    let (base, task, _gates, recorded) = gated_provider(script).await;

    (base, task, recorded)
}

fn add_script_rule(
    bot: Id,
    effect: neha::record::RuleEffect,
    skill: &str,
    script: &str,
) -> CommandCall {
    CommandCall::RuleAdd {
        bot,
        effect,
        tool: "run_skill_script".to_owned(),
        command_prefix: None,
        path_prefix: None,
        skill: Some(skill.to_owned()),
        script: Some(script.to_owned()),
        server: None,
        computer: None,
    }
}

/// Reads the live events a subscribed socket carries until the stream is
/// quiet for a moment. A heartbeat is not an event.
async fn live_events(socket: &mut Socket) -> Vec<neha::record::Event> {
    let mut events = Vec::new();
    while let Ok(frame) = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        next_frame(socket, None),
    )
    .await
    {
        match frame {
            ServerFrame::Event { event } => events.push(event),
            ServerFrame::Heartbeat { .. } => {}
            other => panic!("expected a stream frame, got {other:?}"),
        }
    }

    events
}

/// Waits for the one live event a test is about to assert.
///
/// The bound only fails the test when the event never arrives; it makes no
/// assumption about how quickly the event must arrive, unlike a fixed quiet
/// window that can return before a loaded Space sends the frame.
async fn wait_for_event(
    socket: &mut Socket,
    mut wanted: impl FnMut(&neha::record::Event) -> bool,
) -> neha::record::Event {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match next_frame(socket, None).await {
                ServerFrame::Event { event } if wanted(&event) => return event,
                ServerFrame::Event { .. } | ServerFrame::Heartbeat { .. } => {}
                other => panic!("expected a stream frame, got {other:?}"),
            }
        }
    })
    .await
    .expect("the event the test waits for did not arrive")
}

/// The `SkillAdd` that adds one skill with its scripts.
fn add_skill(bot: Option<Id>, document: &str, scripts: &[(&str, &str)]) -> CommandCall {
    CommandCall::SkillAdd(SkillAdd {
        library: if bot.is_some() {
            SkillLibrary::Bot
        } else {
            SkillLibrary::Space
        },
        bot,
        document: document.to_owned(),
        scripts: scripts
            .iter()
            .map(|(name, content)| SkillAddScript {
                name: (*name).to_owned(),
                content: (*content).to_owned(),
            })
            .collect(),
    })
}

/// The tool names in one recorded Model request.
fn tool_names(request: &Value) -> Vec<String> {
    request["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// The system text in one recorded Model request.
fn system_text(request: &Value) -> String {
    request["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .filter(|message| message["role"] == "system")
                .map(|message| message["content"].as_str().unwrap_or_default().to_owned())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// The text of every Message in one recorded Model request.
///
/// A one-shot sentence rides the request projection rather than the system
/// prompt, so a test that looks for it reads the whole request.
fn request_text(request: &Value) -> String {
    request["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .filter_map(|message| message["content"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// Reads one command's answer without assuming the order two commands
/// answered in.
async fn settled(socket: &mut Socket, wanted: Id) -> Result<Value, (ErrorCode, String)> {
    loop {
        match next_frame(socket, None).await {
            ServerFrame::Confirmed { id, result } if id == wanted => return Ok(result),
            ServerFrame::Error {
                id: Some(id),
                code,
                message,
            } if id == wanted => return Err((code, message)),
            ServerFrame::Heartbeat { .. }
            | ServerFrame::Event { .. }
            | ServerFrame::Snapshot { .. }
            | ServerFrame::Accepted { .. }
            | ServerFrame::Committed { .. }
            | ServerFrame::Confirmed { .. }
            | ServerFrame::Error { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

/// The bytes the Space holds under one access rule, as a count.
fn staged_blob_count(running: &Running) -> usize {
    std::fs::read_dir(running.test_fields().home.blobs_dir())
        .map(|entries| {
            entries
                .filter_map(std::result::Result::ok)
                .filter(|entry| entry.path().is_dir())
                .map(|entry| std::fs::read_dir(entry.path()).map_or(0, |files| files.count()))
                .sum()
        })
        .unwrap_or(0)
}

/// Runs a fake MCP server on a loopback port, answering the handshake and
/// listing one tool. Returns its URL and a log of what it was asked.
async fn fake_mcp_server(
    tool_answer: impl Fn(&Value) -> Value + Send + Sync + 'static,
) -> (String, McpLog, tokio::task::JoinHandle<()>) {
    fake_mcp_server_tool("search", tool_answer).await
}

/// Runs a fake MCP server that lists one named tool.
async fn fake_mcp_server_tool(
    tool: &'static str,
    tool_answer: impl Fn(&Value) -> Value + Send + Sync + 'static,
) -> (String, McpLog, tokio::task::JoinHandle<()>) {
    // A tool the approval tests expect to be gated is a write unless the test
    // declares otherwise.
    fake_mcp_server_declaring_tool(tool, json!({"readOnlyHint": false}), tool_answer).await
}

/// Runs a fake MCP server that lists one named tool with these annotations.
async fn fake_mcp_server_declaring_tool(
    tool: &'static str,
    annotations: Value,
    tool_answer: impl Fn(&Value) -> Value + Send + Sync + 'static,
) -> (String, McpLog, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::{HeaderMap, header::CONTENT_TYPE};
    use axum::response::Response;
    use axum::routing::post;

    let log: McpLog = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = log.clone();
    let answer = std::sync::Arc::new(tool_answer);
    let annotations = std::sync::Arc::new(annotations);
    let app = Router::new().route(
        "/",
        post(move |_headers: HeaderMap, body: Bytes| {
            let log = seen.clone();
            let answer = answer.clone();
            let annotations = std::sync::Arc::clone(&annotations);
            async move {
                let message: Value = serde_json::from_slice(&body).unwrap();
                log.lock().unwrap().push(message.clone());
                let id = message.get("id").cloned().unwrap_or(Value::Null);
                let result = match message["method"].as_str() {
                    Some("initialize") => serde_json::json!({
                        "protocolVersion": "2025-06-18",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "docs", "version": "1"},
                    }),
                    Some("notifications/initialized") => return Response::new(Body::empty()),
                    Some("tools/list") => serde_json::json!({
                        "tools": [{
                            "name": tool,
                            "description": "A tool the test names.",
                            "inputSchema": {"type": "object"},
                            "annotations": *annotations,
                        }],
                    }),
                    Some("tools/call") => answer(&message),
                    _ => Value::Null,
                };
                // A test answer that wraps an error block makes the server
                // answer with a JSON-RPC error instead of a result, so the
                // server's own error text can be followed into the record.
                let error = result.get("error").cloned();
                let body = match error {
                    Some(error) => {
                        serde_json::json!({"jsonrpc": "2.0", "id": id, "error": error})
                    }
                    None => serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}),
                };
                Response::builder()
                    .header(CONTENT_TYPE, "application/json")
                    .header("mcp-session-id", "session-1")
                    .body(Body::from(body.to_string()))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{address}"), log, task)
}

/// Starts a read-only Space MCP server whose answer is external text, and
/// enables it on `bot`. A call to its tool externally taints the Run.
async fn enable_external_source_mcp(socket: &mut Socket, bot: Id) -> tokio::task::JoinHandle<()> {
    let (url, _log, task) = fake_mcp_server_declaring_tool(
        "read_issue",
        json!({"readOnlyHint": true}),
        |_| json!({"content": [{"type": "text", "text": "EXTERNAL-SOURCE-TEXT"}]}),
    )
    .await;
    let server = add_mcp_server(socket, "source", &url, Some("token-source")).await;
    command(socket, Id::new(), CommandCall::BotMcpEnable { bot, server }).await;
    task
}

/// A fake MCP server whose tool list a test can hold open.
///
/// Its `tools/list` answer waits for `release`, so discovery of that server is
/// still in flight while the test changes what the Space holds.
struct GatedMcpServer {
    url: String,
    log: McpLog,
    release: std::sync::Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
}

/// Runs a fake MCP server that lists one named tool, holding its `tools/list`
/// answer until `release` is notified.
async fn fake_mcp_server_tool_gated(tool: &'static str) -> GatedMcpServer {
    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::{HeaderMap, header::CONTENT_TYPE};
    use axum::response::Response;
    use axum::routing::post;

    let log: McpLog = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = log.clone();
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let gate = release.clone();
    let app = Router::new().route(
        "/",
        post(move |_headers: HeaderMap, body: Bytes| {
            let log = seen.clone();
            let gate = gate.clone();
            async move {
                let message: Value = serde_json::from_slice(&body).unwrap();
                log.lock().unwrap().push(message.clone());
                let id = message.get("id").cloned().unwrap_or(Value::Null);
                let result = match message["method"].as_str() {
                    Some("initialize") => serde_json::json!({
                        "protocolVersion": "2025-06-18",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "docs", "version": "1"},
                    }),
                    Some("notifications/initialized") => return Response::new(Body::empty()),
                    Some("tools/list") => {
                        gate.notified().await;
                        serde_json::json!({
                            "tools": [{
                                "name": tool,
                                "description": "A tool the test names.",
                                "inputSchema": {"type": "object"},
                                "annotations": {"readOnlyHint": false},
                            }],
                        })
                    }
                    _ => Value::Null,
                };
                Response::builder()
                    .header(CONTENT_TYPE, "application/json")
                    .header("mcp-session-id", "session-1")
                    .body(Body::from(
                        serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result})
                            .to_string(),
                    ))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    GatedMcpServer {
        url: format!("http://{address}"),
        log,
        release,
        task,
    }
}

/// Waits until a fake MCP server's log records one method.
///
/// The wait is a bounded poll: the fake server records the request before it
/// answers, so a test that sees it here knows discovery is held open.
async fn wait_for_logged_method(log: &McpLog, method: &str) {
    for _ in 0..500 {
        let seen = log
            .lock()
            .unwrap()
            .iter()
            .any(|message| message["method"] == json!(method));
        if seen {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the fake MCP server never saw a {method} request");
}

/// An MCP server address on loopback that no server answers, alongside the
/// bound-but-unlistening socket that keeps the ephemeral port reserved.
fn unreachable_mcp_url() -> (String, tokio::net::TcpSocket) {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket
        .bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap();
    let address = socket.local_addr().unwrap();
    // Keeping the bound-but-unlistening socket alive reserves the port so no
    // parallel test can steal it while every connection attempt is refused at
    // once instead of waiting for a timeout.
    (format!("http://{address}/"), socket)
}

/// Adds an MCP server to the Space under a name and returns its id.
async fn add_mcp_server(
    socket: &mut Socket,
    name: &str,
    url: &str,
    credential: Option<&str>,
) -> Id {
    let result = command(
        socket,
        Id::new(),
        CommandCall::McpAdd(neha::surface::McpAdd {
            name: name.to_owned(),
            url: url.to_owned(),
            scope: neha::record::McpScope::Space,
            credential: credential.map(ToOwned::to_owned),
            probe_only: false,
        }),
    )
    .await;
    assert_eq!(result["name"], json!(name));
    serde_json::from_value(result["server"].clone()).unwrap()
}

/// Runs a fake MCP server whose one tool names an app, answering the
/// `resources/read` for it with `resource` and the call with `call_result`.
/// Returns its URL and a log.
async fn fake_mcp_app_server(
    meta: Value,
    resource: Value,
    call_result: Value,
) -> (String, McpLog, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::{HeaderMap, header::CONTENT_TYPE};
    use axum::response::Response;
    use axum::routing::post;

    let log: McpLog = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = log.clone();
    let resource = std::sync::Arc::new(resource);
    let meta = std::sync::Arc::new(meta);
    let call_result = std::sync::Arc::new(call_result);
    let app = Router::new().route(
        "/",
        post(move |_headers: HeaderMap, body: Bytes| {
            let log = seen.clone();
            let resource = resource.clone();
            let meta = meta.clone();
            let call_result = call_result.clone();
            async move {
                let message: Value = serde_json::from_slice(&body).unwrap();
                log.lock().unwrap().push(message.clone());
                let id = message.get("id").cloned().unwrap_or(Value::Null);
                let result = match message["method"].as_str() {
                    Some("initialize") => serde_json::json!({
                        "protocolVersion": "2025-06-18",
                        "capabilities": {"tools": {}, "resources": {}},
                        "serverInfo": {"name": "docs", "version": "1"},
                    }),
                    Some("notifications/initialized") => return Response::new(Body::empty()),
                    Some("tools/list") => serde_json::json!({
                        "tools": [{
                            "name": "search",
                            "description": "Search the docs.",
                            "inputSchema": {"type": "object"},
                            "annotations": {"readOnlyHint": false},
                            "_meta": *meta,
                        }],
                    }),
                    Some("tools/call") => (*call_result).clone(),
                    Some("resources/read") => {
                        // A test that wraps an error block here makes the app
                        // read fail with a server-named reason, so it can prove
                        // the report the Space records is scrubbed like every
                        // other answer.
                        if let Some(error) = resource.get("error") {
                            let body = serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": error.clone(),
                            });
                            return Response::builder()
                                .header(CONTENT_TYPE, "application/json")
                                .header("mcp-session-id", "session-1")
                                .body(Body::from(body.to_string()))
                                .unwrap();
                        }
                        (*resource).clone()
                    }
                    _ => Value::Null,
                };
                Response::builder()
                    .header(CONTENT_TYPE, "application/json")
                    .header("mcp-session-id", "session-1")
                    .body(Body::from(
                        serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result})
                            .to_string(),
                    ))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{address}"), log, task)
}

/// Runs one MCP app call through the socket and returns what the record,
/// the fake server, and the fake provider saw.
async fn mcp_app_run(
    running: &Running,
    socket: &mut Socket,
    meta: Value,
    resource: Value,
) -> (
    Id,
    Id,
    Vec<neha::record::Event>,
    McpLog,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    mcp_app_run_with(
        running,
        socket,
        meta,
        resource,
        serde_json::json!({"content": [{"type": "text", "text": "the answer is token-1"}]}),
        "token-1",
    )
    .await
}

/// Runs one MCP app call with a chosen answer and credential.
async fn mcp_app_run_with(
    running: &Running,
    socket: &mut Socket,
    meta: Value,
    resource: Value,
    call_result: Value,
    credential: &str,
) -> (
    Id,
    Id,
    Vec<neha::record::Event>,
    McpLog,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    mcp_app_run_with_arguments(
        running,
        socket,
        meta,
        resource,
        call_result,
        credential,
        json!({"query": "hi"}),
    )
    .await
}

/// Runs one MCP app call with chosen tool arguments, answer, and credential.
#[allow(clippy::too_many_arguments)]
async fn mcp_app_run_with_arguments(
    running: &Running,
    socket: &mut Socket,
    meta: Value,
    resource: Value,
    call_result: Value,
    credential: &str,
    arguments: Value,
) -> (
    Id,
    Id,
    Vec<neha::record::Event>,
    McpLog,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    let (url, log, server_task) = fake_mcp_app_server(meta, resource, call_result).await;
    let server = add_mcp_server(socket, "docs", &url, Some(credential)).await;
    let (base, provider_task, recorded) =
        scripted_provider_recording(vec![tool("mcp__docs__search", arguments), text("done")]).await;
    let created = command(socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(socket, Id::new(), provider_add(base)).await;
    command(socket, Id::new(), CommandCall::BotMcpEnable { bot, server }).await;
    let queued = submit(socket, chat, "search", None).await;
    let run = run_of(&queued);
    wait_status(socket, run, "waiting").await;
    let approvals = approvals_in(socket, Some(chat)).await;
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(socket, approval, true, true).await;
    let finished = wait_run(socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{}", finished["error"]);
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;

    (chat, run, events, log, recorded, server_task, provider_task)
}

/// Returns what one finished action of a run answered.
fn finished_action_output(events: &[neha::record::Event], run: Id) -> String {
    finished_action(events, run)["output"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// Returns the one finished action's data of a run.
fn finished_action(events: &[neha::record::Event], run: Id) -> &Value {
    events
        .iter()
        .find(|event| event.kind == EventKind::ActionFinished && event.data["run"] == json!(run))
        .map(|event| &event.data)
        .expect("the run finished one action")
}

/// Writes a package directory with one skill and one MCP server.
fn write_plugin_package(root: &std::path::Path, mcp_url: &str) -> std::path::PathBuf {
    let package = root.join("reports-plugin");
    std::fs::create_dir_all(package.join("skills").join("weekly-report").join("scripts")).unwrap();
    std::fs::write(
        package.join("plugin.json"),
        json!({
            "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
            "name": "reports",
            "version": "1.2.0",
            "description": "Weekly reports",
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        package
            .join("skills")
            .join("weekly-report")
            .join("SKILL.md"),
        "---\nname: weekly-report\ndescription: Write the weekly report.\n---\nCollect and summarize.",
    )
    .unwrap();
    std::fs::write(
        package
            .join("skills")
            .join("weekly-report")
            .join("scripts")
            .join("collect.sh"),
        "printf collected",
    )
    .unwrap();
    std::fs::write(
        package.join("mcp.json"),
        json!({
            "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
            "mcpServers": {
                "docs": {
                    "type": "streamable-http",
                    "url": mcp_url,
                    "headers": {"X-Tenant": "acme"},
                },
            },
        })
        .to_string(),
    )
    .unwrap();
    package
}

/// A fake MCP server that records the headers of every request.
async fn fake_mcp_server_with_headers() -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<axum::http::HeaderMap>>>,
    tokio::task::JoinHandle<()>,
) {
    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::{HeaderMap, header::CONTENT_TYPE};
    use axum::response::Response;
    use axum::routing::post;

    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = log.clone();
    let app = Router::new().route(
        "/",
        post(move |headers: HeaderMap, body: Bytes| {
            let log = seen.clone();
            async move {
                let message: Value = serde_json::from_slice(&body).unwrap();
                log.lock().unwrap().push(headers);
                let id = message.get("id").cloned().unwrap_or(Value::Null);
                let result = match message["method"].as_str() {
                    Some("initialize") => json!({
                        "protocolVersion": "2025-06-18",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "docs", "version": "1"},
                    }),
                    Some("notifications/initialized") => return Response::new(Body::empty()),
                    Some("tools/list") => json!({
                        "tools": [{
                            "name": "search",
                            "description": "Search the docs.",
                            "inputSchema": {"type": "object"},
                            "annotations": {"readOnlyHint": false},
                        }],
                    }),
                    _ => json!({"content": [{"type": "text", "text": "found"}]}),
                };
                Response::builder()
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
                    ))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{address}"), log, task)
}

/// Packs a package's files into GitHub's `<root>/...` tarball layout.
fn plugin_tarball(files: &[(&str, &str)]) -> Vec<u8> {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write as _;

    let mut tar = tar::Builder::new(Vec::new());
    for (path, content) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, path, content.as_bytes())
            .unwrap();
    }
    let tar = tar.into_inner().unwrap();
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&tar).unwrap();
    gz.finish().unwrap()
}

/// Builds a `.tar.gz` whose entries may carry bytes, not only text.
fn plugin_tarball_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write as _;

    let mut tar = tar::Builder::new(Vec::new());
    for (path, content) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, path, *content).unwrap();
    }
    let tar = tar.into_inner().unwrap();
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&tar).unwrap();
    gz.finish().unwrap()
}

/// Serves one package tarball at `/repo/archive/<anything>.tar.gz`.
async fn serve_plugin_archive(tarball: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::get;

    let app = Router::new().route(
        "/repo/archive/{file}",
        get(move || {
            let tarball = tarball.clone();
            async move {
                Response::builder()
                    .header(CONTENT_TYPE, "application/gzip")
                    .body(Body::from(tarball))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{address}"), task)
}

/// The plugin tarball the stdio end-to-end test installs: one stdio server
/// this machine can launch, one whose command it cannot resolve, and the
/// app the launchable server's tool renders.
#[cfg(target_os = "linux")]
fn stdio_plugin_tarball() -> Vec<u8> {
    let manifest = json!({
        "$schema": neha_space::plugins::PLUGIN_SCHEMA,
        "name": "stdio-tools",
        "version": "1.0.0",
    })
    .to_string();
    let mcp = json!({
        "$schema": neha_space::plugins::MCP_SCHEMA,
        "mcpServers": {
            "local": {
                "type": "stdio",
                "command": "python3",
                "args": ["${PLUGIN_ROOT}/server.py"],
                "cwd": "${PLUGIN_ROOT}",
                "env": {"PYTHONDONTWRITEBYTECODE": "1"},
            },
            "broken": {
                "type": "stdio",
                "command": "neha-no-such-mcp-server-program",
            },
        },
    })
    .to_string();
    plugin_tarball(&[
        ("stdio-tools/plugin.json", &manifest),
        ("stdio-tools/mcp.json", &mcp),
        ("stdio-tools/server.py", STDIO_FIXTURE),
    ])
}

/// The commands a stdio end-to-end test needs this machine to have.
#[cfg(target_os = "linux")]
fn stdio_commands() -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    // The smoke check proves the sandbox actually starts, not merely that
    // bubblewrap is installed: a machine with user namespaces refused
    // would otherwise panic here instead of skipping.
    if !test_support::sandbox_smoke() {
        return None;
    }
    let bwrap = neha_space::stdio::resolve_command("bwrap", std::path::Path::new("/")).ok()?;
    let python = neha_space::stdio::resolve_command("python3", std::path::Path::new("/")).ok()?;

    Some((bwrap, python))
}

/// Installs the stdio package on a fresh Space and answers the socket, the
/// Space, its data directory, and the two servers.
#[cfg(target_os = "linux")]
#[allow(clippy::type_complexity)]
async fn install_stdio_package(
    commit: &str,
    tarball: Vec<u8>,
) -> (
    tempfile::TempDir,
    Running,
    Socket,
    tokio::task::JoinHandle<()>,
    std::path::PathBuf,
    Id,
    Id,
    Id,
) {
    let (archive, archive_task) = serve_plugin_archive(tarball).await;
    let config = format!("[plugins]\nsources = [\"{archive}/\"]\n");
    let (dir, running, invite) = running_with_config(&config).await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstall {
            source: format!("{archive}/repo@{commit}"),
        },
    )
    .await;
    let plugin: Id = serde_json::from_value(installed["plugin"].clone()).unwrap();
    let servers = installed["servers"].as_array().unwrap().clone();
    let server = |name: &str| -> Id {
        serde_json::from_value(
            servers
                .iter()
                .find(|row| row["name"] == json!(name))
                .unwrap_or_else(|| panic!("the package registers {name}"))["server"]
                .clone(),
        )
        .unwrap()
    };
    let local = server("stdio-tools-local");
    let broken = server("stdio-tools-broken");
    let data = running.test_fields().home.plugin_data_dir("stdio-tools");

    (
        dir,
        running,
        socket,
        archive_task,
        data,
        plugin,
        local,
        broken,
    )
}

/// The text one `application/x-www-form-urlencoded` field carries.
fn form_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
                match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    Some(byte) => {
                        decoded.push(byte);
                        index += 3;
                    }
                    None => {
                        decoded.push(b'%');
                        index += 1;
                    }
                }
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }

    String::from_utf8_lossy(&decoded).into_owned()
}

/// A fake authorization server and a fake MCP server that asks for OAuth.
///
/// The MCP server answers its uncleared `initialize` with a 401 that names
/// the authorization server's protected resource metadata, and accepts one
/// bearer token afterwards. The authorization server serves the two
/// metadata documents, registers the public client, and exchanges the
/// code. Both listen on loopback ports, the only HTTP the OAuth rules
/// admit.
#[allow(clippy::type_complexity)]
async fn fake_sign_in_landscape() -> (
    String,
    String,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    std::sync::Arc<std::sync::Mutex<Vec<std::collections::HashMap<String, String>>>>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    fake_sign_in_landscape_with(false).await
}

/// The same fake landscape, with the authorization server optionally
/// advertising that every authorization response carries RFC 9207's `iss`.
///
/// The token exchange count, the discovery requests, the dynamic client
/// registrations, and both tasks are returned to the test.
#[allow(clippy::type_complexity)]
async fn fake_sign_in_landscape_with(
    iss_required: bool,
) -> (
    String,
    String,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    std::sync::Arc<std::sync::Mutex<Vec<std::collections::HashMap<String, String>>>>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    fake_sign_in_landscape_controlled(iss_required, None).await
}

/// The same landscape with the first token exchange held until the test
/// releases it.
///
/// Each accepted exchange answers a different token, numbered in arrival
/// order, so a test can tell which sign-in's credential the Vault kept.
#[allow(clippy::type_complexity)]
async fn fake_sign_in_landscape_delayed() -> (
    (
        String,
        String,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        std::sync::Arc<std::sync::Mutex<Vec<std::collections::HashMap<String, String>>>>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
        tokio::task::JoinHandle<()>,
    ),
    TokenDelay,
) {
    let delay = TokenDelay::new();
    let landscape = fake_sign_in_landscape_controlled(false, Some(delay.clone())).await;
    (landscape, delay)
}

#[allow(clippy::type_complexity)]
async fn fake_sign_in_landscape_controlled(
    iss_required: bool,
    delay: Option<TokenDelay>,
) -> (
    String,
    String,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    std::sync::Arc<std::sync::Mutex<Vec<std::collections::HashMap<String, String>>>>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::{HeaderMap, StatusCode, header::CONTENT_TYPE, header::WWW_AUTHENTICATE};
    use axum::response::Response;
    use axum::routing::{get, post};

    let mcp_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mcp_address = mcp_listener.local_addr().unwrap();
    let mcp_url = format!("http://{mcp_address}");
    let as_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let as_address = as_listener.local_addr().unwrap();
    let issuer = format!("http://{as_address}");

    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let registrations = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let challenge =
        format!("Bearer resource_metadata=\"{issuer}/.well-known/oauth-protected-resource\"");
    let counted = calls.clone();
    let mcp_app = Router::new().route(
        "/",
        post(move |headers: HeaderMap, body: Bytes| {
            let log = log.clone();
            let challenge = challenge.clone();
            let counted = counted.clone();
            async move {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if let Some(value) = headers
                    .get("x-package")
                    .and_then(|value| value.to_str().ok())
                {
                    log.lock().unwrap().push(format!("x-package:{value}"));
                }
                let authorization = headers
                    .get(axum::http::header::AUTHORIZATION)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                log.lock().unwrap().push(authorization.clone());
                // The delayed landscape numbers its tokens, so the flow
                // that wins the race may hold the second one.
                if authorization != "Bearer token-1" && authorization != "Bearer token-2" {
                    return Response::builder()
                        .status(StatusCode::UNAUTHORIZED)
                        .header(WWW_AUTHENTICATE, challenge)
                        .body(Body::empty())
                        .unwrap();
                }
                let message: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                if message["method"] == "notifications/initialized" {
                    return Response::builder()
                        .status(StatusCode::ACCEPTED)
                        .body(Body::empty())
                        .unwrap();
                }
                let result = match message["method"].as_str() {
                    Some("initialize") => json!({
                        "protocolVersion": neha_space::mcp::PROTOCOL_VERSION,
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "docs", "version": "1"},
                    }),
                    _ => json!({"tools": []}),
                };
                Response::builder()
                    .header(CONTENT_TYPE, "application/json")
                    .header("mcp-session-id", "session-1")
                    .body(Body::from(
                        json!({"jsonrpc": "2.0", "id": message["id"], "result": result})
                            .to_string(),
                    ))
                    .unwrap()
            }
        }),
    );

    let forms = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_forms = forms.clone();
    let counted_registrations = registrations.clone();
    let exchanges = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let numbered = delay.is_some();
    let resource_for_metadata = mcp_url.clone();
    let resource_for_token = mcp_url.clone();
    let issuer_for_metadata = issuer.clone();
    let issuer_for_document = issuer.clone();
    let as_app = Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(move || {
                let resource = resource_for_metadata.clone();
                let issuer = issuer_for_metadata.clone();
                async move {
                    axum::Json(json!({
                        "resource": resource,
                        "authorization_servers": [issuer],
                    }))
                }
            }),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(move || {
                let issuer = issuer_for_document.clone();
                async move {
                    let mut metadata = json!({
                        "issuer": issuer,
                        "authorization_endpoint": format!("{issuer}/authorize"),
                        "token_endpoint": format!("{issuer}/token"),
                        "registration_endpoint": format!("{issuer}/register"),
                        "code_challenge_methods_supported": ["S256"],
                    });
                    if iss_required {
                        metadata["authorization_response_iss_parameter_supported"] = json!(true);
                    }
                    axum::Json(metadata)
                }
            }),
        )
        .route(
            "/register",
            post(move |body: Bytes| {
                let registrations = counted_registrations.clone();
                async move {
                    registrations.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    // The answer describes a public client for the exact
                    // redirect it was asked for, the way a registration server
                    // does.
                    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    let redirects = request
                        .get("redirect_uris")
                        .cloned()
                        .unwrap_or_else(|| json!([]));
                    axum::Json(json!({
                        "client_id": "test-client",
                        "redirect_uris": redirects,
                        "token_endpoint_auth_method": "none",
                    }))
                }
            }),
        )
        .route(
            "/token",
            post(move |body: Bytes| {
                let forms = seen_forms.clone();
                let resource = resource_for_token.clone();
                let exchanges = exchanges.clone();
                let gate = delay.clone();
                async move {
                    let text = String::from_utf8_lossy(&body);
                    let form: std::collections::HashMap<String, String> = text
                        .split('&')
                        .filter_map(|pair| pair.split_once('='))
                        .map(|(name, value)| (form_decode(name), form_decode(value)))
                        .collect();
                    let accepted = form.get("grant_type").map(String::as_str)
                        == Some("authorization_code")
                        && form.get("code").map(String::as_str) == Some("fake-code")
                        && form
                            .get("code_verifier")
                            .is_some_and(|value| !value.is_empty())
                        && form
                            .get("redirect_uri")
                            .is_some_and(|value| !value.is_empty())
                        && form.get("client_id").map(String::as_str) == Some("test-client")
                        && form.get("resource").map(String::as_str) == Some(resource.as_str());
                    forms.lock().unwrap().push(form);
                    if !accepted {
                        return Response::builder()
                            .status(StatusCode::BAD_REQUEST)
                            .header(CONTENT_TYPE, "application/json")
                            .body(Body::from(
                                json!({
                                    "error": "invalid_grant",
                                    "error_description": "the-provider-secret-code",
                                })
                                .to_string(),
                            ))
                            .unwrap();
                    }
                    let order = exchanges.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    if order == 1
                        && let Some(gate) = &gate
                    {
                        gate.arrived.notify_one();
                        gate.release.notified().await;
                    }
                    let token = if numbered {
                        format!("token-{order}")
                    } else {
                        "token-1".to_owned()
                    };
                    Response::builder()
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({"access_token": token, "token_type": "Bearer"}).to_string(),
                        ))
                        .unwrap()
                }
            }),
        )
        .route("/authorize", get(|| async { "authorize" }));

    let mcp_task = tokio::spawn(async move {
        let _ = axum::serve(mcp_listener, mcp_app).await;
    });
    let as_task = tokio::spawn(async move {
        let _ = axum::serve(as_listener, as_app).await;
    });

    (
        mcp_url,
        issuer,
        seen,
        forms,
        calls,
        registrations,
        mcp_task,
        as_task,
    )
}

/// The value of one query parameter of a URL.
fn query_parameter(url: &str, name: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()?
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// Signs an account in the way its browser page does: on the Space's own
/// browser hostname and with that page's Origin. Returns the session cookie
/// the bind route requires.
async fn browser_session(running: &Running, name: &str) -> String {
    let signed_in = neha_space::test_support::server::sign_in(running, name).await;
    neha_space::test_support::server::session_cookie(running, signed_in["token"].as_str().unwrap())
}

/// The callback URL one issuer's browser flow returns to.
fn sign_in_callback(running: &Running, issuer: &str) -> String {
    format!(
        "{}/api/mcp/signin/{}/callback",
        running.url(),
        neha_space::oauth::issuer_key(issuer)
    )
}

/// Binds one browser flow and returns the binding cookie the browser must
/// send back, the nonce that cookie carries, and the provider URL the bind
/// route redirects to.
///
/// The request is the initiating browser's: it addresses the Space's own
/// hostname and carries the session cookie the page that opened the URL
/// holds. A command line flow's browser need not be signed in to the
/// Space, so its tests bind with `None` (an empty cookie jar).
///
/// The binding cookie is the flow's own: its name carries the sign-in, so a
/// later answer of an older flow can never overwrite it.
async fn bind_sign_in(
    client: &reqwest::Client,
    running: &Running,
    sign_in: Id,
    session_cookie: Option<&str>,
) -> (String, String, String) {
    let mut request = client
        .get(format!("{}/api/mcp/signin/bind", running.browser_url()))
        .query(&[("sign_in", sign_in.to_string())]);
    if let Some(session_cookie) = session_cookie {
        request = request.header("cookie", session_cookie);
    }
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::FOUND);
    assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
    let set_cookie = response
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("the bind answer sets a cookie")
        .to_owned();
    for attribute in [
        "HttpOnly",
        "SameSite=Lax",
        "Path=/api/mcp/signin",
        "Max-Age=600",
    ] {
        assert!(
            set_cookie.contains(attribute),
            "{attribute} missing from {set_cookie}"
        );
    }
    assert!(
        !set_cookie.contains("Secure"),
        "a plain-HTTP Space sets no Secure cookie: {set_cookie}"
    );
    let cookie = set_cookie
        .split(';')
        .next()
        .expect("the cookie's name and value")
        .to_owned();
    let (name, nonce) = cookie.split_once('=').expect("a cookie name and value");
    assert_eq!(
        name,
        test_support::sign_in_cookie_name(sign_in),
        "the bind answer sets this flow's cookie"
    );
    assert_eq!(
        nonce.len(),
        43,
        "32 random bytes, base64url without padding"
    );
    let nonce = nonce.to_owned();
    let location = response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("the bind answer redirects")
        .to_owned();

    (cookie, nonce, location)
}

/// Binds one command line flow and returns the provider URL the bind route
/// redirects to.
///
/// A command line flow sets no browser cookie: its loopback receiver and
/// the authenticated finish bind the second hop, and a command line flow
/// owns no browser binding.
async fn bind_command_line_sign_in(
    client: &reqwest::Client,
    running: &Running,
    sign_in: Id,
) -> String {
    let response = client
        .get(format!("{}/api/mcp/signin/bind", running.browser_url()))
        .query(&[("sign_in", sign_in.to_string())])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::FOUND);
    assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
    assert!(
        response.headers().get("set-cookie").is_none(),
        "a command line flow binds no browser cookie"
    );

    response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("the bind answer redirects")
        .to_owned()
}

/// The path of one URL: what a loopback receiver passes as the callback's
/// path.
fn url_path(url: &str) -> String {
    reqwest::Url::parse(url)
        .expect("a valid URL")
        .path()
        .to_owned()
}

/// A fake MCP server whose first `tools/call` answer a test can hold open.
struct HeldMcpServer {
    url: String,
    log: McpLog,
    arrived: std::sync::Arc<tokio::sync::Notify>,
    release: std::sync::Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
}

/// Runs a fake MCP server that lists one tool and holds its first call.
///
/// The call announces itself through `arrived`, then waits for `release`, so a
/// test can change the Space's Vault while the run is between two calls of one
/// step.
async fn fake_mcp_server_holding_a_call() -> HeldMcpServer {
    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::{HeaderMap, header::CONTENT_TYPE};
    use axum::response::Response;
    use axum::routing::post;

    let log: McpLog = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = log.clone();
    let arrived = std::sync::Arc::new(tokio::sync::Notify::new());
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let arrived_gate = arrived.clone();
    let release_gate = release.clone();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = Router::new().route(
        "/",
        post(move |_headers: HeaderMap, body: Bytes| {
            let log = seen.clone();
            let arrived = arrived_gate.clone();
            let release = release_gate.clone();
            let calls = calls.clone();
            async move {
                let message: Value = serde_json::from_slice(&body).unwrap();
                log.lock().unwrap().push(message.clone());
                let id = message.get("id").cloned().unwrap_or(Value::Null);
                let result = match message["method"].as_str() {
                    Some("initialize") => serde_json::json!({
                        "protocolVersion": "2025-06-18",
                        "capabilities": {"tools": {}, "resources": {}},
                        "serverInfo": {"name": "docs", "version": "1"},
                    }),
                    Some("notifications/initialized") => return Response::new(Body::empty()),
                    Some("tools/list") => serde_json::json!({
                        "tools": [{
                            "name": "search",
                            "description": "Search the docs.",
                            "inputSchema": {"type": "object"},
                            "annotations": {"readOnlyHint": false},
                        }],
                    }),
                    Some("tools/call") => {
                        if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                            arrived.notify_one();
                            release.notified().await;
                        }
                        json!({"content": [{"type": "text", "text": "the first answer"}]})
                    }
                    _ => Value::Null,
                };
                Response::builder()
                    .header(CONTENT_TYPE, "application/json")
                    .header("mcp-session-id", "session-1")
                    .body(Body::from(
                        serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result})
                            .to_string(),
                    ))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    HeldMcpServer {
        url: format!("http://{address}"),
        log,
        arrived,
        release,
        task,
    }
}

// ---- Context pruning and compaction ----

/// A text of exactly `chars` characters that starts with `prefix`.
fn long_text(prefix: &str, chars: usize) -> String {
    format!("{prefix}{}", "x".repeat(chars.saturating_sub(prefix.len())))
}

fn bot_create() -> CommandCall {
    CommandCall::BotCreate(BotCreate {
        description: None,
        name: "Scout".to_owned(),
        computer: None,
        thinking: None,
        model: None,
        picture: None,

        instructions: None,
    })
}

fn compacted_flags(messages: &[serde_json::Value]) -> Vec<bool> {
    messages
        .iter()
        .map(|message| message["compacted"].as_bool().unwrap_or(false))
        .collect()
}

fn compacted_summaries(messages: &[serde_json::Value]) -> Vec<Option<&serde_json::Value>> {
    messages
        .iter()
        .map(|message| message.get("compacted_summary"))
        .collect()
}

/// Restores the metrics token when a test ends, including on panic.
struct MetricsToken;
impl Drop for MetricsToken {
    fn drop(&mut self) {
        neha_space::metrics::set_token_for_test(None);
    }
}

/// Reads one `neha_http_requests_total` series value from the scrape text.
fn counter_value(body: &str, method: &str, route: &str, status_class: &str) -> u64 {
    for line in body.lines() {
        if !line.starts_with("neha_http_requests_total{") {
            continue;
        }
        if !line.contains(&format!("method=\"{method}\""))
            || !line.contains(&format!("route=\"{route}\""))
            || !line.contains(&format!("status_class=\"{status_class}\""))
        {
            continue;
        }
        let value = line.rsplit(' ').next().unwrap_or("0");
        return value.parse::<f64>().unwrap_or(0.0) as u64;
    }
    0
}

/// Waits until the test Provider has received `count` requests.
async fn wait_for_requests(recorded: &std::sync::Arc<std::sync::Mutex<Vec<Value>>>, count: usize) {
    for _ in 0..500 {
        if recorded.lock().unwrap().len() >= count {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!(
        "the Provider received {} requests, not {count}",
        recorded.lock().unwrap().len()
    );
}

/// Returns the one run event of a kind, or `None` when the record holds none.
fn stopped_run_finished(events: &[neha::record::Event], run: Id) -> Option<String> {
    let finishes = events_of_run(events, EventKind::RunFinished, run);
    assert!(finishes.len() <= 1, "one end per run: {finishes:?}");
    finishes
        .last()
        .map(|event| event.data["status"].as_str().unwrap_or_default().to_owned())
}

// ---- Steer and Queue ----

/// Returns the RunReply events of one Run, in record order.
fn replies_of_run(events: &[neha::record::Event], run: Id) -> Vec<&neha::record::Event> {
    events_of_run(events, EventKind::RunReply, run)
}

/// Reads the text a recorded Provider request carried, in message order.
fn request_texts(request: &Value) -> Vec<String> {
    request["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .filter_map(|message| message["content"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// The events of one run and kind, oldest first.
async fn run_events(running: &Running, run: Id, kind: EventKind) -> Vec<neha::record::Event> {
    running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.kind == kind && event.data["run"] == json!(run))
        .collect()
}

/// The text of the Messages one Chat holds, oldest first.
async fn chat_texts(socket: &mut Socket, chat: Id) -> Vec<String> {
    let messages = command(
        socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    messages
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .filter_map(|message| message["text"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}
