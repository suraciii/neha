//! The OpenAI Responses protocol adapter.
//!
//! This module owns the Responses wire shapes and translates its streaming
//! replies into the shared Model vocabulary. The former `model::responses`
//! module path re-exports this adapter for compatibility.

use eventsource_stream2::Eventsource;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::web::activity::{WebActivityCollector, count_search_calls, reported_search_requests};
use super::{
    ChatReply, ChatRequest, ChatRole, ChatToolCall, ModelClient, ModelError, ProviderProtocol,
    Reasoning, ReasoningCapture, Usage, carries_tool_round, image_data_url, present_option,
    protocol_wire, provider_error, refuses_parameter, rejects_named_field, rejects_parameter,
    rejects_tool_choice, says_input_too_long, send, web,
};

pub(super) async fn openai_responses(
    client: &ModelClient,
    request: &ChatRequest<'_>,
    reasoning: &Reasoning,
) -> Result<ChatReply, ModelError> {
    let url = format!("{}/responses", request.base_url.trim_end_matches('/'));
    let mut include_summary = request.explicit_reasoning_effort.is_none()
        && !reasoning
            .effort()
            .is_some_and(|effort| effort.eq_ignore_ascii_case("none"));
    let mut include_cache_key = request.cache_key.is_some();
    let mut include_disabled_tools = request.disable_tools && !request.tools.is_empty();
    let mut include_native = web::native_fields_enabled(client, request);
    let mut include_max_tool_calls =
        include_native && web::native_max_tool_calls(request).is_some();
    let mut speculatively_stripped_native = false;
    let custom_host = !web::is_official_host(request);
    // Each optional control degrades at most once, in the order the endpoint
    // names them; an endpoint that refuses two fields still gets a request
    // without both instead of stopping at the first fallback.
    let response = loop {
        let body = responses_body(
            request,
            reasoning,
            include_summary,
            include_cache_key,
            include_disabled_tools,
            include_native,
            include_max_tool_calls,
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
                // Drop only the fields this endpoint names; the successful
                // stream has not been touched.
                let rejected_summary = include_summary
                    && reasoning.effort().is_some()
                    && rejects_reasoning_summary(&error);
                let rejected_cache_key =
                    include_cache_key && rejects_named_field(&error, "prompt_cache_key");
                let rejected_tools = include_disabled_tools && rejects_tool_choice(&error);
                let rejected_max_tool_calls =
                    include_max_tool_calls && web::rejects_max_tool_calls(client, &error, request);
                let rejected_native = include_native
                    && !rejected_max_tool_calls
                    && web::rejects_native_fields(client, &error, request);
                if rejected_summary
                    || rejected_cache_key
                    || rejected_tools
                    || rejected_max_tool_calls
                    || rejected_native
                {
                    include_summary &= !rejected_summary;
                    include_cache_key &= !rejected_cache_key;
                    include_disabled_tools &= !rejected_tools;
                    include_max_tool_calls &= !rejected_max_tool_calls;
                    if rejected_native {
                        include_native = false;
                        include_max_tool_calls = false;
                        web::remember_native_refusal(client, request);
                    }
                    continue;
                }
                // On a custom proxy or relay, an opaque 400/422 may refuse
                // vendor-native controls without echoing their field names.
                // Drop `max_tool_calls` first so `web_search` survives when
                // only the cap is refused, then strip native tools once and
                // remember the refusal only if that stripped retry succeeds.
                if custom_host && include_max_tool_calls {
                    include_max_tool_calls = false;
                    continue;
                }
                if custom_host && include_native {
                    include_native = false;
                    include_max_tool_calls = false;
                    speculatively_stripped_native = true;
                    continue;
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        }
    };

    read_responses_stream(response, request).await
}

/// Whether a 400 response rejects the optional reasoning summary field.
fn rejects_reasoning_summary(error: &ModelError) -> bool {
    let ModelError::Request { body, .. } = error else {
        return false;
    };
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        for base in ["/error", "/response/error", ""] {
            if let Some(error) = value.pointer(base) {
                let field = |name| {
                    error
                        .get(name)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_ascii_lowercase()
                };
                let param = field("param");
                let code = field("code");
                let kind = field("type");
                let message = field("message");
                let rejected = rejects_parameter(&code)
                    || rejects_parameter(&kind)
                    || rejects_parameter(&message);
                if !param.is_empty() {
                    // A structured parameter is authoritative. Only the exact
                    // field this request sends, or its parent, may trigger the
                    // fallback; `reasoning.summary_format` is not our field.
                    if !rejected {
                        continue;
                    }
                    if param == "reasoning.summary"
                        || (param == "reasoning" && names_summary_word(&message))
                    {
                        return true;
                    }
                    continue;
                }
                // A proxy may name the parent and child only in prose.
                if message.contains("reasoning")
                    && (names_summary_field(&message) || names_summary_word(&message))
                    && rejected
                {
                    return true;
                }
            }
        }
    } else {
        let body = body.to_ascii_lowercase();
        return body.contains("reasoning")
            && (names_summary_field(&body) || names_summary_word(&body))
            && rejects_parameter(&body);
    }
    false
}

/// True for the exact `reasoning.summary` field name, not a sibling such as
/// `reasoning.summary_format`.
fn names_summary_field(text: &str) -> bool {
    let mut rest = text;
    while let Some(at) = rest.find("reasoning.summary") {
        let after = &rest[at + "reasoning.summary".len()..];
        if !after
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphanumeric() || character == '_')
        {
            return true;
        }
        rest = after;
    }
    false
}

/// True for `summary` as a whole word or quoted child field, not a longer
/// name such as `summary_format`.
fn names_summary_word(text: &str) -> bool {
    for (at, _) in text.match_indices("summary") {
        let before = text[..at].chars().next_back();
        let after = text[at + "summary".len()..].chars().next();
        let before_ok = !before.is_some_and(|character| character.is_ascii_alphanumeric());
        let after_ok =
            !after.is_some_and(|character| character.is_ascii_alphanumeric() || character == '_');
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

/// Whether a Responses error inside the stream is worth retrying.
fn responses_error_retryable(value: &Value) -> bool {
    let code = value
        .pointer("/response/error/code")
        .or_else(|| value.pointer("/error/code"))
        .or_else(|| value.pointer("/response/error/type"))
        .or_else(|| value.pointer("/error/type"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    matches!(
        code,
        "server_error" | "rate_limit_exceeded" | "timeout" | "overloaded_error"
    ) || code.is_empty()
}

/// The request body of one OpenAI Responses call.
#[derive(Serialize)]
struct ResponsesBody<'a> {
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    input: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tool_calls: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<&'a str>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ResponsesReasoning>,
}

/// How much thought OpenAI Responses should give the reply.
#[derive(Serialize)]
struct ResponsesReasoning {
    effort: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<&'static str>,
}

/// The usage OpenAI Responses reports.
#[derive(Deserialize, Default)]
struct ResponsesUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    input_tokens_details: Option<ResponsesInputDetails>,
    #[serde(default)]
    output_tokens_details: Option<ResponsesOutputDetails>,
    #[serde(default)]
    cost: Option<f64>,
    #[serde(default)]
    server_tool_use: Option<ResponsesServerToolUsage>,
    #[serde(default)]
    web_search_requests: Option<u64>,
}

#[derive(Deserialize, Default)]
struct ResponsesServerToolUsage {
    #[serde(default)]
    tool_search: u64,
    #[serde(default)]
    web_search_requests: u64,
}

/// The cached portion of the input OpenAI Responses reports.
#[derive(Deserialize, Default)]
struct ResponsesInputDetails {
    #[serde(default)]
    cached_tokens: u64,
    #[serde(default)]
    cache_write_tokens: u64,
}

/// The reasoning portion of the output OpenAI Responses reports.
#[derive(Deserialize, Default)]
struct ResponsesOutputDetails {
    #[serde(default)]
    reasoning_tokens: u64,
}

impl ResponsesUsage {
    fn normalize(self) -> Usage {
        let input = self.input_tokens_details.unwrap_or_default();
        let output = self.output_tokens_details.unwrap_or_default();
        Usage {
            uncached_input: self
                .input_tokens
                .saturating_sub(input.cached_tokens)
                .saturating_sub(input.cache_write_tokens),
            cache_read: input.cached_tokens,
            cache_write: input.cache_write_tokens,
            output: self.output_tokens,
            reasoning: output.reasoning_tokens,
            web_search_requests: self
                .web_search_requests
                .or_else(|| {
                    self.server_tool_use
                        .map(|usage| usage.web_search_requests.max(usage.tool_search))
                })
                .unwrap_or(0),
        }
    }
}

/// Normalizes one Responses `usage` object at either wire location.
pub(super) fn reported_usage(value: &Value) -> Option<Usage> {
    let reported = value
        .get("usage")
        .or_else(|| value.pointer("/response/usage"))?;
    let reported: ResponsesUsage = serde_json::from_value(reported.clone()).ok()?;
    Some(reported.normalize())
}

/// Builds the body of one OpenAI Responses call.
fn responses_body<'a>(
    request: &'a ChatRequest<'_>,
    reasoning: &Reasoning,
    include_summary: bool,
    include_cache_key: bool,
    include_disabled_tools: bool,
    include_native: bool,
    include_max_tool_calls: bool,
) -> ResponsesBody<'a> {
    let mut system_texts = Vec::new();
    let mut normalized: Vec<Vec<Value>> = Vec::with_capacity(request.messages.len());
    for message in &request.messages {
        let items = match message.role {
            ChatRole::System => {
                if let Some(text) = message.content.as_deref()
                    && !text.is_empty()
                {
                    system_texts.push(text);
                }
                Vec::new()
            }
            ChatRole::User => {
                let mut content = Vec::with_capacity(message.images.len() + 1);
                content.push(serde_json::json!({
                    "type": "input_text",
                    "text": message.content.as_deref().unwrap_or_default(),
                }));
                content.extend(message.images.iter().map(|image| {
                    serde_json::json!({
                        "type": "input_image",
                        "image_url": image_data_url(image),
                    })
                }));
                vec![serde_json::json!({
                    "role": "user",
                    "content": content,
                })]
            }
            ChatRole::Assistant => {
                let text = message.content.as_deref().unwrap_or_default();
                let mut items = Vec::new();
                if !text.is_empty() || message.tool_calls.is_empty() {
                    items.push(serde_json::json!({
                        "role": "assistant",
                        "content": [{"type": "output_text", "text": text}],
                    }));
                }
                for call in &message.tool_calls {
                    items.push(serde_json::json!({
                        "type": "function_call",
                        "call_id": call.id,
                        "name": call.name,
                        "arguments": call.arguments,
                    }));
                }
                items
            }
            ChatRole::Tool => {
                let output = if message.images.is_empty() {
                    serde_json::Value::String(
                        message.content.as_deref().unwrap_or_default().to_owned(),
                    )
                } else {
                    let mut content = Vec::with_capacity(message.images.len() + 1);
                    content.push(serde_json::json!({
                        "type": "input_text",
                        "text": message.content.as_deref().unwrap_or_default(),
                    }));
                    content.extend(message.images.iter().map(|image| {
                        serde_json::json!({
                            "type": "input_image",
                            "image_url": image_data_url(image),
                        })
                    }));
                    serde_json::Value::Array(content)
                };
                vec![serde_json::json!({
                    "type": "function_call_output",
                    "call_id": message.tool_call_id.as_deref().unwrap_or_default(),
                    "output": output,
                })]
            }
        };
        normalized.push(items);
    }

    let last_assistant = request
        .messages
        .iter()
        .rposition(|message| message.role == ChatRole::Assistant);
    let mut replayed_last_assistant = false;
    for (index, message) in request.messages.iter().enumerate() {
        if message.role == ChatRole::Assistant
            && let Some(items) = responses_items_from_state(
                request.message_continuation_state(message, ProviderProtocol::OpenAiResponses),
            )
        {
            normalized[index] = items;
            if Some(index) == last_assistant {
                replayed_last_assistant = true;
            }
        }
    }

    if let Some(index) = last_assistant
        && !replayed_last_assistant
        && index + 1 < request.messages.len()
        && request.messages[index + 1..]
            .iter()
            .all(|message| message.role == ChatRole::Tool)
        && let Some(items) = responses_continuation(request)
    {
        normalized[index] = items;
    }

    let system = system_texts.join("\n\n");
    let mut tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            // Responses API defaults `strict` to `true` on function tools,
            // which forces Models/gateways to synthesize values for optional
            // parameters (like `read_file` `offset`/`limit` on images or
            // unused union fields on `screen_act`). Neha tool schemas carry
            // genuine optional fields, so disable strict mode explicitly.
            serde_json::json!({
                "type": "function",
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.parameters,
                "strict": false,
            })
        })
        .collect();
    if include_native {
        tools.extend(web::native_tools(request));
    }
    // A private call that an endpoint refused keeps its tools off: without
    // `tool_choice: none` the Model could call one. The tool table leaves the
    // request only when no input item carries a tool round (`function_call`
    // or `function_call_output`), because a strict endpoint refuses those
    // beside an empty table; otherwise only the control goes, and the
    // instruction not to call a tool and the caller's refusal of any returned
    // call stand guard.
    let tools_off = request.disable_tools && !request.tools.is_empty();
    let drop_tools = tools_off && !include_disabled_tools && !carries_tool_round(&request.messages);
    ResponsesBody {
        model: request.model,
        instructions: if system.is_empty() {
            None
        } else {
            Some(system)
        },
        input: normalized.into_iter().flatten().collect(),
        tools: if drop_tools { Vec::new() } else { tools },
        tool_choice: (tools_off && include_disabled_tools).then_some("none"),
        max_tool_calls: if include_native && include_max_tool_calls {
            web::native_max_tool_calls(request)
        } else {
            None
        },
        prompt_cache_key: if include_cache_key {
            request.cache_key.as_deref()
        } else {
            None
        },
        stream: true,
        max_output_tokens: request.max_output,
        reasoning: reasoning.effort().map(|effort| ResponsesReasoning {
            summary: (include_summary && !effort.eq_ignore_ascii_case("none")).then_some("auto"),
            effort,
        }),
    }
}

/// The raw OpenAI Responses items to replay, when this Provider supplies them.
fn responses_items_from_state(state: Option<&Value>) -> Option<Vec<Value>> {
    let items = state?.get("items")?.as_array()?.clone();
    (!items.is_empty()).then_some(items)
}

fn responses_continuation(request: &ChatRequest<'_>) -> Option<Vec<Value>> {
    responses_items_from_state(request.continuation_state(ProviderProtocol::OpenAiResponses))
}

/// One OpenAI Responses stream event, decoded without an intermediate JSON tree
/// per token.
///
/// Every field is optional because the stream carries many event kinds; the
/// reducer below decides what each kind requires. Unknown fields are skipped
/// without allocating, and unknown event kinds fall through to an empty arm.
#[derive(Deserialize, Default)]
struct ResponsesStreamEvent {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    delta: Option<String>,
    #[serde(default)]
    item_id: Option<String>,
    #[serde(default)]
    item: Option<Value>,
    #[serde(default)]
    annotation: Option<Value>,
    /// `None` means the field was absent; `Some(None)` means it was `null`.
    #[serde(default, deserialize_with = "present_option")]
    response: Option<Option<Value>>,
}

/// Returns whether `kind` names an OpenAI Responses stream event this adapter
/// reads.
fn is_known_responses_event(kind: &str) -> bool {
    matches!(
        kind,
        "response.output_text.delta"
            | "response.reasoning_summary_text.delta"
            | "response.function_call_arguments.delta"
            | "response.output_item.done"
            | "response.output_item.added"
            | "response.output_text.annotation.added"
            | "response.completed"
            | "response.incomplete"
            | "response.failed"
            | "error"
    )
}

/// Classifies one failed OpenAI Responses event payload.
///
/// Failure payloads keep the payload-level classification the shared helpers
/// read: an over-long input is the context limit, a `response.usage` beside
/// the failure is kept, and the Provider's own retryability decides whether
/// the attempt is retried.
fn responses_stream_error(
    value: &Value,
    data: &str,
    usage: Usage,
    reported_cost_micro_usd: Option<u64>,
) -> ModelError {
    let message = provider_error(value, data);
    // A failed response whose own error fields name an over-long input is the
    // context limit, not a Provider fault.
    if says_input_too_long(value) {
        return ModelError::ContextTooLarge;
    }
    let (usage, reported_cost_micro_usd) = value
        .pointer("/response/usage")
        .and_then(|reported| serde_json::from_value::<ResponsesUsage>(reported.clone()).ok())
        .map_or((usage, reported_cost_micro_usd), |parsed| {
            let cost = parsed
                .cost
                .and_then(neha::usage::usd_f64_to_micro_usd)
                .or(reported_cost_micro_usd);
            (parsed.normalize(), cost)
        });
    ModelError::ProviderStream {
        message,
        usage,
        reported_cost_micro_usd,
        retryable: responses_error_retryable(value),
    }
}

/// Reads one OpenAI Responses stream into the shared reply vocabulary.
async fn read_responses_stream(
    response: reqwest::Response,
    request: &ChatRequest<'_>,
) -> Result<ChatReply, ModelError> {
    let mut events = response.bytes_stream().eventsource();
    let mut text = String::new();
    // The reasoning summary the stream showed so far. An output-limit cut
    // can leave the final `output` without the unfinished summary part, so
    // the streamed deltas are the fallback for the in-run retry.
    let mut reasoning_summary_delta = String::new();
    let mut items = Vec::new();
    let mut arguments: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    let mut usage = Usage::default();
    let mut activities = WebActivityCollector::default();
    let mut reported_cost_micro_usd: Option<u64> = None;
    let mut completed = false;
    let mut incomplete: Option<String> = None;
    let mut output: Option<Vec<Value>> = None;
    let mut stream_delta_seen = false;

    while let Some(event) = events.next().await {
        let event = event.map_err(super::stream_transport_error)?;
        let data = event.data.trim();
        let sse_event = event.event.as_str();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            break;
        }
        let event = match serde_json::from_str::<ResponsesStreamEvent>(data) {
            Ok(event) => event,
            Err(_) => {
                // A payload whose JSON has no string `type` still dispatches by
                // its SSE event name; anything else that fails typed decoding
                // is a malformed known event (or an unknown kind to ignore).
                let value: Value =
                    serde_json::from_str(data).map_err(|_| ModelError::Protocol {
                        usage,
                        reported_cost_micro_usd,
                    })?;
                let declared = value.get("type").and_then(Value::as_str).map(str::to_owned);
                let kind = declared.as_deref().unwrap_or(sse_event);
                if matches!(kind, "response.failed" | "error") {
                    return Err(responses_stream_error(
                        &value,
                        data,
                        usage,
                        reported_cost_micro_usd,
                    ));
                }
                if !is_known_responses_event(kind) {
                    continue;
                }
                if declared.is_some() {
                    return Err(ModelError::Protocol {
                        usage,
                        reported_cost_micro_usd,
                    });
                }
                let mut value = value;
                if let Value::Object(object) = &mut value {
                    object.insert("type".to_owned(), Value::String(kind.to_owned()));
                }
                serde_json::from_value::<ResponsesStreamEvent>(value).map_err(|_| {
                    ModelError::Protocol {
                        usage,
                        reported_cost_micro_usd,
                    }
                })?
            }
        };
        // Web activity arrives on whole `item`, `annotation`, and final
        // `response` payloads, never on the token deltas; observe those before
        // the arms below consume them.
        if let Some(item) = &event.item {
            activities.observe(item);
        }
        if let Some(annotation) = &event.annotation {
            activities.observe(annotation);
        }
        if let Some(Some(response)) = &event.response {
            activities.observe(response);
        }
        let kind = event.kind.as_deref().unwrap_or(sse_event);
        if !stream_delta_seen {
            let has_delta = event
                .delta
                .as_deref()
                .is_some_and(|delta| !delta.is_empty())
                || (kind == "response.output_item.added"
                    && event
                        .item
                        .as_ref()
                        .and_then(|item| item.get("type"))
                        .and_then(Value::as_str)
                        .is_some_and(|kind| kind == "function_call" || kind == "custom_tool_call"));
            if has_delta {
                stream_delta_seen = true;
                request.emit_first_stream_delta();
            }
        }
        match kind {
            "response.output_text.delta" => {
                if let Some(delta) = event.delta {
                    text.push_str(&delta);
                    request.emit_text_delta(&delta);
                }
            }
            "response.reasoning_summary_text.delta" => {
                if let Some(delta) = event.delta {
                    reasoning_summary_delta.push_str(&delta);
                }
            }
            "response.function_call_arguments.delta" => {
                if let (Some(item_id), Some(delta)) = (event.item_id, event.delta) {
                    arguments.entry(item_id).or_default().push_str(&delta);
                }
            }
            "response.output_item.done" => {
                if let Some(item) = event.item {
                    items.push(item);
                }
            }
            "response.completed" | "response.incomplete" => {
                completed = true;
                let Some(response) = event.response else {
                    return Err(ModelError::Protocol {
                        usage,
                        reported_cost_micro_usd,
                    });
                };
                let report = response.unwrap_or(Value::Null);
                if let Some(reported) = report.get("usage") {
                    let parsed = serde_json::from_value::<ResponsesUsage>(reported.clone())
                        .map_err(|_| ModelError::Protocol {
                            usage,
                            reported_cost_micro_usd,
                        })?;
                    if let Some(cost) = parsed.cost.and_then(neha::usage::usd_f64_to_micro_usd) {
                        reported_cost_micro_usd = Some(cost);
                    }
                    usage = parsed.normalize();
                    if let Some(count) = reported_search_requests(&report) {
                        usage.web_search_requests = count;
                    }
                }
                if let Some(raw) = report.get("output").and_then(Value::as_array) {
                    output = Some(raw.clone());
                }
                if let Some(reason) = report
                    .pointer("/incomplete_details/reason")
                    .and_then(Value::as_str)
                {
                    incomplete = Some(reason.to_owned());
                }
            }
            "response.failed" | "error" => {
                // Failure payloads are rare terminal events; classify them
                // through the same helpers every other protocol path uses.
                let value: Value =
                    serde_json::from_str(data).map_err(|_| ModelError::Protocol {
                        usage,
                        reported_cost_micro_usd,
                    })?;
                return Err(responses_stream_error(
                    &value,
                    data,
                    usage,
                    reported_cost_micro_usd,
                ));
            }
            _ => {}
        }
    }

    if let Some(reason) = incomplete {
        let truncated_tool_call = !arguments.is_empty()
            || output
                .as_deref()
                .into_iter()
                .flatten()
                .chain(items.iter())
                .any(|item| item.get("type").and_then(Value::as_str) == Some("function_call"));
        let truncated_tool_name = output
            .as_deref()
            .into_iter()
            .flatten()
            .chain(items.iter())
            .filter(|item| item.get("type").and_then(Value::as_str) == Some("function_call"))
            .find_map(|item| {
                let name = item.get("name").and_then(Value::as_str)?.trim();
                (!name.is_empty()).then(|| name.to_owned())
            });
        return Err(match reason.as_str() {
            "max_output_tokens" => ModelError::Truncated {
                usage: Box::new(usage),
                reported_cost_micro_usd,
                partial_text: super::partial_text(text),
                partial_reasoning: responses_reasoning(
                    output.as_deref().unwrap_or(&items),
                    usage.reasoning,
                )
                .and_then(|reasoning| reasoning.text)
                .or_else(|| super::partial_text(reasoning_summary_delta)),
                truncated_tool_call,
                truncated_tool_name,
            },
            "content_filter" => ModelError::Filtered {
                usage,
                reported_cost_micro_usd,
            },
            _ => ModelError::Protocol {
                usage,
                reported_cost_micro_usd,
            },
        });
    }
    if !completed {
        return Err(ModelError::StreamEnded {
            usage,
            reported_cost_micro_usd,
        });
    }

    let output = output.unwrap_or(items);
    if usage.web_search_requests == 0 {
        usage.web_search_requests = count_search_calls(&output);
    }
    let tool_calls = responses_tool_calls(&output, &arguments);
    let reasoning = responses_reasoning(&output, usage.reasoning);
    let web_activities = activities.into_records(usage.web_search_requests);
    if text.is_empty() && tool_calls.is_empty() && web_activities.is_empty() && !request.allow_empty
    {
        return Err(ModelError::Empty {
            usage,
            reported_cost_micro_usd,
        });
    }
    let continuation = if tool_calls.is_empty() && web_activities.is_empty() {
        None
    } else {
        Some(neha::Continuation {
            protocol: protocol_wire(ProviderProtocol::OpenAiResponses),
            provider: request.provider.to_owned(),
            model: request.model.to_owned(),
            state: serde_json::json!({"items": output}),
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

/// The plaintext summaries among the final Responses output items, in order.
fn responses_reasoning(items: &[Value], reasoning_tokens: u64) -> Option<ReasoningCapture> {
    let mut text = String::new();
    for item in items
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("reasoning"))
    {
        if let Some(summary) = item.get("summary").and_then(Value::as_array) {
            for part in summary {
                if let Some(part) = part.get("text").and_then(Value::as_str) {
                    text.push_str(part);
                }
            }
        }
    }
    if text.trim().is_empty() {
        (reasoning_tokens > 0).then_some(ReasoningCapture {
            text: None,
            redacted: true,
        })
    } else {
        Some(ReasoningCapture {
            text: Some(text),
            redacted: false,
        })
    }
}

/// The tool calls among the final OpenAI Responses output items, in order.
fn responses_tool_calls(
    items: &[Value],
    arguments: &std::collections::BTreeMap<String, String>,
) -> Vec<ChatToolCall> {
    let mut calls = Vec::new();
    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("function_call") {
            continue;
        }
        let mut call_arguments = item
            .get("arguments")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if call_arguments.is_empty()
            && let Some(item_id) = item.get("id").and_then(Value::as_str)
            && let Some(accumulated) = arguments.get(item_id)
        {
            call_arguments.clone_from(accumulated);
        }
        calls.push(ChatToolCall {
            id: item
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            name: item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            arguments: call_arguments,
        });
    }
    calls
}

#[cfg(test)]
mod tests;
