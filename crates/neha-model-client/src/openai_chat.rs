//! The OpenAI Chat Completions protocol adapter.
//!
//! This module owns the Chat Completions wire shapes and translates its
//! streaming replies into the shared Model vocabulary.

use eventsource_stream2::Eventsource;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::web::activity::{
    WebActivityCollector, native_search_request_count, reported_search_requests,
};
use super::{
    ChatImage, ChatReply, ChatRequest, ChatRole, ChatToolCall, ModelClient, ModelError, Reasoning,
    ReasoningCapture, Usage, carries_tool_round, image_data_url, refuses_parameter,
    rejects_named_field, rejects_tool_choice, says_input_too_long, send, text_says_input_too_long,
    web,
};

pub(super) async fn chat_completions(
    client: &ModelClient,
    request: &ChatRequest<'_>,
    reasoning: &Reasoning,
) -> Result<ChatReply, ModelError> {
    let url = format!(
        "{}/chat/completions",
        request.base_url.trim_end_matches('/')
    );
    // A tool Message is text on this protocol: pictures a tool returned
    // follow the tool results they belong to as a User Message, which is
    // where Chat Completions reads images from.
    let mut messages: Vec<WireMessage> = Vec::with_capacity(request.messages.len());
    let mut pictures: Vec<(Option<&str>, Vec<&ChatImage>)> = Vec::new();
    let native_continuation = request.continuation_state(request.protocol);
    let native_assistant = request
        .messages
        .iter()
        .rposition(|message| message.role == ChatRole::Assistant)
        .filter(|index| {
            request
                .messages
                .get(index + 1)
                .is_some_and(|message| message.role == ChatRole::Tool)
        });
    for (index, message) in request.messages.iter().enumerate() {
        if message.role != ChatRole::Tool {
            push_tool_pictures(&mut messages, &mut pictures);
        }
        let content = if message.role == ChatRole::Tool || message.images.is_empty() {
            // A tool Message carries text alone; its pictures follow the
            // tool results in the User Message built below.
            message.content.as_deref().map(WireContent::Text)
        } else {
            let mut parts = Vec::with_capacity(message.images.len() + 1);
            if let Some(text) = message.content.as_deref() {
                parts.push(serde_json::json!({"type": "text", "text": text}));
            }
            parts.extend(message.images.iter().map(|image| {
                serde_json::json!({
                    "type": "image_url",
                    "image_url": {"url": image_data_url(image)},
                })
            }));
            Some(WireContent::Parts(parts))
        };
        let message_native = (message.role == ChatRole::Assistant)
            .then(|| {
                request
                    .message_continuation_state(message, request.protocol)
                    .or_else(|| (Some(index) == native_assistant).then_some(native_continuation)?)
            })
            .flatten();
        messages.push(WireMessage {
            role: message.role,
            content,
            tool_calls: if message.tool_calls.is_empty() {
                None
            } else {
                Some(message.tool_calls.iter().map(WireToolCall::from).collect())
            },
            tool_call_id: message.tool_call_id.as_deref(),
            server_tool_calls: message_native.and_then(|state| state.get("server_tool_calls")),
            annotations: message_native.and_then(|state| state.get("annotations")),
        });
        if !message.images.is_empty() && message.role == ChatRole::Tool {
            pictures.push((
                message.tool_call_id.as_deref(),
                message.images.iter().collect(),
            ));
        }
    }
    push_tool_pictures(&mut messages, &mut pictures);
    let mut include_cache_key = sends_prompt_cache_key(request);
    let mut include_disabled_tools = request.disable_tools && !request.tools.is_empty();
    let mut include_native = web::native_fields_enabled(client, request);
    let mut speculatively_stripped_native = false;
    let custom_host = !web::is_official_host(request);
    // Each optional control degrades at most once, in the order the endpoint
    // names them; two refused fields still produce a request without both.
    let response = loop {
        let body = request_body(
            request,
            reasoning,
            &messages,
            include_cache_key,
            include_disabled_tools,
            include_native,
        );
        match send(
            client
                .post_for_scope(&url, request.provider_scope)?
                .bearer_auth(request.api_key)
                .json(&body),
            request,
        )
        .await
        {
            Ok(response) => {
                if speculatively_stripped_native {
                    web::remember_native_refusal(client, request);
                }
                break response;
            }
            Err(error) if error.http_status().is_some_and(refuses_parameter) => {
                // The public endpoint accepts the cache key; an
                // OpenAI-compatible deployment behind the same name may not.
                // It may also refuse `tool_choice` (Zhipu and DashScope answer
                // 422 for it); drop only what it names.
                let rejected_cache_key =
                    include_cache_key && rejects_named_field(&error, "prompt_cache_key");
                let rejected_tools = include_disabled_tools && rejects_tool_choice(&error);
                let rejected_native =
                    include_native && web::rejects_native_fields(client, &error, request);
                if rejected_cache_key || rejected_tools || rejected_native {
                    include_cache_key &= !rejected_cache_key;
                    include_disabled_tools &= !rejected_tools;
                    if rejected_native {
                        include_native = false;
                        web::remember_native_refusal(client, request);
                    }
                    continue;
                }
                // On a custom proxy or relay, an opaque 400/422 may refuse
                // vendor-native fields without naming them; retry once without
                // native fields and remember the refusal only if it succeeds.
                if custom_host && include_native {
                    include_native = false;
                    speculatively_stripped_native = true;
                    continue;
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        }
    };

    let mut events = response.bytes_stream().eventsource();
    let mut text = String::new();
    let mut reasoning_text = String::new();
    let mut calls: std::collections::BTreeMap<u32, ChatToolCall> =
        std::collections::BTreeMap::new();
    let mut usage = Usage::default();
    let mut activities = WebActivityCollector::default();
    let mut native_state = serde_json::Map::new();
    let mut reported_cost_micro_usd: Option<u64> = None;
    let mut finished = false;
    let mut finish_failure: Option<ModelError> = None;
    let mut stream_delta_seen = false;
    while let Some(event) = events.next().await {
        let event = event.map_err(super::stream_transport_error)?;
        if event.event == "error" {
            if serde_json::from_str::<Value>(event.data.trim())
                .is_ok_and(|value| says_input_too_long(&value))
            {
                return Err(ModelError::ContextTooLarge);
            }
            return Err(ModelError::Provider(event.data));
        }
        let data = event.data.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            finished = true;
            break;
        }
        let raw: Value = serde_json::from_str(data).map_err(|_| ModelError::Protocol {
            usage,
            reported_cost_micro_usd,
        })?;
        // Extract the provider-native observations before decoding the raw
        // chunk, so the typed chunk consumes the value by move instead of
        // cloning it. Extraction is not gated on `include_native`: a Provider
        // can return server tool calls, citations, search results, or usage
        // counts for a request that enabled no native fields.
        activities.observe(&raw);
        let reported_search_count = reported_search_requests(&raw);
        for key in ["server_tool_calls", "annotations"] {
            if let Some(value) = raw
                .pointer("/choices/0/delta")
                .and_then(|delta| delta.get(key))
            {
                append_native_state(&mut native_state, key, value);
            }
        }
        let chunk: Chunk = serde_json::from_value(raw).map_err(|_| ModelError::Protocol {
            usage,
            reported_cost_micro_usd,
        })?;
        if let Some(count) = reported_search_count {
            usage.web_search_requests = usage.web_search_requests.max(count);
        }
        if let Some(error) = &chunk.error {
            // Only the error's own protocol fields decide what a frame
            // means; an over-long input asks for a compaction, anything
            // else is the Provider's final answer for this step.
            if error.names_too_long() {
                return Err(ModelError::ContextTooLarge);
            }
            return Err(ModelError::Provider(error.message(data)));
        }
        if !stream_delta_seen {
            let has_delta = chunk.choices.first().is_some_and(|choice| {
                choice
                    .delta
                    .content
                    .as_deref()
                    .is_some_and(|text| !text.is_empty())
                    || choice
                        .delta
                        .reasoning_content
                        .as_deref()
                        .is_some_and(|text| !text.is_empty())
                    || choice
                        .delta
                        .reasoning
                        .as_deref()
                        .is_some_and(|text| !text.is_empty())
                    || !choice.delta.tool_calls.is_empty()
            });
            if has_delta {
                stream_delta_seen = true;
                request.emit_first_stream_delta();
            }
        }
        if let Some(choice) = chunk.choices.first() {
            if finish_failure.is_none() {
                if let Some(delta) = &choice.delta.content {
                    text.push_str(delta);
                    request.emit_text_delta(delta);
                }
                if let Some(delta) = choice
                    .delta
                    .reasoning_content
                    .as_deref()
                    .filter(|text| !text.is_empty())
                    .or_else(|| {
                        choice
                            .delta
                            .reasoning
                            .as_deref()
                            .filter(|text| !text.is_empty())
                    })
                {
                    reasoning_text.push_str(delta);
                }
                for delta in &choice.delta.tool_calls {
                    let call = calls.entry(delta.index).or_default();
                    if let Some(id) = &delta.id
                        && !id.is_empty()
                    {
                        call.id.clone_from(id);
                    }
                    if let Some(function) = &delta.function {
                        if let Some(name) = &function.name {
                            call.name.push_str(name);
                        }
                        if let Some(arguments) = &function.arguments {
                            call.arguments.push_str(arguments);
                        }
                    }
                }
            }
            if let Some(reason) = choice.finish_reason.as_deref() {
                match reason {
                    "stop" | "tool_calls" | "function_call" => finished = true,
                    "length" => {
                        finished = true;
                        finish_failure = Some(ModelError::Truncated {
                            usage: Box::new(usage),
                            reported_cost_micro_usd,
                            partial_text: None,
                            partial_reasoning: None,
                            truncated_tool_call: false,
                            truncated_tool_name: None,
                        });
                    }
                    "content_filter" => {
                        finished = true;
                        finish_failure = Some(ModelError::Filtered {
                            usage,
                            reported_cost_micro_usd,
                        });
                    }
                    _ => {
                        return Err(ModelError::Protocol {
                            usage,
                            reported_cost_micro_usd,
                        });
                    }
                }
            }
        }
        if let Some(reported) = chunk.usage {
            if let Some(cost) = reported.cost.and_then(neha::usage::usd_f64_to_micro_usd) {
                reported_cost_micro_usd = Some(cost);
            }
            let mut normalized = reported.normalize();
            normalized.web_search_requests = normalized
                .web_search_requests
                .max(usage.web_search_requests);
            usage = normalized;
        }
    }
    usage.web_search_requests = usage
        .web_search_requests
        .max(activities.search_call_count());
    if let Some(mut failure) = finish_failure {
        match &mut failure {
            ModelError::Truncated {
                usage: reported,
                reported_cost_micro_usd: cost,
                partial_text: kept,
                partial_reasoning,
                truncated_tool_call,
                truncated_tool_name,
            } => {
                **reported = usage;
                *cost = reported_cost_micro_usd;
                *kept = super::partial_text(text);
                *partial_reasoning = super::partial_text(reasoning_text);
                *truncated_tool_call = !calls.is_empty();
                *truncated_tool_name = calls.values().find_map(|call| {
                    let name = call.name.trim();
                    (!name.is_empty()).then(|| name.to_owned())
                });
            }
            ModelError::Filtered {
                usage: reported,
                reported_cost_micro_usd: cost,
            } => {
                *reported = usage;
                *cost = reported_cost_micro_usd;
            }
            _ => {}
        }
        return Err(failure);
    }
    if !finished {
        return Err(ModelError::StreamEnded {
            usage,
            reported_cost_micro_usd,
        });
    }
    let tool_calls: Vec<ChatToolCall> = calls.into_values().collect();
    let reasoning = if reasoning_text.is_empty() {
        (usage.reasoning > 0).then_some(ReasoningCapture {
            text: None,
            redacted: true,
        })
    } else {
        Some(ReasoningCapture {
            text: Some(reasoning_text),
            redacted: false,
        })
    };
    let web_activities = activities.into_records(usage.web_search_requests);
    if text.is_empty() && tool_calls.is_empty() && web_activities.is_empty() && !request.allow_empty
    {
        return Err(ModelError::Empty {
            usage,
            reported_cost_micro_usd,
        });
    }

    let continuation = if tool_calls.is_empty() && native_state.is_empty() {
        None
    } else {
        Some(neha::Continuation {
            protocol: super::protocol_wire(request.protocol),
            provider: request.provider.to_owned(),
            model: request.model.to_owned(),
            state: Value::Object(native_state),
        })
    };

    Ok(ChatReply {
        text,
        reasoning,
        tool_calls,
        usage,
        reported_cost_micro_usd,
        continuation,
        web_activities,
    })
}

fn append_native_state(state: &mut serde_json::Map<String, Value>, key: &str, value: &Value) {
    match (state.get_mut(key), value) {
        (Some(Value::Array(existing)), Value::Array(incoming)) => {
            existing.extend(incoming.iter().cloned());
        }
        _ => {
            state.insert(key.to_owned(), value.clone());
        }
    }
}

/// Whether this base URL is the public OpenAI endpoint.
///
/// `prompt_cache_key` is an OpenAI extension: a self-hosted Gateway or a
/// compatible server that does not define it may refuse the unknown top-level
/// field, so only the public endpoint is trusted with it.
fn sends_prompt_cache_key(request: &ChatRequest<'_>) -> bool {
    request.cache_key.is_some()
        && reqwest::Url::parse(request.base_url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .is_some_and(|host| host.eq_ignore_ascii_case("api.openai.com"))
}

/// Builds the body of one Chat Completions call.
fn request_body<'a>(
    request: &'a ChatRequest<'_>,
    reasoning: &Reasoning,
    messages: &'a [WireMessage<'a>],
    include_cache_key: bool,
    include_disabled_tools: bool,
    include_native: bool,
) -> RequestBody<'a> {
    // A private call that an endpoint refused keeps its tools off: without
    // `tool_choice: none` the Model could call one. The tool table leaves the
    // request only when no Message carries a tool round, because a strict
    // endpoint refuses a tool Message or a `tool_calls` turn beside an empty
    // table; otherwise only the control goes, and the instruction not to call
    // a tool and the caller's refusal of any returned call stand guard.
    let tools_off = request.disable_tools && !request.tools.is_empty();
    let drop_tools = tools_off && !include_disabled_tools && !carries_tool_round(&request.messages);
    let mut tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                }
            })
        })
        .collect();
    if include_native {
        tools.extend(web::native_tools(request));
    }
    RequestBody {
        model: request.model,
        messages,
        tools: if drop_tools { Vec::new() } else { tools },
        tool_choice: (tools_off && include_disabled_tools).then_some("none"),
        prompt_cache_key: if include_cache_key {
            request.cache_key.as_deref()
        } else {
            None
        },
        stream: true,
        stream_options: StreamOptions {
            include_usage: true,
        },
        max_tokens: request.max_output,
        reasoning_effort: reasoning.effort(),
        enable_search: (include_native && web::native_top_level_enabled(request)).then_some(true),
    }
}

#[derive(Serialize)]
struct RequestBody<'a> {
    model: &'a str,
    messages: &'a [WireMessage<'a>],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<&'a str>,
    stream: bool,
    stream_options: StreamOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    enable_search: Option<bool>,
}

#[derive(Clone, Serialize)]
struct WireMessage<'a> {
    role: ChatRole,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<WireContent<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<WireToolCall<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    server_tool_calls: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    annotations: Option<&'a Value>,
}

/// What one Chat Completions Message says: its text, or its text and images.
#[derive(Clone, Serialize)]
#[serde(untagged)]
enum WireContent<'a> {
    /// Text alone.
    Text(&'a str),
    /// Text and images, each as its own part.
    Parts(Vec<Value>),
}

/// The text that introduces a picture in the User Message it travels in.
///
/// Chat Completions gives a tool Message text only, so a picture a tool
/// returned follows the tool results as a User Message that says what it is.
/// The call is named because one step can return several pictures: without it
/// the Model cannot tell which call produced which picture.
fn tool_picture_text(call: Option<&str>) -> String {
    match call {
        Some(call) => format!("The screenshot the tool returned (call {call})."),
        None => "The screenshot the tool returned.".to_owned(),
    }
}

/// Adds the pictures waiting behind the tool results as User Messages.
///
/// Each picture keeps the call id of the tool result it came from, so the
/// caption names the call it answers.
fn push_tool_pictures<'a>(
    messages: &mut Vec<WireMessage<'a>>,
    pictures: &mut Vec<(Option<&'a str>, Vec<&'a ChatImage>)>,
) {
    for (call, images) in pictures.drain(..) {
        let mut parts = Vec::with_capacity(images.len() + 1);
        parts.push(serde_json::json!({"type": "text", "text": tool_picture_text(call)}));
        parts.extend(images.into_iter().map(|image| {
            serde_json::json!({
                "type": "image_url",
                "image_url": {"url": image_data_url(image)},
            })
        }));
        messages.push(WireMessage {
            role: ChatRole::User,
            content: Some(WireContent::Parts(parts)),
            tool_calls: None,
            tool_call_id: None,
            server_tool_calls: None,
            annotations: None,
        });
    }
}

#[derive(Clone, Serialize)]
struct WireToolCall<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireFunction<'a>,
}

impl<'a> From<&'a ChatToolCall> for WireToolCall<'a> {
    fn from(call: &'a ChatToolCall) -> Self {
        Self {
            id: &call.id,
            kind: "function",
            function: WireFunction {
                name: &call.name,
                arguments: &call.arguments,
            },
        }
    }
}

#[derive(Clone, Serialize)]
struct WireFunction<'a> {
    name: &'a str,
    arguments: &'a str,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Deserialize)]
struct Chunk {
    #[serde(default)]
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<ReportedUsage>,
    /// A plain data frame can carry an error object instead of a chunk.
    #[serde(default)]
    error: Option<ChunkError>,
}

/// An error one Chat Completions data frame carries instead of a chunk.
#[derive(Deserialize, Default)]
struct ChunkError {
    #[serde(default)]
    code: Option<String>,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

impl ChunkError {
    /// Whether the error's own protocol fields name an over-long input.
    fn names_too_long(&self) -> bool {
        [
            self.code.as_deref(),
            self.kind.as_deref(),
            self.message.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(text_says_input_too_long)
    }

    /// The error's readable message, falling back to its code and the frame.
    fn message(&self, fallback: &str) -> String {
        self.message
            .clone()
            .or_else(|| self.code.clone())
            .unwrap_or_else(|| fallback.to_owned())
    }
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    delta: Delta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize, Default)]
struct Delta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    tool_calls: Vec<DeltaToolCall>,
}

#[derive(Deserialize, Default)]
struct DeltaToolCall {
    #[serde(default)]
    index: u32,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<DeltaFunction>,
}

#[derive(Deserialize, Default)]
struct DeltaFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Deserialize)]
struct ReportedUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    prompt_tokens_details: PromptDetails,
    #[serde(default)]
    completion_tokens_details: CompletionDetails,
    #[serde(default)]
    cost: Option<f64>,
    #[serde(default)]
    server_tool_use: Option<ServerToolUsage>,
    #[serde(default)]
    web_search_requests: Option<u64>,
    #[serde(default)]
    x_tools: Option<Value>,
    #[serde(default)]
    plugins: Option<Value>,
}

#[derive(Deserialize, Default)]
struct ServerToolUsage {
    #[serde(default)]
    tool_search: u64,
    #[serde(default)]
    web_search_requests: u64,
}

#[derive(Deserialize, Default)]
struct PromptDetails {
    #[serde(default)]
    cached_tokens: u64,
}

#[derive(Deserialize, Default)]
struct CompletionDetails {
    #[serde(default)]
    reasoning_tokens: u64,
}

impl ReportedUsage {
    fn normalize(self) -> Usage {
        let cache_read = self.prompt_tokens_details.cached_tokens;
        Usage {
            uncached_input: self.prompt_tokens.saturating_sub(cache_read),
            cache_read,
            cache_write: 0,
            output: self.completion_tokens,
            reasoning: self.completion_tokens_details.reasoning_tokens,
            web_search_requests: self
                .web_search_requests
                .or_else(|| {
                    self.server_tool_use
                        .map(|usage| usage.web_search_requests.max(usage.tool_search))
                })
                .or_else(|| self.x_tools.as_ref().and_then(native_search_request_count))
                .or_else(|| self.plugins.as_ref().and_then(native_search_request_count))
                .unwrap_or(0),
        }
    }
}

/// Normalizes one Chat Completions `usage` object.
pub(super) fn reported_usage(value: &Value) -> Option<Usage> {
    let reported: ReportedUsage = serde_json::from_value(value.get("usage")?.clone()).ok()?;
    Some(reported.normalize())
}

#[cfg(test)]
mod tests;
