//! Space-specific scripted Model wrappers built on
//! [`neha_model_client::test_support::ScriptedModelServer`].
//!
//! Keeps Space-only semantics (`with_automation_loader_step` and
//! `is_subagent_request`) strictly in this Space test layer while delegating
//! all HTTP routing, SSE framing, gating, and request logging to
//! `neha-model-client`.

use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use neha::surface::ProviderProtocol;
pub(crate) use neha_model_client::test_support::Gate;
use neha_model_client::test_support::{
    GateWait, ScriptedModelServer, ScriptedReply as WireReply, ScriptedTurn,
};
use serde_json::{Value, json};

#[derive(Clone)]
pub(crate) enum ScriptedReply {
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
    /// A plain HTTP status reply with this body.
    Status(StatusCode, String),
}

impl ScriptedReply {
    fn is_gated(&self) -> bool {
        matches!(
            self,
            Self::Hold { .. }
                | Self::HoldTool { .. }
                | Self::HoldStreamError { .. }
                | Self::HoldTools(_)
        )
    }

    fn to_wire(&self) -> WireReply {
        match self {
            Self::Text(text) | Self::Hold { text } => WireReply::text(text.clone()),
            Self::TextWithUsage {
                text,
                prompt,
                completion,
            } => WireReply::text_with_usage(text.clone(), *prompt, *completion),
            Self::StreamEndedUsage { text } => WireReply::stream_ended_usage(text.clone(), 40, 12),
            Self::Tool { name, arguments } | Self::HoldTool { name, arguments } => {
                WireReply::tool(name.clone(), arguments.clone())
            }
            Self::ToolWithUsage {
                name,
                arguments,
                prompt,
                completion,
            } => WireReply::tool_with_usage(name.clone(), arguments.clone(), *prompt, *completion),
            Self::ToolWithId {
                id,
                name,
                arguments,
            } => WireReply::tool_with_id(id.clone(), name.clone(), arguments.clone()),
            Self::Tools(calls) | Self::HoldTools(calls) => WireReply::tools(calls.clone()),
            Self::RawTool { name, arguments } => {
                WireReply::raw_tool(name.clone(), arguments.clone())
            }
            Self::TruncatedTool { name, arguments } => {
                WireReply::truncated_tool(name.clone(), arguments.clone(), 40, 12)
            }
            Self::TruncatedToolWithUsage {
                name,
                arguments,
                prompt,
                completion,
            } => WireReply::truncated_tool(name.clone(), arguments.clone(), *prompt, *completion),
            Self::TooLarge => WireReply::too_large(),
            Self::BadRequest(body) => WireReply::bad_request(body.clone()),
            Self::StreamError { code, message } | Self::HoldStreamError { code, message } => {
                WireReply::stream_error(code.clone(), message.clone())
            }
            Self::Status(status, body) => WireReply::status(*status, body.clone()),
        }
    }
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
pub(crate) fn with_automation_loader_step(script: Vec<ScriptedReply>) -> Vec<ScriptedReply> {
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

pub(crate) fn is_subagent_request(body: &Value) -> bool {
    body.get("messages")
        .and_then(Value::as_array)
        .and_then(|messages| messages.first())
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .is_some_and(|content| content.contains("You work in the background for the parent Bot."))
}

fn build_dynamic_lane(
    script: &Arc<Mutex<Vec<ScriptedReply>>>,
) -> (
    Vec<Gate>,
    impl Fn(usize) -> Option<ScriptedTurn> + Send + Sync + 'static,
) {
    let mut gates = Vec::new();
    let waits: Vec<Option<GateWait>> = script
        .lock()
        .unwrap()
        .iter()
        .map(|reply| {
            if reply.is_gated() {
                let (gate, wait) = Gate::pair();
                gates.push(gate);
                Some(wait)
            } else {
                None
            }
        })
        .collect();
    let waits = Arc::new(waits);
    let script = Arc::clone(script);
    let resolver = move |step: usize| {
        let (chosen, is_gated) = {
            let guard = script.lock().unwrap();
            if guard.is_empty() {
                return None;
            }
            let chosen = step.min(guard.len() - 1);
            (chosen, guard[chosen].is_gated())
        };
        let gate = if is_gated {
            waits.get(chosen).cloned().flatten()
        } else {
            None
        };
        let script = Arc::clone(&script);
        let dynamic = WireReply::dynamic(move |_| {
            let guard = script.lock().unwrap();
            let index = chosen.min(guard.len() - 1);
            guard[index].to_wire()
        });
        Some(ScriptedTurn::with_gate(dynamic, gate))
    };
    (gates, resolver)
}

pub(crate) async fn fake_provider() -> (String, tokio::task::JoinHandle<()>) {
    let server =
        ScriptedModelServer::start(vec![WireReply::text_with_usage("Hello from fake", 5, 3)]).await;
    (server.base_url().to_owned(), server.into_task())
}

pub(crate) async fn recording_provider()
-> (String, tokio::task::JoinHandle<()>, Arc<Mutex<Vec<Value>>>) {
    let server =
        ScriptedModelServer::start(vec![WireReply::text_with_usage("Hello from fake", 5, 3)]).await;
    let recorded = server.bodies_arc();
    (server.base_url().to_owned(), server.into_task(), recorded)
}

pub(crate) async fn failing_provider() -> (String, tokio::task::JoinHandle<()>) {
    let server =
        ScriptedModelServer::start(vec![WireReply::status(StatusCode::UNAUTHORIZED, "no")]).await;
    (server.base_url().to_owned(), server.into_task())
}

pub(crate) async fn huge_provider() -> (String, tokio::task::JoinHandle<()>) {
    let content = "x".repeat(neha::surface::MAX_FRAME_BYTES + 1024);
    let server = ScriptedModelServer::start(vec![WireReply::text(content)]).await;
    (server.base_url().to_owned(), server.into_task())
}

/// A scripted Provider whose replies run in order; a `Hold` reply waits
/// for the test to open the returned gate, so a test can keep a run in
/// flight without sleeping.
pub(crate) async fn gated_provider(
    script: Vec<ScriptedReply>,
) -> (
    String,
    tokio::task::JoinHandle<()>,
    Vec<Gate>,
    Arc<Mutex<Vec<Value>>>,
) {
    let (base, task, gates, recorded, _script) = gated_provider_with_script(script).await;
    (base, task, gates, recorded)
}

/// A scripted Provider that also hands back its reply script.
///
/// A test that learns an identifier from a tool result rewrites a later
/// `HoldTool` reply before opening its gate.
pub(crate) async fn gated_provider_with_script(
    script: Vec<ScriptedReply>,
) -> (
    String,
    tokio::task::JoinHandle<()>,
    Vec<Gate>,
    Arc<Mutex<Vec<Value>>>,
    Arc<Mutex<Vec<ScriptedReply>>>,
) {
    let script = Arc::new(Mutex::new(with_automation_loader_step(script)));
    let (gates, lane) = build_dynamic_lane(&script);
    let server = ScriptedModelServer::builder()
        .dynamic_lane(lane)
        .start()
        .await;
    let recorded = server.bodies_arc();
    (
        server.base_url().to_owned(),
        server.into_task(),
        gates,
        recorded,
        script,
    )
}

/// A scripted Provider that keeps parent and Subagent replies on independent
/// queues, so concurrent child turns can never steal a parent's gate or reply.
pub(crate) async fn subagent_gated_provider(
    parent_script: Vec<ScriptedReply>,
    child_script: Vec<ScriptedReply>,
) -> (
    String,
    tokio::task::JoinHandle<()>,
    Vec<Gate>,
    Vec<Gate>,
    Arc<Mutex<Vec<Value>>>,
) {
    let (base, task, parent_gates, child_gates, recorded, _parent_script) =
        subagent_gated_provider_with_script(parent_script, child_script).await;
    (base, task, parent_gates, child_gates, recorded)
}

/// Like [`subagent_gated_provider`], also exposing the mutable parent script
/// for tests that fill in a spawned Subagent id after the first turn.
pub(crate) async fn subagent_gated_provider_with_script(
    parent_script: Vec<ScriptedReply>,
    child_script: Vec<ScriptedReply>,
) -> (
    String,
    tokio::task::JoinHandle<()>,
    Vec<Gate>,
    Vec<Gate>,
    Arc<Mutex<Vec<Value>>>,
    Arc<Mutex<Vec<ScriptedReply>>>,
) {
    // Only a main Run may load the Automation group; a Subagent's script is
    // never given a loader step.
    let parent_script = Arc::new(Mutex::new(with_automation_loader_step(parent_script)));
    let child_script = Arc::new(Mutex::new(child_script));
    let (parent_gates, parent_lane) = build_dynamic_lane(&parent_script);
    let (child_gates, child_lane) = build_dynamic_lane(&child_script);
    let server = ScriptedModelServer::builder()
        .dynamic_lane(parent_lane)
        .add_dynamic_lane(child_lane)
        .lane_selector(|body| usize::from(is_subagent_request(body)))
        .start()
        .await;
    let recorded = server.bodies_arc();
    (
        server.base_url().to_owned(),
        server.into_task(),
        parent_gates,
        child_gates,
        recorded,
        parent_script,
    )
}

pub(crate) async fn scripted_provider(
    script: Vec<ScriptedReply>,
) -> (String, tokio::task::JoinHandle<()>) {
    let (base, task, _gates, _recorded) = gated_provider(script).await;
    (base, task)
}

pub(crate) async fn scripted_provider_recording(
    script: Vec<ScriptedReply>,
) -> (String, tokio::task::JoinHandle<()>, Arc<Mutex<Vec<Value>>>) {
    let (base, task, _gates, recorded) = gated_provider(script).await;
    (base, task, recorded)
}

/// A scripted Provider speaking one wire protocol, and the requests it saw.
pub(crate) async fn protocol_provider(
    _protocol: ProviderProtocol,
    replies: Vec<String>,
) -> (String, tokio::task::JoinHandle<()>, Arc<Mutex<Vec<Value>>>) {
    let server = ScriptedModelServer::start_sse(replies).await;
    let recorded = server.bodies_arc();
    (server.base_url().to_owned(), server.into_task(), recorded)
}

/// A scripted protocol Provider where each reply may wait on its gate.
pub(crate) async fn gated_protocol_provider(
    _protocol: ProviderProtocol,
    replies: Vec<(String, Option<Gate>)>,
) -> (String, tokio::task::JoinHandle<()>, Arc<Mutex<Vec<Value>>>) {
    let turns = replies
        .into_iter()
        .map(|(body, gate)| {
            ScriptedTurn::with_gate(WireReply::Sse(body), gate.map(|gate| gate.waiter()))
        })
        .collect();
    let server = ScriptedModelServer::builder()
        .turns(turns)
        .repeat_last(false)
        .start()
        .await;
    let recorded = server.bodies_arc();
    (server.base_url().to_owned(), server.into_task(), recorded)
}

pub(crate) fn hold(text: &str) -> ScriptedReply {
    ScriptedReply::Hold {
        text: text.to_owned(),
    }
}

pub(crate) fn hold_tool(name: &str, arguments: Value) -> ScriptedReply {
    ScriptedReply::HoldTool {
        name: name.to_owned(),
        arguments,
    }
}

pub(crate) fn hold_stream_error(code: &str, message: &str) -> ScriptedReply {
    ScriptedReply::HoldStreamError {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

pub(crate) fn rate_limited() -> ScriptedReply {
    ScriptedReply::Status(StatusCode::TOO_MANY_REQUESTS, "slow down".to_owned())
}

pub(crate) fn hold_tools(calls: &[(&str, Value)]) -> ScriptedReply {
    ScriptedReply::HoldTools(
        calls
            .iter()
            .map(|(name, arguments)| ((*name).to_owned(), arguments.clone()))
            .collect(),
    )
}

pub(crate) fn tool(name: &str, arguments: Value) -> ScriptedReply {
    ScriptedReply::Tool {
        name: name.to_owned(),
        arguments,
    }
}

pub(crate) fn text(text: &str) -> ScriptedReply {
    ScriptedReply::Text(text.to_owned())
}

pub(crate) fn tools(calls: &[(&str, Value)]) -> ScriptedReply {
    ScriptedReply::Tools(
        calls
            .iter()
            .map(|(name, arguments)| ((*name).to_owned(), arguments.clone()))
            .collect(),
    )
}

pub(crate) fn tool_with_id(id: &str, name: &str, arguments: Value) -> ScriptedReply {
    ScriptedReply::ToolWithId {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments,
    }
}

pub(crate) fn raw_tool(name: &str, arguments: String) -> ScriptedReply {
    ScriptedReply::RawTool {
        name: name.to_owned(),
        arguments,
    }
}

pub(crate) fn truncated_tool(name: &str, arguments: Value) -> ScriptedReply {
    ScriptedReply::TruncatedTool {
        name: name.to_owned(),
        arguments,
    }
}

/// Renders one SSE event carrying JSON data.
pub(crate) fn sse(event: &str, data: Value) -> String {
    format!("event: {event}\ndata: {data}\n\n")
}
