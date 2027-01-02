//! The Anthropic Messages protocol adapter.
//!
//! This module owns the Messages wire shapes and translates its streaming
//! replies into the shared Model vocabulary.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use eventsource_stream2::Eventsource;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::web::activity::WebActivityCollector;
use super::{
    ChatMessage, ChatReply, ChatRequest, ChatRole, ChatToolCall, ModelClient, ModelError,
    ProviderProtocol, Reasoning, ReasoningCapture, Usage, carries_tool_round, present_option,
    protocol_wire, provider_error, refuses_parameter, rejects_named_field, rejects_tool_choice,
    says_input_too_long, send, web,
};

/// The Anthropic API version this adapter speaks.
pub(super) const ANTHROPIC_VERSION: &str = "2023-06-01";

pub(super) async fn anthropic_messages(
    client: &ModelClient,
    request: &ChatRequest<'_>,
    reasoning: &Reasoning,
) -> Result<ChatReply, ModelError> {
    let url = format!("{}/messages", request.base_url.trim_end_matches('/'));
    // The optional controls degrade one way only. Each field is tried at
    // most once, so a compatible endpoint that refuses several of them still
    // gets a request without every control it named.
    let mut include_cache = true;
    let mut include_disabled_tools = request.disable_tools && !request.tools.is_empty();
    let mut include_native = web::native_fields_enabled(client, request);
    let mut speculatively_stripped_native = false;
    let custom_host = !web::is_official_host(request);
    let has_system = !system_text(request).trim().is_empty();
    let (response, thinking_budget) = loop {
        let (body, thinking_budget) = anthropic_body(
            request,
            reasoning,
            include_cache,
            include_disabled_tools,
            include_native,
        );
        match send(
            client
                .post_for_scope(&url, request.provider_scope)?
                .header("x-api-key", request.api_key)
                .header("anthropic-version", ANTHROPIC_VERSION)
                .json(&body),
            request,
        )
        .await
        {
            Ok(response) => {
                if speculatively_stripped_native {
                    web::remember_native_refusal(client, request);
                }
                break (response, thinking_budget);
            }
            Err(error) if error.http_status().is_some_and(refuses_parameter) => {
                // An older proxy may refuse the cached system block only
                // because it is an array; a blank system is never the field
                // to drop because this request sends none.
                let rejected_cache = include_cache
                    && (rejects_named_field(&error, "cache_control")
                        || (has_system && rejects_system_field(&error)));
                let rejected_tools = include_disabled_tools && rejects_tool_choice(&error);
                let rejected_native = include_native && web::rejects_native_fields(&error, request);
                if rejected_cache || rejected_tools || rejected_native {
                    include_cache &= !rejected_cache;
                    include_disabled_tools &= !rejected_tools;
                    if rejected_native {
                        include_native = false;
                        web::remember_native_refusal(client, request);
                    }
                    continue;
                }
                // On a custom proxy or relay, an opaque 400/422 may refuse
                // server tools without naming them; retry once without native
                // tools and remember the refusal only if that retry succeeds.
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

    read_anthropic_stream(response, request, thinking_budget).await
}

/// The system instruction one request sends, joined the way the body sends it.
fn system_text(request: &ChatRequest<'_>) -> String {
    system_text_and_single(request).0
}

/// The system instruction one request sends and whether it came from exactly
/// one non-empty System Message.
///
/// Only a single System Message can be split by `static_system_bytes`: joining
/// several Messages with `\n\n` would make an offset into one Message
/// ambiguous.
fn system_text_and_single(request: &ChatRequest<'_>) -> (String, bool) {
    let mut texts = Vec::new();
    for message in &request.messages {
        if message.role == ChatRole::System
            && let Some(text) = message.content.as_deref()
            && !text.trim().is_empty()
        {
            texts.push(text);
        }
    }

    let single = texts.len() == 1;
    (texts.join("\n\n"), single)
}

/// Whether a 400 says the Anthropic `system` field itself is unacceptable.
///
/// A structured `param` names the field authoritatively. A prose error only
/// matches when `system` stands alone as a field and the text names a type
/// complaint or a refusal: a message that merely contains the substring
/// (`system_prompt`, or another field's value) never costs a retry.
fn rejects_system_field(error: &ModelError) -> bool {
    let ModelError::Request { body, .. } = error else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return names_rejected_system(body);
    };
    for base in ["/error", "/response/error", ""] {
        let Some(error) = value.pointer(base) else {
            continue;
        };
        if let Some(param) = error.get("param").and_then(Value::as_str)
            && !param.is_empty()
        {
            // A structured parameter is authoritative: the `system`
            // fallback never answers for a sibling such as `messages`.
            if param == "system" {
                return true;
            }
            continue;
        }
        if ["message", "code", "type"]
            .iter()
            .filter_map(|name| error.get(*name).and_then(Value::as_str))
            .any(names_rejected_system)
        {
            return true;
        }
    }
    false
}

/// Whether one attempt text names `system` itself as a rejected field.
///
/// The word must stand on its own: `system_prompt` is a different field. A
/// field-naming text either describes the type the field should have or
/// refuses the field next to its name.
fn names_rejected_system(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    for (at, _) in text.match_indices("system") {
        let before = text.get(..at).unwrap_or_default();
        let after = text.get(at + "system".len()..).unwrap_or_default();
        let starts_a_token = before
            .chars()
            .next_back()
            .is_none_or(|character| !is_field_character(character));
        let ends_a_token = after
            .chars()
            .next()
            .is_none_or(|character| !is_field_character(character));
        if !starts_a_token || !ends_a_token {
            continue;
        }
        let rest = after.trim_start_matches(['`', '\'', '"', ':', ' ', '=']);
        let type_complaint = (rest.starts_with("must be")
            || rest.starts_with("should be")
            || rest.starts_with("expected "))
            && (rest.contains("string") || rest.contains("array") || rest.contains("text block"));
        let refusal = [
            "is not supported",
            "not supported",
            "is unsupported",
            "unsupported",
            "is unknown",
            "unknown parameter",
            "unknown field",
            "invalid parameter",
            "invalid field",
            "extra inputs",
            "not permitted",
        ]
        .iter()
        .any(|phrase| rest.starts_with(phrase));
        let named_after_refusal = {
            let head = before
                .trim_end_matches(['`', '\'', '"', ':', ' ', '='])
                .rsplit(['.', ';', ','])
                .next()
                .unwrap_or_default()
                .trim();
            [
                "unsupported parameter",
                "unknown parameter",
                "invalid parameter",
                "unsupported field",
                "unknown field",
                "invalid field",
            ]
            .iter()
            .any(|phrase| head.ends_with(phrase))
        };
        if type_complaint || refusal || named_after_refusal {
            return true;
        }
    }
    false
}

/// Whether one character continues a field identifier.
fn is_field_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

/// Whether an Anthropic error inside the stream is worth retrying.
fn anthropic_error_retryable(value: &Value) -> bool {
    let kind = value
        .pointer("/error/type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    !matches!(
        kind,
        "invalid_request_error"
            | "authentication_error"
            | "permission_error"
            | "not_found_error"
            | "request_too_large"
    )
}

/// The request body of one Anthropic Messages call.
#[derive(Serialize)]
struct AnthropicBody<'a> {
    model: &'a str,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<AnthropicSystem>,
    messages: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<AnthropicToolChoice>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<AnthropicThinking>,
}

/// The system instruction, with or without its cache breakpoint.
///
/// The cached form is one text block carrying `cache_control`, or two blocks
/// when the caller split the static prefix from the trailing dynamic sections
/// (only the first block carries the breakpoint). The fallback form is the
/// plain string a proxy that refuses the marker reads. Anthropic's prefix
/// order is `tools → system → messages`, so the system breakpoint caches the
/// whole tool table with it.
#[derive(Serialize)]
#[serde(untagged)]
enum AnthropicSystem {
    /// The plain form a fallback request sends.
    Text(String),
    /// The cached form: one block, or a static block plus a dynamic tail.
    Blocks(Vec<AnthropicSystemBlock>),
}

/// One system text block.
#[derive(Serialize)]
struct AnthropicSystemBlock {
    #[serde(rename = "type")]
    kind: &'static str,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<AnthropicCacheControl>,
}

/// The breakpoint marker an Anthropic content block carries.
#[derive(Serialize, Clone, Copy)]
struct AnthropicCacheControl {
    #[serde(rename = "type")]
    kind: &'static str,
}

/// The one breakpoint marker a request reuses.
const EPHEMERAL: AnthropicCacheControl = AnthropicCacheControl { kind: "ephemeral" };

/// How Anthropic Messages should choose a tool to call.
#[derive(Serialize)]
struct AnthropicToolChoice {
    #[serde(rename = "type")]
    kind: &'static str,
}

/// How much thought Anthropic Messages should give the reply.
#[derive(Serialize)]
struct AnthropicThinking {
    #[serde(rename = "type")]
    kind: &'static str,
    budget_tokens: u32,
}

/// The usage Anthropic Messages reports.
#[derive(Deserialize, Default)]
struct AnthropicUsage {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens_details: Option<AnthropicOutputDetails>,
    #[serde(default)]
    cost: Option<f64>,
    #[serde(default)]
    server_tool_use: Option<AnthropicServerToolUsage>,
}

#[derive(Deserialize, Default)]
struct AnthropicServerToolUsage {
    #[serde(default)]
    web_search_requests: u64,
}

/// The thinking portion of the output Anthropic Messages reports.
#[derive(Deserialize, Default)]
struct AnthropicOutputDetails {
    #[serde(default)]
    thinking_tokens: u64,
}

impl AnthropicUsage {
    fn apply(self, usage: &mut Usage, reported_cost_micro_usd: &mut Option<u64>) {
        if let Some(tokens) = self.input_tokens {
            usage.uncached_input = tokens;
        }
        if let Some(tokens) = self.output_tokens {
            usage.output = tokens;
        }
        if let Some(tokens) = self.cache_read_input_tokens {
            usage.cache_read = tokens;
        }
        if let Some(tokens) = self.cache_creation_input_tokens {
            usage.cache_write = tokens;
        }
        if let Some(details) = self.output_tokens_details {
            usage.reasoning = details.thinking_tokens;
        }
        if let Some(cost) = self.cost.and_then(neha::usage::usd_f64_to_micro_usd) {
            *reported_cost_micro_usd = Some(cost);
        }
        if let Some(count) = self.server_tool_use {
            usage.web_search_requests = count.web_search_requests;
        }
    }
}

/// Normalizes one Anthropic `usage` object without its reported cost.
pub(super) fn reported_usage(value: &Value) -> Option<Usage> {
    let reported: AnthropicUsage = serde_json::from_value(value.get("usage")?.clone()).ok()?;
    let mut usage = Usage::default();
    let mut reported_cost_micro_usd = None;
    reported.apply(&mut usage, &mut reported_cost_micro_usd);
    Some(usage)
}

/// One content block of an Anthropic Messages reply, as it streams.
#[derive(Default)]
struct AnthropicBlock {
    /// The complete start block, including vendor extension fields that must
    /// survive unchanged in the next turn's continuation.
    raw: Value,
    kind: String,
    text: String,
    thinking: String,
    signature: String,
    data: String,
    id: String,
    name: String,
    input: Value,
    partial_json: String,
}

impl AnthropicBlock {
    fn start(block: Option<AnthropicBlockStart>) -> Self {
        let Some(block) = block else {
            return Self::default();
        };
        let AnthropicBlockStart {
            kind,
            text,
            thinking,
            data,
            id,
            name,
            input,
            extra,
        } = block;
        // Rebuild the raw start block for continuation: vendor extension
        // fields live in `extra`, and present known fields keep their
        // original JSON shape.
        let mut raw = extra;
        if let Some(kind) = &kind {
            raw.insert("type".to_owned(), Value::String(kind.clone()));
        }
        if let Some(text) = &text {
            raw.insert("text".to_owned(), Value::String(text.clone()));
        }
        if let Some(thinking) = &thinking {
            raw.insert("thinking".to_owned(), Value::String(thinking.clone()));
        }
        if let Some(data) = &data {
            raw.insert("data".to_owned(), Value::String(data.clone()));
        }
        if let Some(id) = &id {
            raw.insert("id".to_owned(), Value::String(id.clone()));
        }
        if let Some(name) = &name {
            raw.insert("name".to_owned(), Value::String(name.clone()));
        }
        match &input {
            None => {}
            Some(None) => {
                raw.insert("input".to_owned(), Value::Null);
            }
            Some(Some(input)) => {
                raw.insert("input".to_owned(), input.clone());
            }
        }
        Self {
            raw: Value::Object(raw),
            kind: kind.unwrap_or_default(),
            text: text.unwrap_or_default(),
            thinking: thinking.unwrap_or_default(),
            id: id.unwrap_or_default(),
            name: name.unwrap_or_default(),
            input: match input {
                None => Value::Object(serde_json::Map::new()),
                Some(None) => Value::Null,
                Some(Some(input)) => input,
            },
            signature: String::new(),
            data: data.unwrap_or_default(),
            partial_json: String::new(),
        }
    }

    /// Appends one content delta; the text it appended, if it was a text
    /// delta, is returned for the reply's streaming sink.
    fn push_delta<'a>(&mut self, delta: &'a AnthropicDelta) -> Option<&'a str> {
        match delta.kind.as_deref().unwrap_or_default() {
            "text_delta" => {
                let text = delta.text.as_deref()?;
                self.text.push_str(text);
                Some(text)
            }
            "thinking_delta" => {
                if let Some(thinking) = delta.thinking.as_deref() {
                    self.thinking.push_str(thinking);
                }
                None
            }
            "signature_delta" => {
                if let Some(signature) = delta.signature.as_deref() {
                    self.signature.push_str(signature);
                }
                None
            }
            "input_json_delta" => {
                if let Some(partial) = delta.partial_json.as_deref() {
                    self.partial_json.push_str(partial);
                }
                None
            }
            "citations_delta" => {
                let object = self.raw.as_object_mut()?;
                let citations = object
                    .entry("citations")
                    .or_insert_with(|| Value::Array(Vec::new()));
                if !citations.is_array() {
                    *citations = Value::Array(Vec::new());
                }
                if let Some(citation) = delta.citation.as_ref() {
                    citations
                        .as_array_mut()
                        .expect("citations array")
                        .push(citation.clone());
                } else if let Some(added) = delta.citations.as_ref().and_then(Value::as_array) {
                    citations
                        .as_array_mut()
                        .expect("citations array")
                        .extend(added.iter().cloned());
                }
                None
            }
            _ => None,
        }
    }

    fn tool_input(&self) -> Value {
        serde_json::from_str::<Value>(&self.partial_json)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| self.input.clone())
    }

    /// The raw arguments, even when they are not valid JSON: the loop, not
    /// the adapter, decides whether a call can run.
    fn tool_arguments(&self) -> String {
        if self.partial_json.is_empty() {
            self.input.to_string()
        } else {
            self.partial_json.clone()
        }
    }

    fn finish(&self) -> Option<Value> {
        let mut block = self.raw.clone();
        match self.kind.as_str() {
            "text" => {
                block["text"] = Value::String(self.text.clone());
                Some(block)
            }
            "thinking" => {
                block["thinking"] = Value::String(self.thinking.clone());
                if !self.signature.is_empty() {
                    block["signature"] = Value::String(self.signature.clone());
                }
                Some(block)
            }
            "tool_use" | "server_tool_use" => {
                block["id"] = Value::String(self.id.clone());
                block["name"] = Value::String(self.name.clone());
                block["input"] = self.tool_input();
                Some(block)
            }
            "redacted_thinking" => Some(serde_json::json!({
                "type": "redacted_thinking",
                "data": self.data,
            })),
            _ => Some(block),
        }
    }
}

/// Encodes one image as the base64 content block Anthropic reads.
fn anthropic_image_block(image: &super::ChatImage) -> Value {
    serde_json::json!({
        "type": "image",
        "source": {
            "type": "base64",
            "media_type": image.media_type,
            "data": STANDARD.encode(&image.bytes),
        },
    })
}

/// Builds the body of one Anthropic Messages call and the budget it sends.
///
/// The returned budget is the one the call really sends, so the continuation
/// records it: a tool round keeps the configuration its native turn used even
/// after an Admin edits the Model's mapping.
fn anthropic_body<'a>(
    request: &'a ChatRequest<'_>,
    reasoning: &Reasoning,
    cache: bool,
    disable_tools: bool,
    include_native: bool,
) -> (AnthropicBody<'a>, Option<u32>) {
    let native_assistant = request
        .messages
        .iter()
        .rposition(|message| message.role == ChatRole::Assistant);
    // A tool round ends with `Tool` results, optionally followed by a trailing
    // synthetic `User` note (such as a one-shot note or truncation retry hint)
    // that merges into the same Anthropic `user` message alongside the
    // `tool_result` blocks. In both shapes, Anthropic requires the assistant
    // turn's signed thinking blocks (and matching budget) to stay intact or
    // extended thinking to be omitted.
    let needs_native_turn = native_assistant.is_some_and(|index| {
        index + 1 < request.messages.len()
            && request.messages[index + 1].role == ChatRole::Tool
            && request.messages[index + 1..]
                .iter()
                .all(|message| matches!(message.role, ChatRole::Tool | ChatRole::User))
    });
    let native_state = native_assistant
        .and_then(|index| {
            request.message_continuation_state(
                &request.messages[index],
                ProviderProtocol::AnthropicMessages,
            )
        })
        .or_else(|| request.continuation_state(ProviderProtocol::AnthropicMessages));
    let mut native_blocks = native_assistant
        .filter(|_| needs_native_turn)
        .and_then(|_| anthropic_blocks_from_state(native_state?));
    // Anthropic requires a tool round to keep the thinking configuration it
    // started with. If the native turn is missing, or carries no signed
    // thinking block, asking for thinking again would be rejected.
    let native_thinking = native_blocks
        .as_deref()
        .is_some_and(has_signed_thinking_block);
    // Anthropic Messages requires a positive `max_tokens` on every request;
    // when the Model's output limit was not stated, use a modern default that
    // leaves room for both reasoning and tool calls.
    const ANTHROPIC_UNSTATED_MAX_TOKENS: u32 = 16_384;
    let max_tokens = request.max_output.unwrap_or(ANTHROPIC_UNSTATED_MAX_TOKENS);
    // A tool round needs its signed native turn and the budget that turn was
    // called with. The current mapping never fills in for it: an edited value
    // beside the original signed blocks would make Anthropic reject the call.
    // Without a recoverable budget the round recovers the way a lost native
    // turn does, continuing without extended thinking.
    let thinking_budget = if needs_native_turn {
        if !native_thinking {
            None
        } else {
            match stored_anthropic_budget_from_state(native_state) {
                Some(stored) if stored >= 1024 && stored < max_tokens => Some(stored),
                // A refreshed output limit can fall below the stored budget;
                // sending it would be an invalid body.
                _ => {
                    native_blocks = None;
                    None
                }
            }
        }
    } else {
        match reasoning {
            Reasoning::Budget(tokens) => anthropic_budget(*tokens, max_tokens),
            Reasoning::None | Reasoning::Effort(_) => None,
        }
    };

    let mut messages = Vec::new();
    let mut tool_results = Vec::new();
    for (index, message) in request.messages.iter().enumerate() {
        match message.role {
            ChatRole::System => {}
            ChatRole::User => {
                flush_tool_results(&mut messages, &mut tool_results);
                let mut content = Vec::with_capacity(message.images.len() + 1);
                if let Some(text) = message.content.as_deref().filter(|text| !text.is_empty()) {
                    content.push(serde_json::json!({"type": "text", "text": text}));
                }
                content.extend(message.images.iter().map(anthropic_image_block));
                // Anthropic refuses an empty content array and forbids
                // consecutive `user` messages (including a user note right
                // after flushed `tool_result` blocks). Merge into the prior
                // `user` turn's content array whenever one already sits at
                // the tail.
                if let Some(last) = messages.last_mut().filter(|entry| entry["role"] == "user")
                    && let Some(existing) = last["content"].as_array_mut()
                {
                    existing.extend(content);
                } else {
                    if content.is_empty() {
                        content.push(serde_json::json!({"type": "text", "text": ""}));
                    }
                    messages.push(serde_json::json!({
                        "role": "user",
                        "content": content,
                    }));
                }
            }
            ChatRole::Assistant => {
                flush_tool_results(&mut messages, &mut tool_results);
                let blocks = if Some(index) == native_assistant {
                    native_blocks
                        .as_ref()
                        .map_or_else(|| anthropic_content_blocks(message), Clone::clone)
                } else {
                    anthropic_retained_blocks(message, request, thinking_budget)
                        .unwrap_or_else(|| anthropic_content_blocks(message))
                };
                if !blocks.is_empty() {
                    let is_thinking = |block: &Value| {
                        matches!(
                            block["type"].as_str(),
                            Some("thinking" | "redacted_thinking")
                        )
                    };
                    let last_is_assistant = messages
                        .last()
                        .is_some_and(|entry| entry["role"] == "assistant");
                    let can_merge = last_is_assistant
                        && messages
                            .last()
                            .and_then(|entry| entry["content"].as_array())
                            .is_some_and(|existing| {
                                !existing.iter().any(is_thinking)
                                    && !existing.iter().any(|b| b["type"] == "tool_use")
                            })
                        && !blocks.iter().any(is_thinking);
                    if can_merge {
                        if let Some(existing) = messages
                            .last_mut()
                            .and_then(|entry| entry["content"].as_array_mut())
                        {
                            existing.extend(blocks);
                        }
                    } else {
                        if last_is_assistant {
                            // Keep signed thinking or tool_use assistant turns
                            // intact at index 0 by inserting a User separator.
                            messages.push(serde_json::json!({
                                "role": "user",
                                "content": [{"type": "text", "text": "[Continued]"}],
                            }));
                        }
                        messages.push(serde_json::json!({"role": "assistant", "content": blocks}));
                    }
                }
            }
            ChatRole::Tool => {
                let content = if message.images.is_empty() {
                    serde_json::Value::String(
                        message.content.as_deref().unwrap_or_default().to_owned(),
                    )
                } else {
                    let mut blocks = Vec::with_capacity(message.images.len() + 1);
                    blocks.push(serde_json::json!({
                        "type": "text",
                        "text": message.content.as_deref().unwrap_or_default(),
                    }));
                    blocks.extend(message.images.iter().map(anthropic_image_block));
                    serde_json::Value::Array(blocks)
                };
                tool_results.push(serde_json::json!({
                    "type": "tool_result",
                    "tool_use_id": message.tool_call_id.as_deref().unwrap_or_default(),
                    "content": content,
                }));
            }
        }
    }
    flush_tool_results(&mut messages, &mut tool_results);
    // Anthropic requires the first message in `messages` to have role `user`.
    // Guard against any edge case where history starts with an assistant turn.
    if messages
        .first()
        .is_some_and(|entry| entry["role"] == "assistant")
    {
        messages.insert(
            0,
            serde_json::json!({
                "role": "user",
                "content": [{"type": "text", "text": "[Continued]"}],
            }),
        );
    }

    let (system, single_system) = system_text_and_single(request);
    // A private call that an endpoint refused keeps its tools off: without
    // `tool_choice: none` the Model could call one. Anthropic refuses a
    // `tool_use` block or a `tool_result` beside an empty tool table, so the
    // table leaves the request only when no Message carries a tool round;
    // otherwise only the control goes, and the instruction not to call a
    // tool and the caller's refusal of any returned call stand guard.
    let tools_off = request.disable_tools && !request.tools.is_empty();
    let drop_tools = tools_off && !disable_tools && !carries_tool_round(&request.messages);
    let mut tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            serde_json::json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.parameters,
            })
        })
        .collect();
    if include_native {
        tools.extend(web::native_tools(request));
    }
    let tools = if drop_tools { Vec::new() } else { tools };
    // The message breakpoints stay within Anthropic's four-slot bound: a stable
    // history boundary before the current turn (BP2) and the last cacheable
    // message (BP3). BP1 is the static system prefix when it can be split.
    if cache {
        let bp3 = last_cacheable_message_index(&messages);
        if let Some(boundary) = stable_history_boundary(&messages, bp3) {
            attach_cache_control_to_message(&mut messages[boundary]);
        }
        attach_message_cache_control(&mut messages);
    }
    let tool_choice = (tools_off && disable_tools).then_some(AnthropicToolChoice { kind: "none" });
    let thinking = thinking_budget.map(|budget_tokens| AnthropicThinking {
        kind: "enabled",
        budget_tokens,
    });

    let static_split = single_system
        .then_some(request.static_system_bytes)
        .flatten()
        .filter(|&bytes| {
            bytes > 0
                && bytes < system.len()
                && system.is_char_boundary(bytes)
                && !system[..bytes].trim().is_empty()
                && !system[bytes..].trim().is_empty()
        });
    let system_field = if system.is_empty() {
        None
    } else if cache {
        let blocks = match static_split {
            Some(bytes) => vec![
                AnthropicSystemBlock {
                    kind: "text",
                    text: system[..bytes].to_owned(),
                    cache_control: Some(EPHEMERAL),
                },
                AnthropicSystemBlock {
                    kind: "text",
                    text: system[bytes..].to_owned(),
                    cache_control: None,
                },
            ],
            None => vec![AnthropicSystemBlock {
                kind: "text",
                text: system,
                cache_control: Some(EPHEMERAL),
            }],
        };
        Some(AnthropicSystem::Blocks(blocks))
    } else {
        Some(AnthropicSystem::Text(system))
    };

    (
        AnthropicBody {
            model: request.model,
            max_tokens,
            system: system_field,
            messages,
            tools,
            tool_choice,
            stream: true,
            thinking,
        },
        thinking_budget,
    )
}

/// Whether one Anthropic content block can carry a cache breakpoint.
fn is_cacheable_block(block: &Value) -> bool {
    match block.get("type").and_then(Value::as_str) {
        Some("text") => block
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty()),
        Some("tool_result" | "image") => true,
        _ => false,
    }
}

/// Whether one Anthropic message has at least one cacheable content block.
fn message_has_cacheable_block(message: &Value) -> bool {
    match message.get("content") {
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(Value::Array(blocks)) => blocks.iter().any(is_cacheable_block),
        _ => false,
    }
}

/// Attaches a cache breakpoint to the last cacheable block of one message.
///
/// A string content becomes a one-block array, which is the only form that can
/// carry the marker. Returns whether the message received a breakpoint.
fn attach_cache_control_to_message(message: &mut Value) -> bool {
    let Some(content) = message.get_mut("content") else {
        return false;
    };
    match content {
        Value::String(text) if !text.trim().is_empty() => {
            let text = std::mem::take(text);
            *content = serde_json::json!([
                {
                    "type": "text",
                    "text": text,
                    "cache_control": {"type": "ephemeral"},
                }
            ]);
            true
        }
        Value::Array(blocks) => {
            if let Some(block) = blocks
                .iter_mut()
                .rev()
                .find(|block| is_cacheable_block(block))
            {
                block["cache_control"] = serde_json::json!({"type": "ephemeral"});
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

/// Returns the index of the last Anthropic message that can carry a
/// breakpoint.
fn last_cacheable_message_index(messages: &[Value]) -> Option<usize> {
    messages.iter().rposition(message_has_cacheable_block)
}

/// Whether one Anthropic message is an assistant turn carrying tool calls.
fn is_assistant_tool_use_message(message: &Value) -> bool {
    message["role"] == "assistant"
        && message["content"]
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "tool_use"))
}

/// Whether one Anthropic user message carries tool results (a converted Tool
/// message, optionally merged with a trailing User hint).
fn is_tool_result_user_message(message: &Value) -> bool {
    message["role"] == "user"
        && message["content"]
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "tool_result"))
}

/// Whether one Anthropic message is a plain user turn.
fn is_plain_user_message(message: &Value) -> bool {
    message["role"] == "user" && !is_tool_result_user_message(message)
}

/// Finds the stable history boundary before the current Run's trigger User
/// turn (BP2).
///
/// Trailing tool results, assistant tool-call turns, and the current trigger
/// User turn belong to the active turn; the last cacheable message before them
/// stays at the same position across every step of a multi-step tool loop.
/// A boundary that would coincide with the last-message breakpoint (BP3) is
/// omitted rather than duplicated.
fn stable_history_boundary(messages: &[Value], bp3: Option<usize>) -> Option<usize> {
    let mut end = messages.len();
    while end > 0 {
        let message = &messages[end - 1];
        if is_assistant_tool_use_message(message) || is_tool_result_user_message(message) {
            end -= 1;
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let candidate_end = if is_plain_user_message(&messages[end - 1]) {
        end - 1
    } else {
        end
    };
    let index = messages[..candidate_end]
        .iter()
        .rposition(message_has_cacheable_block)?;
    (Some(index) != bp3).then_some(index)
}

/// Attaches the message breakpoint to the last content block that can carry it.
///
/// A message whose blocks are all empty text or thinking state would make
/// Anthropic reject the marker, so the search continues to the message before
/// it. A string content becomes a one-block array, which is the only form that
/// can carry the marker.
fn attach_message_cache_control(messages: &mut [Value]) {
    for message in messages.iter_mut().rev() {
        if attach_cache_control_to_message(message) {
            return;
        }
    }
}

/// Whether one Anthropic content block is a thinking or redacted-thinking block.
fn is_thinking_block(block: &Value) -> bool {
    matches!(
        block.get("type").and_then(Value::as_str),
        Some("thinking" | "redacted_thinking")
    )
}

/// Whether one Anthropic thinking block carries the cryptographic payload
/// Anthropic requires when replaying it in a later turn.
fn is_valid_signed_thinking_block(block: &Value) -> bool {
    match block.get("type").and_then(Value::as_str) {
        Some("thinking") => block
            .get("signature")
            .and_then(Value::as_str)
            .is_some_and(|signature| !signature.is_empty()),
        Some("redacted_thinking") => block
            .get("data")
            .and_then(Value::as_str)
            .is_some_and(|data| !data.is_empty()),
        _ => false,
    }
}

/// Whether a native assistant turn carries a signed thinking block.
fn has_signed_thinking_block(blocks: &[Value]) -> bool {
    blocks.iter().any(is_valid_signed_thinking_block)
}

/// Groups the tool results that arrived since the last other Message.
fn flush_tool_results(messages: &mut Vec<Value>, tool_results: &mut Vec<Value>) {
    if !tool_results.is_empty() {
        messages.push(serde_json::json!({
            "role": "user",
            "content": std::mem::take(tool_results),
        }));
    }
}

/// The content blocks an assistant Message contributes to the history.
fn anthropic_content_blocks(message: &ChatMessage) -> Vec<Value> {
    let mut blocks = Vec::new();
    if let Some(text) = message.content.as_deref()
        && !text.is_empty()
    {
        blocks.push(serde_json::json!({"type": "text", "text": text}));
    }
    for call in &message.tool_calls {
        let input = serde_json::from_str::<Value>(&call.arguments)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        blocks.push(serde_json::json!({
            "type": "tool_use",
            "id": call.id,
            "name": call.name,
            "input": input,
        }));
    }
    blocks
}

/// The raw Anthropic content blocks stored in one continuation state.
///
/// Rejects empty block arrays so a corrupted continuation never drops an
/// assistant turn and leaves orphaned `tool_result` blocks behind.
fn anthropic_blocks_from_state(state: &Value) -> Option<Vec<Value>> {
    let blocks = state.get("blocks")?.as_array()?.clone();
    (!blocks.is_empty()).then_some(blocks)
}

/// Replays an earlier assistant step's native Anthropic blocks within the same
/// Run so signed thinking blocks remain byte-identical across multi-step tool
/// loops (preserving KV prefix cache) whenever thinking stays enabled with a
/// compatible budget.
fn anthropic_retained_blocks(
    message: &ChatMessage,
    request: &ChatRequest<'_>,
    thinking_budget: Option<u32>,
) -> Option<Vec<Value>> {
    let state = request.message_continuation_state(message, ProviderProtocol::AnthropicMessages)?;
    let blocks = anthropic_blocks_from_state(state)?;
    if blocks.iter().any(is_thinking_block) {
        if !blocks
            .iter()
            .filter(|block| is_thinking_block(block))
            .all(is_valid_signed_thinking_block)
        {
            return None;
        }
        let active_budget = thinking_budget?;
        if stored_anthropic_budget_from_state(Some(state)) != Some(active_budget) {
            return None;
        }
    }
    Some(blocks)
}

/// The thinking budget Anthropic Messages accepts for a mapped token value.
///
/// Reserves at least a quarter of `max_output` (up to 4096 tokens) for the
/// reply or tool call so thinking alone cannot exhaust the output limit. A
/// reply limit that cannot leave 1024 tokens of thought alongside that reserve
/// sends no thinking control at all.
fn anthropic_budget(tokens: u32, max_output: u32) -> Option<u32> {
    if max_output <= 1024 {
        return None;
    }
    let reply_reserve = (max_output / 4).clamp(1, 4_096);
    let ceiling = max_output.saturating_sub(reply_reserve);
    let budget = tokens.min(ceiling);

    (budget >= 1024).then_some(budget)
}

/// Returns the budget a continuation's native turn used, when it recorded one.
///
/// A continuation written before the field existed names none; the current
/// mapping then decides, as it did before.
fn stored_anthropic_budget_from_state(state: Option<&Value>) -> Option<u32> {
    state?
        .get("thinking_budget")
        .and_then(Value::as_u64)
        .and_then(|budget| u32::try_from(budget).ok())
}

/// One content block as it starts inside an Anthropic Messages stream.
#[derive(Deserialize, Default)]
struct AnthropicBlockStart {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    data: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    /// `None` means the field was absent; `Some(None)` means it was `null`.
    #[serde(default, deserialize_with = "present_option")]
    input: Option<Option<Value>>,
    /// Vendor extension fields that must survive unchanged in the next turn's
    /// continuation block.
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

/// One content delta inside an Anthropic Messages stream.
#[derive(Deserialize, Default)]
struct AnthropicDelta {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    signature: Option<String>,
    #[serde(default)]
    partial_json: Option<String>,
    #[serde(default)]
    stop_reason: Option<String>,
    /// `citations_delta` carries either one citation or a batch.
    #[serde(default)]
    citation: Option<Value>,
    #[serde(default)]
    citations: Option<Value>,
}

/// One Anthropic Messages stream event, decoded without an intermediate JSON
/// tree per token.
///
/// Every field is optional because event names and shapes vary; the reducer
/// below decides what each event kind requires, exactly as the former
/// `Value`-based reader did. Unknown fields are skipped without allocating,
/// and unknown event kinds fall through to an empty arm.
#[derive(Deserialize, Default)]
struct AnthropicStreamEvent {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    index: Option<u64>,
    /// The `message_start` envelope; parsed as `Value` because it arrives once
    /// per stream and its usage is the only part this adapter reads.
    #[serde(default)]
    message: Option<Value>,
    /// `None` means the field was absent; `Some(None)` means it was `null`.
    #[serde(default, deserialize_with = "present_option")]
    content_block: Option<Option<AnthropicBlockStart>>,
    /// `None` means the field was absent; `Some(None)` means it was `null`.
    #[serde(default, deserialize_with = "present_option")]
    delta: Option<Option<AnthropicDelta>>,
    /// `None` means the field was absent; `Some(None)` means it was `null`.
    #[serde(default, deserialize_with = "present_option")]
    usage: Option<Option<Value>>,
}

/// Returns whether `kind` names an Anthropic stream event this adapter reads.
fn is_known_anthropic_event(kind: &str) -> bool {
    matches!(
        kind,
        "message_start"
            | "content_block_start"
            | "content_block_delta"
            | "content_block_stop"
            | "message_delta"
            | "message_stop"
            | "error"
    )
}

/// Classifies one Anthropic `error` event payload.
///
/// Error payloads keep the payload-level classification the shared helpers
/// read: an over-long prompt is the context limit, and the Provider's own
/// retryability decides whether the attempt is retried.
fn anthropic_stream_error(
    value: &Value,
    data: &str,
    usage: Usage,
    reported_cost_micro_usd: Option<u64>,
) -> ModelError {
    // An Anthropic error names an over-long prompt in its own `error.message`;
    // that is the context limit, not a fault.
    if says_input_too_long(value) {
        return ModelError::ContextTooLarge;
    }
    ModelError::ProviderStream {
        message: provider_error(value, data),
        usage,
        reported_cost_micro_usd,
        retryable: anthropic_error_retryable(value),
    }
}

/// Reads one Anthropic Messages stream into the shared reply vocabulary.
async fn read_anthropic_stream(
    response: reqwest::Response,
    request: &ChatRequest<'_>,
    thinking_budget: Option<u32>,
) -> Result<ChatReply, ModelError> {
    let mut events = response.bytes_stream().eventsource();
    let mut blocks: std::collections::BTreeMap<u64, AnthropicBlock> =
        std::collections::BTreeMap::new();
    let mut finished_blocks: std::collections::BTreeMap<u64, Value> =
        std::collections::BTreeMap::new();
    let mut usage = Usage::default();
    let mut activities = WebActivityCollector::default();
    let mut reported_cost_micro_usd: Option<u64> = None;
    let mut stop_reason: Option<String> = None;
    let mut finished = false;
    let mut stream_delta_seen = false;

    while let Some(event) = events.next().await {
        let event = event.map_err(super::stream_transport_error)?;
        let data = event.data.trim();
        let sse_event = event.event.as_str();
        if data.is_empty() {
            continue;
        }
        let event = match serde_json::from_str::<AnthropicStreamEvent>(data) {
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
                if kind == "error" {
                    return Err(anthropic_stream_error(
                        &value,
                        data,
                        usage,
                        reported_cost_micro_usd,
                    ));
                }
                if !is_known_anthropic_event(kind) {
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
                serde_json::from_value::<AnthropicStreamEvent>(value).map_err(|_| {
                    ModelError::Protocol {
                        usage,
                        reported_cost_micro_usd,
                    }
                })?
            }
        };
        let kind = event.kind.as_deref().unwrap_or(sse_event);
        if !stream_delta_seen && matches!(kind, "content_block_start" | "content_block_delta") {
            stream_delta_seen = true;
            request.emit_first_stream_delta();
        }
        match kind {
            "message_start" => {
                let Some(message) = event.message else {
                    return Err(ModelError::Protocol {
                        usage,
                        reported_cost_micro_usd,
                    });
                };
                if let Some(reported) = message.get("usage") {
                    let reported: AnthropicUsage = serde_json::from_value(reported.clone())
                        .map_err(|_| ModelError::Protocol {
                            usage,
                            reported_cost_micro_usd,
                        })?;
                    reported.apply(&mut usage, &mut reported_cost_micro_usd);
                }
            }
            "content_block_start" => {
                let Some(index) = event.index else {
                    return Err(ModelError::Protocol {
                        usage,
                        reported_cost_micro_usd,
                    });
                };
                let Some(content_block) = event.content_block else {
                    return Err(ModelError::Protocol {
                        usage,
                        reported_cost_micro_usd,
                    });
                };
                // A `content_block` field present as `null` still starts a
                // nameless block, as the former reader did; an absent one was
                // refused above.
                blocks.insert(index, AnthropicBlock::start(content_block));
            }
            "content_block_delta" => {
                let Some(index) = event.index else {
                    return Err(ModelError::Protocol {
                        usage,
                        reported_cost_micro_usd,
                    });
                };
                let delta = match event.delta {
                    Some(Some(delta)) => delta,
                    // A `delta` present as `null` carries no content.
                    Some(None) => continue,
                    None => {
                        return Err(ModelError::Protocol {
                            usage,
                            reported_cost_micro_usd,
                        });
                    }
                };
                if let Some(text) = blocks.entry(index).or_default().push_delta(&delta) {
                    request.emit_text_delta(text);
                }
            }
            "content_block_stop" => {
                let Some(index) = event.index else {
                    return Err(ModelError::Protocol {
                        usage,
                        reported_cost_micro_usd,
                    });
                };
                if let Some(block) = blocks.get(&index)
                    && let Some(finished) = block.finish()
                {
                    finished_blocks.insert(index, finished);
                }
            }
            "message_delta" => {
                if let Some(Some(delta)) = event.delta
                    && let Some(reason) = delta.stop_reason
                {
                    stop_reason = Some(reason);
                }
                match event.usage {
                    None => {}
                    Some(None) => {
                        return Err(ModelError::Protocol {
                            usage,
                            reported_cost_micro_usd,
                        });
                    }
                    Some(Some(reported)) => {
                        let reported: AnthropicUsage =
                            serde_json::from_value(reported).map_err(|_| ModelError::Protocol {
                                usage,
                                reported_cost_micro_usd,
                            })?;
                        reported.apply(&mut usage, &mut reported_cost_micro_usd);
                    }
                }
            }
            "message_stop" => finished = true,
            "error" => {
                // Error payloads are rare terminal events; classify them
                // through the same helpers the other protocol paths use.
                let value: Value =
                    serde_json::from_str(data).map_err(|_| ModelError::Protocol {
                        usage,
                        reported_cost_micro_usd,
                    })?;
                return Err(anthropic_stream_error(
                    &value,
                    data,
                    usage,
                    reported_cost_micro_usd,
                ));
            }
            _ => {}
        }
    }

    if let Some(reason) = stop_reason {
        match reason.as_str() {
            "max_tokens" => {
                let text: String = blocks
                    .values()
                    .filter(|block| block.kind == "text")
                    .map(|block| block.text.as_str())
                    .collect();
                // Only the thinking text is kept for the in-run retry; the
                // blocks themselves (signed or redacted) are never replayed.
                let reasoning: String = blocks
                    .values()
                    .filter(|block| block.kind == "thinking")
                    .map(|block| block.thinking.as_str())
                    .collect();
                let truncated_tool_call = blocks.values().any(|block| block.kind == "tool_use");
                let truncated_tool_name = blocks
                    .values()
                    .find(|block| block.kind == "tool_use" && !block.name.trim().is_empty())
                    .map(|block| block.name.trim().to_owned());
                return Err(ModelError::Truncated {
                    usage: Box::new(usage),
                    reported_cost_micro_usd,
                    partial_text: super::partial_text(text),
                    partial_reasoning: super::partial_text(reasoning),
                    truncated_tool_call,
                    truncated_tool_name,
                });
            }
            "refusal" => {
                return Err(ModelError::Filtered {
                    usage,
                    reported_cost_micro_usd,
                });
            }
            _ => {}
        }
    }
    if !finished {
        return Err(ModelError::StreamEnded {
            usage,
            reported_cost_micro_usd,
        });
    }

    let text: String = blocks
        .values()
        .filter(|block| block.kind == "text")
        .map(|block| block.text.as_str())
        .collect();
    for block in blocks.values().filter_map(AnthropicBlock::finish) {
        activities.observe(&block);
    }
    for block in finished_blocks.values() {
        activities.observe(block);
    }
    let tool_calls: Vec<ChatToolCall> = blocks
        .values()
        .filter(|block| block.kind == "tool_use")
        .map(|block| ChatToolCall {
            id: block.id.clone(),
            name: block.name.clone(),
            arguments: block.tool_arguments(),
        })
        .collect();
    let mut reasoning_text = String::new();
    let mut redacted = false;
    for block in blocks.values() {
        match block.kind.as_str() {
            "thinking" => reasoning_text.push_str(&block.thinking),
            "redacted_thinking" => redacted = true,
            _ => {}
        }
    }
    let reasoning = if reasoning_text.is_empty() && !redacted {
        // Reasoning tokens without plaintext or a redacted block mean the
        // Provider hid the reasoning; keep that state instead of dropping it.
        (usage.reasoning > 0).then_some(ReasoningCapture {
            text: None,
            redacted: true,
        })
    } else {
        Some(ReasoningCapture {
            text: (!reasoning_text.is_empty()).then_some(reasoning_text),
            redacted,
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
    let continuation = if tool_calls.is_empty() && web_activities.is_empty() {
        None
    } else {
        Some(neha::Continuation {
            protocol: protocol_wire(ProviderProtocol::AnthropicMessages),
            provider: request.provider.to_owned(),
            model: request.model.to_owned(),
            state: serde_json::json!({
                "blocks": finished_blocks.into_values().collect::<Vec<_>>(),
                // The configuration this native turn used, so its tool rounds
                // keep it even if the Model's mapping changes meanwhile.
                "thinking_budget": thinking_budget,
            }),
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

#[cfg(test)]
mod tests;
