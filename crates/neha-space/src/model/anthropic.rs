//! The Anthropic Messages protocol adapter.
//!
//! This module owns the Messages wire shapes and translates its streaming
//! replies into the shared Model vocabulary.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    ChatMessage, ChatReply, ChatRequest, ChatRole, ChatToolCall, ModelClient, ModelError,
    ProviderProtocol, Reasoning, Usage, protocol_wire, provider_error, says_input_too_long, send,
};

/// The Anthropic API version this adapter speaks.
const ANTHROPIC_VERSION: &str = "2023-06-01";

pub(super) async fn anthropic_messages(
    client: &ModelClient,
    request: &ChatRequest<'_>,
    reasoning: &Reasoning,
) -> Result<ChatReply, ModelError> {
    let url = format!("{}/messages", request.base_url.trim_end_matches('/'));
    let (body, thinking_budget) = anthropic_body(request, reasoning);
    let response = send(
        client
            .http
            .post(url)
            .header("x-api-key", request.api_key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .json(&body),
    )
    .await?;

    read_anthropic_stream(response, request, thinking_budget).await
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
    system: Option<String>,
    messages: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<AnthropicTool<'a>>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<AnthropicThinking>,
}

/// A tool as Anthropic Messages declares it.
#[derive(Serialize)]
struct AnthropicTool<'a> {
    name: &'a str,
    description: &'a str,
    input_schema: &'a Value,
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
}

/// The thinking portion of the output Anthropic Messages reports.
#[derive(Deserialize, Default)]
struct AnthropicOutputDetails {
    #[serde(default)]
    thinking_tokens: u64,
}

impl AnthropicUsage {
    fn apply(self, usage: &mut Usage) {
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
    }
}

/// One content block of an Anthropic Messages reply, as it streams.
#[derive(Default)]
struct AnthropicBlock {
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
    fn start(block: &Value) -> Self {
        Self {
            kind: block
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            text: block
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            thinking: block
                .get("thinking")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            id: block
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            name: block
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            input: block
                .get("input")
                .cloned()
                .unwrap_or_else(|| Value::Object(serde_json::Map::new())),
            signature: String::new(),
            data: block
                .get("data")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            partial_json: String::new(),
        }
    }

    fn push_delta(&mut self, delta: &Value) {
        match delta
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "text_delta" => {
                if let Some(text) = delta.get("text").and_then(Value::as_str) {
                    self.text.push_str(text);
                }
            }
            "thinking_delta" => {
                if let Some(thinking) = delta.get("thinking").and_then(Value::as_str) {
                    self.thinking.push_str(thinking);
                }
            }
            "signature_delta" => {
                if let Some(signature) = delta.get("signature").and_then(Value::as_str) {
                    self.signature.push_str(signature);
                }
            }
            "input_json_delta" => {
                if let Some(partial) = delta.get("partial_json").and_then(Value::as_str) {
                    self.partial_json.push_str(partial);
                }
            }
            _ => {}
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
        match self.kind.as_str() {
            "text" => Some(serde_json::json!({"type": "text", "text": self.text})),
            "thinking" => {
                let mut block = serde_json::json!({"type": "thinking", "thinking": self.thinking});
                if !self.signature.is_empty() {
                    block["signature"] = Value::String(self.signature.clone());
                }
                Some(block)
            }
            "tool_use" => Some(serde_json::json!({
                "type": "tool_use",
                "id": self.id,
                "name": self.name,
                "input": self.tool_input(),
            })),
            "redacted_thinking" => Some(serde_json::json!({
                "type": "redacted_thinking",
                "data": self.data,
            })),
            _ => None,
        }
    }
}

/// Builds the body of one Anthropic Messages call and the budget it sends.
///
/// The returned budget is the one the call really sends, so the continuation
/// records it: a tool round keeps the configuration its native turn used even
/// after an Admin edits the Model's mapping.
fn anthropic_body<'a>(
    request: &'a ChatRequest<'_>,
    reasoning: &Reasoning,
) -> (AnthropicBody<'a>, Option<u32>) {
    let native_assistant = request
        .messages
        .iter()
        .rposition(|message| message.role == ChatRole::Assistant);
    let needs_native_turn = native_assistant.is_some_and(|index| {
        index + 1 < request.messages.len()
            && request.messages[index + 1..]
                .iter()
                .all(|message| message.role == ChatRole::Tool)
    });
    let mut native_blocks = native_assistant
        .filter(|index| {
            *index + 1 < request.messages.len()
                && request.messages[*index + 1..]
                    .iter()
                    .all(|message| message.role == ChatRole::Tool)
        })
        .and_then(|_| anthropic_continuation(request));
    // Anthropic requires a tool round to keep the thinking configuration it
    // started with. If the native turn is missing, or carries no signed
    // thinking block, asking for thinking again would be rejected.
    let native_thinking = native_blocks
        .as_deref()
        .is_some_and(has_signed_thinking_block);
    // A tool round needs its signed native turn and the budget that turn was
    // called with. The current mapping never fills in for it: an edited value
    // beside the original signed blocks would make Anthropic reject the call.
    // Without a recoverable budget the round recovers the way a lost native
    // turn does, continuing without extended thinking.
    let thinking_budget = if needs_native_turn {
        if !native_thinking {
            None
        } else {
            match stored_anthropic_budget(request) {
                Some(stored) if stored >= 1024 && stored < request.max_output => Some(stored),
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
            Reasoning::Budget(tokens) => anthropic_budget(*tokens, request.max_output),
            Reasoning::None | Reasoning::Effort(_) => None,
        }
    };

    let mut system_texts = Vec::new();
    let mut messages = Vec::new();
    let mut tool_results = Vec::new();
    for (index, message) in request.messages.iter().enumerate() {
        match message.role {
            ChatRole::System => {
                if let Some(text) = message.content.as_deref()
                    && !text.is_empty()
                {
                    system_texts.push(text);
                }
            }
            ChatRole::User => {
                flush_tool_results(&mut messages, &mut tool_results);
                messages.push(serde_json::json!({
                    "role": "user",
                    "content": [{
                        "type": "text",
                        "text": message.content.as_deref().unwrap_or_default(),
                    }],
                }));
            }
            ChatRole::Assistant => {
                flush_tool_results(&mut messages, &mut tool_results);
                let blocks = if Some(index) == native_assistant {
                    native_blocks
                        .as_ref()
                        .map_or_else(|| anthropic_content_blocks(message), Clone::clone)
                } else {
                    anthropic_content_blocks(message)
                };
                if !blocks.is_empty() {
                    messages.push(serde_json::json!({"role": "assistant", "content": blocks}));
                }
            }
            ChatRole::Tool => {
                let content = match &message.image {
                    Some(image) => serde_json::json!([
                        {
                            "type": "text",
                            "text": message.content.as_deref().unwrap_or_default(),
                        },
                        {
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": image.media_type,
                                "data": STANDARD.encode(&image.bytes),
                            },
                        },
                    ]),
                    None => serde_json::Value::String(
                        message.content.as_deref().unwrap_or_default().to_owned(),
                    ),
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

    let system = system_texts.join("\n\n");
    let tools = request
        .tools
        .iter()
        .map(|tool| AnthropicTool {
            name: &tool.name,
            description: &tool.description,
            input_schema: &tool.parameters,
        })
        .collect();
    let thinking = thinking_budget.map(|budget_tokens| AnthropicThinking {
        kind: "enabled",
        budget_tokens,
    });

    (
        AnthropicBody {
            model: request.model,
            max_tokens: request.max_output,
            system: if system.is_empty() {
                None
            } else {
                Some(system)
            },
            messages,
            tools,
            stream: true,
            thinking,
        },
        thinking_budget,
    )
}

/// Whether a native assistant turn carries a signed thinking block.
fn has_signed_thinking_block(blocks: &[Value]) -> bool {
    blocks
        .iter()
        .any(|block| match block.get("type").and_then(Value::as_str) {
            Some("thinking") => block
                .get("signature")
                .and_then(Value::as_str)
                .is_some_and(|signature| !signature.is_empty()),
            Some("redacted_thinking") => block
                .get("data")
                .and_then(Value::as_str)
                .is_some_and(|data| !data.is_empty()),
            _ => false,
        })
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

/// The raw Anthropic content blocks to replay, when this Provider supplies them.
fn anthropic_continuation(request: &ChatRequest<'_>) -> Option<Vec<Value>> {
    request
        .continuation_state(ProviderProtocol::AnthropicMessages)?
        .get("blocks")?
        .as_array()
        .cloned()
}

/// The thinking budget Anthropic Messages accepts for a mapped token value.
///
/// The budget stays below the reply limit, and a reply limit that cannot leave
/// 1024 tokens of thought sends no thinking control at all.
fn anthropic_budget(tokens: u32, max_output: u32) -> Option<u32> {
    if max_output <= 1024 {
        return None;
    }
    let budget = tokens.min(max_output - 1);

    (budget >= 1024).then_some(budget)
}

/// Returns the budget a continuation's native turn used, when it recorded one.
///
/// A continuation written before the field existed names none; the current
/// mapping then decides, as it did before.
fn stored_anthropic_budget(request: &ChatRequest<'_>) -> Option<u32> {
    request
        .continuation_state(ProviderProtocol::AnthropicMessages)?
        .get("thinking_budget")
        .and_then(Value::as_u64)
        .and_then(|budget| u32::try_from(budget).ok())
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
    let mut stop_reason: Option<String> = None;
    let mut finished = false;

    while let Some(event) = events.next().await {
        let event = event.map_err(|_| ModelError::Transport)?;
        let data = event.data.trim();
        if data.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(data).map_err(|_| ModelError::Protocol)?;
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(event.event.as_str());
        match kind {
            "message_start" => {
                let Some(message) = value.get("message") else {
                    return Err(ModelError::Protocol);
                };
                if let Some(reported) = message.get("usage") {
                    let reported: AnthropicUsage = serde_json::from_value(reported.clone())
                        .map_err(|_| ModelError::Protocol)?;
                    reported.apply(&mut usage);
                }
            }
            "content_block_start" => {
                let index = value
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or(ModelError::Protocol)?;
                let Some(block) = value.get("content_block") else {
                    return Err(ModelError::Protocol);
                };
                blocks.insert(index, AnthropicBlock::start(block));
            }
            "content_block_delta" => {
                let index = value
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or(ModelError::Protocol)?;
                let Some(delta) = value.get("delta") else {
                    return Err(ModelError::Protocol);
                };
                blocks.entry(index).or_default().push_delta(delta);
            }
            "content_block_stop" => {
                let index = value
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or(ModelError::Protocol)?;
                if let Some(block) = blocks.get(&index)
                    && let Some(finished) = block.finish()
                {
                    finished_blocks.insert(index, finished);
                }
            }
            "message_delta" => {
                if let Some(reason) = value.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    stop_reason = Some(reason.to_owned());
                }
                if let Some(reported) = value.get("usage") {
                    let reported: AnthropicUsage = serde_json::from_value(reported.clone())
                        .map_err(|_| ModelError::Protocol)?;
                    reported.apply(&mut usage);
                }
            }
            "message_stop" => finished = true,
            "error" => {
                // An Anthropic error names an over-long prompt in its own
                // `error.message`; that is the context limit, not a fault.
                if says_input_too_long(&value) {
                    return Err(ModelError::ContextTooLarge);
                }
                return Err(ModelError::ProviderStream {
                    message: provider_error(&value, data),
                    usage,
                    retryable: anthropic_error_retryable(&value),
                });
            }
            _ => {}
        }
    }

    if let Some(reason) = stop_reason {
        match reason.as_str() {
            "max_tokens" => return Err(ModelError::Truncated { usage }),
            "refusal" => return Err(ModelError::Filtered { usage }),
            _ => {}
        }
    }
    if !finished {
        return Err(ModelError::StreamEnded { usage });
    }

    let text: String = blocks
        .values()
        .filter(|block| block.kind == "text")
        .map(|block| block.text.as_str())
        .collect();
    let tool_calls: Vec<ChatToolCall> = blocks
        .values()
        .filter(|block| block.kind == "tool_use")
        .map(|block| ChatToolCall {
            id: block.id.clone(),
            name: block.name.clone(),
            arguments: block.tool_arguments(),
        })
        .collect();
    if text.is_empty() && tool_calls.is_empty() && !request.allow_empty {
        return Err(ModelError::Empty);
    }
    let continuation = if tool_calls.is_empty() {
        None
    } else {
        Some(neha_loop::Continuation {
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
        tool_calls,
        usage,
        continuation,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::http::HeaderMap;
    use axum::routing::post;
    use serde_json::json;

    use crate::model::{
        ChatMessage, ChatRequest, ChatRole, ChatTool, ChatToolCall, ModelClient, ModelError,
        ProviderProtocol, ThinkingApi, ThinkingLevel, Usage, bodies, event_stream, mapping,
        provider, record, recorder, request, screenshot_call, screenshot_result, sse_reply,
        tool_image, wire,
    };

    fn named_sse(events: &[(&str, serde_json::Value)]) -> String {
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

    fn anthropic_request(base_url: &str) -> ChatRequest<'static> {
        let mut request = request(base_url, "sk-test");
        request.protocol = ProviderProtocol::AnthropicMessages;
        request.max_output = 2000;
        request.thinking = Some(ThinkingLevel::Low);
        request.messages = vec![
            ChatMessage::new(ChatRole::System, "be brief"),
            ChatMessage::new(ChatRole::System, "and kind"),
            ChatMessage::new(ChatRole::User, "hello"),
        ];
        request.tools = vec![ChatTool {
            name: "read_file".to_owned(),
            description: "Read a file.".to_owned(),
            parameters: serde_json::json!({"type": "object"}),
        }];
        request
    }

    #[tokio::test]
    async fn anthropic_messages_streams_thinking_text_and_tool_calls() {
        use axum::body::Bytes;

        let recorded = recorder();
        let seen = Arc::clone(&recorded);
        let stream = named_sse(&[
            (
                "message_start",
                json!({"type": "message_start", "message": {
                    "id": "msg_1",
                    "type": "message",
                    "role": "assistant",
                    "content": [],
                    "model": "test-model",
                    "usage": {
                        "input_tokens": 10,
                        "cache_read_input_tokens": 4,
                        "cache_creation_input_tokens": 2,
                    },
                }}),
            ),
            (
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": {"type": "thinking", "thinking": ""},
                }),
            ),
            (
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {"type": "thinking_delta", "thinking": "Let me think."},
                }),
            ),
            (
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {"type": "signature_delta", "signature": "sig-abc"},
                }),
            ),
            (
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            (
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 1,
                    "content_block": {"type": "text", "text": ""},
                }),
            ),
            (
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 1,
                    "delta": {"type": "text_delta", "text": "Hi"},
                }),
            ),
            (
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 1}),
            ),
            (
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 2,
                    "content_block": {
                        "type": "tool_use",
                        "id": "toolu_1",
                        "name": "read_file",
                        "input": {},
                    },
                }),
            ),
            (
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 2,
                    "delta": {
                        "type": "input_json_delta",
                        "partial_json": "{\"path\":\"a.txt\"}",
                    },
                }),
            ),
            (
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 2}),
            ),
            (
                "message_delta",
                json!({
                    "type": "message_delta",
                    "delta": {"stop_reason": "tool_use"},
                    "usage": {
                        "output_tokens": 15,
                        "output_tokens_details": {"thinking_tokens": 5},
                    },
                }),
            ),
            ("message_stop", json!({"type": "message_stop"})),
        ]);
        let app = Router::new().route(
            "/v1/messages",
            post(move |headers: HeaderMap, body: Bytes| {
                let seen = Arc::clone(&seen);
                let stream = stream.clone();
                async move {
                    assert_eq!(
                        headers.get("x-api-key").unwrap().to_str().unwrap(),
                        "sk-test"
                    );
                    assert_eq!(
                        headers.get("anthropic-version").unwrap().to_str().unwrap(),
                        "2023-06-01"
                    );
                    assert!(
                        headers.get("authorization").is_none(),
                        "Anthropic authenticates with x-api-key"
                    );
                    record(&seen, &body);
                    event_stream(stream)
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let reply = client.chat(anthropic_request(&base)).await.unwrap();

        assert_eq!(reply.text, "Hi");
        assert_eq!(reply.tool_calls.len(), 1);
        assert_eq!(reply.tool_calls[0].id, "toolu_1");
        assert_eq!(reply.tool_calls[0].name, "read_file");
        assert_eq!(reply.tool_calls[0].arguments, "{\"path\":\"a.txt\"}");
        assert_eq!(
            reply.usage,
            Usage {
                uncached_input: 10,
                cache_read: 4,
                cache_write: 2,
                output: 15,
                reasoning: 5,
            }
        );

        let body = bodies(&recorded).pop().unwrap();
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["max_tokens"].as_u64(), Some(2000));
        assert_eq!(body["stream"], true);
        assert_eq!(body["system"], "be brief\n\nand kind");
        assert_eq!(body["thinking"]["type"], "enabled");
        assert_eq!(body["thinking"]["budget_tokens"].as_u64(), Some(1999));
        assert_eq!(body["tools"][0]["name"], "read_file");
        assert_eq!(body["tools"][0]["description"], "Read a file.");
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[0]["content"][0]["type"], "text");
        assert_eq!(messages[0]["content"][0]["text"], "hello");

        let continuation = reply
            .continuation
            .expect("a tool call keeps the native state");
        assert_eq!(
            continuation.protocol,
            wire(ProviderProtocol::AnthropicMessages)
        );
        assert_eq!(continuation.provider, "test-provider");
        assert_eq!(continuation.model, "test-model");
        let blocks = continuation.state["blocks"].as_array().unwrap();
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0]["type"], "thinking");
        assert_eq!(blocks[0]["thinking"], "Let me think.");
        assert_eq!(blocks[0]["signature"], "sig-abc");
        assert_eq!(blocks[1]["type"], "text");
        assert_eq!(blocks[1]["text"], "Hi");
        assert_eq!(blocks[2]["type"], "tool_use");
        assert_eq!(blocks[2]["id"], "toolu_1");
        assert_eq!(blocks[2]["input"]["path"], "a.txt");
        task.abort();
    }

    #[tokio::test]
    async fn anthropic_continuation_replays_the_native_thinking_blocks() {
        use axum::body::Bytes;

        let native = named_sse(&[
            (
                "message_start",
                json!({"type": "message_start", "message": {
                    "id": "msg_1",
                    "type": "message",
                    "role": "assistant",
                    "content": [],
                    "usage": {"input_tokens": 10},
                }}),
            ),
            (
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": {"type": "thinking", "thinking": ""},
                }),
            ),
            (
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {"type": "thinking_delta", "thinking": "Let me think."},
                }),
            ),
            (
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {"type": "signature_delta", "signature": "sig-abc"},
                }),
            ),
            (
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            (
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 1,
                    "content_block": {
                        "type": "tool_use",
                        "id": "toolu_1",
                        "name": "read_file",
                        "input": {},
                    },
                }),
            ),
            (
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 1,
                    "delta": {
                        "type": "input_json_delta",
                        "partial_json": "{\"path\":\"a.txt\"}",
                    },
                }),
            ),
            (
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 1}),
            ),
            (
                "message_delta",
                json!({
                    "type": "message_delta",
                    "delta": {"stop_reason": "tool_use"},
                    "usage": {
                        "output_tokens": 15,
                        "output_tokens_details": {"thinking_tokens": 5},
                    },
                }),
            ),
            ("message_stop", json!({"type": "message_stop"})),
        ]);
        let app = Router::new().route(
            "/v1/messages",
            post(move || {
                let native = native.clone();
                async move { event_stream(native) }
            }),
        );
        let (first_base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let first = client.chat(anthropic_request(&first_base)).await.unwrap();
        assert!(first.text.is_empty());
        assert_eq!(first.tool_calls.len(), 1);
        let continuation = first
            .continuation
            .expect("a tool call keeps the native state");
        task.abort();

        let recorded = recorder();
        let seen = Arc::clone(&recorded);
        let second = named_sse(&[
            (
                "message_start",
                json!({"type": "message_start", "message": {
                    "id": "msg_2",
                    "type": "message",
                    "role": "assistant",
                    "content": [],
                    "usage": {"input_tokens": 5},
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
                    "delta": {"type": "text_delta", "text": "done"},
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
                    "usage": {"output_tokens": 2},
                }),
            ),
            ("message_stop", json!({"type": "message_stop"})),
        ]);
        let app = Router::new().route(
            "/v1/messages",
            post(move |body: Bytes| {
                let seen = Arc::clone(&seen);
                let second = second.clone();
                async move {
                    record(&seen, &body);
                    event_stream(second)
                }
            }),
        );
        let (base, task) = provider(app).await;
        let mut request = anthropic_request(&base);
        request.messages = vec![
            ChatMessage::new(ChatRole::System, "be brief"),
            ChatMessage::new(ChatRole::User, "hello"),
            ChatMessage::assistant_calls(
                Some("Thinking about it.".to_owned()),
                vec![ChatToolCall {
                    id: "toolu_1".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: "{\"path\":\"a.txt\"}".to_owned(),
                }],
            ),
            ChatMessage::tool_result("toolu_1", "file contents"),
        ];
        request.continuation = Some(continuation);

        let reply = client.chat(request).await.unwrap();

        assert_eq!(reply.text, "done");
        let body = bodies(&recorded).pop().unwrap();
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["role"], "user");
        let assistant = &messages[1];
        assert_eq!(assistant["role"], "assistant");
        let content = assistant["content"].as_array().unwrap();
        assert_eq!(
            content.len(),
            2,
            "the native blocks replace the generated assistant content"
        );
        assert_eq!(content[0]["type"], "thinking");
        assert_eq!(content[0]["thinking"], "Let me think.");
        assert_eq!(content[0]["signature"], "sig-abc");
        assert_eq!(content[1]["type"], "tool_use");
        assert_eq!(content[1]["id"], "toolu_1");
        assert_eq!(content[1]["input"]["path"], "a.txt");
        assert!(
            content
                .iter()
                .all(|block| block["text"] != "Thinking about it."),
            "the generated assistant text is not replayed: {content:?}"
        );
        let tool_results = messages[2]["content"].as_array().unwrap();
        assert_eq!(tool_results.len(), 1);
        assert_eq!(tool_results[0]["type"], "tool_result");
        assert_eq!(tool_results[0]["tool_use_id"], "toolu_1");
        assert_eq!(tool_results[0]["content"], "file contents");
        task.abort();
    }

    #[tokio::test]
    async fn anthropic_keeps_redacted_thinking_blocks() {
        use axum::body::Bytes;

        let native = named_sse(&[
            (
                "message_start",
                json!({"type": "message_start", "message": {
                    "id": "msg_1",
                    "type": "message",
                    "role": "assistant",
                    "content": [],
                    "usage": {"input_tokens": 10},
                }}),
            ),
            (
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": {"type": "redacted_thinking", "data": "opaque"},
                }),
            ),
            (
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            (
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 1,
                    "content_block": {
                        "type": "tool_use",
                        "id": "toolu_1",
                        "name": "read_file",
                        "input": {"path": "a.txt"},
                    },
                }),
            ),
            (
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 1}),
            ),
            (
                "message_delta",
                json!({
                    "type": "message_delta",
                    "delta": {"stop_reason": "tool_use"},
                    "usage": {"output_tokens": 2},
                }),
            ),
            ("message_stop", json!({"type": "message_stop"})),
        ]);
        let app = Router::new().route(
            "/v1/messages",
            post(move || {
                let native = native.clone();
                async move { event_stream(native) }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let request = anthropic_request(&base);
        let reply = client.chat(request).await.unwrap();
        let continuation = reply.continuation.expect("a tool call keeps native state");
        assert_eq!(continuation.state["blocks"][0]["type"], "redacted_thinking");
        assert_eq!(continuation.state["blocks"][0]["data"], "opaque");
        task.abort();

        // The same request without its native turn must not ask Anthropic for
        // thinking, which would be rejected without the signed block.
        let recorded = recorder();
        let seen = Arc::clone(&recorded);
        let text = named_sse(&[
            (
                "message_start",
                json!({"type": "message_start", "message": {
                    "id": "msg_2", "type": "message", "role": "assistant",
                    "content": [], "usage": {"input_tokens": 1},
                }}),
            ),
            (
                "content_block_start",
                json!({"type": "content_block_start", "index": 0,
                    "content_block": {"type": "text", "text": ""}}),
            ),
            (
                "content_block_delta",
                json!({"type": "content_block_delta", "index": 0,
                    "delta": {"type": "text_delta", "text": "done"}}),
            ),
            (
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            (
                "message_delta",
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
                    "usage": {"output_tokens": 1}}),
            ),
            ("message_stop", json!({"type": "message_stop"})),
        ]);
        let app = Router::new().route(
            "/v1/messages",
            post(move |body: Bytes| {
                let seen = Arc::clone(&seen);
                let text = text.clone();
                async move {
                    record(&seen, &body);
                    event_stream(text)
                }
            }),
        );
        let (base, task) = provider(app).await;
        let mut request = anthropic_request(&base);
        request.messages = vec![
            ChatMessage::new(ChatRole::System, "be brief"),
            ChatMessage::new(ChatRole::User, "hello"),
            ChatMessage::assistant_calls(
                None,
                vec![ChatToolCall {
                    id: "toolu_1".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: "{\"path\":\"a.txt\"}".to_owned(),
                }],
            ),
            ChatMessage::tool_result("toolu_1", "file contents"),
        ];
        request.thinking = Some(ThinkingLevel::Low);
        request.continuation = None;
        client.chat(request).await.unwrap();
        let body = bodies(&recorded).pop().unwrap();
        assert!(
            body.get("thinking").is_none(),
            "a tool round without its native turn must not ask for thinking: {body}"
        );
        task.abort();
    }

    #[tokio::test]
    async fn anthropic_fallback_keeps_thinking_off_for_the_tool_round() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use axum::body::Bytes;

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let recorded = recorder();
        let requests = Arc::clone(&recorded);
        let tool = named_sse(&[
            (
                "message_start",
                json!({"type": "message_start", "message": {
                    "id": "msg_1", "type": "message", "role": "assistant",
                    "content": [], "usage": {"input_tokens": 1},
                }}),
            ),
            (
                "content_block_start",
                json!({"type": "content_block_start", "index": 0,
                    "content_block": {"type": "tool_use", "id": "toolu_2",
                        "name": "read_file", "input": {"path": "a.txt"}}}),
            ),
            (
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            (
                "message_delta",
                json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"},
                    "usage": {"output_tokens": 1}}),
            ),
            ("message_stop", json!({"type": "message_stop"})),
        ]);
        let text = named_sse(&[
            (
                "message_start",
                json!({"type": "message_start", "message": {
                    "id": "msg_2", "type": "message", "role": "assistant",
                    "content": [], "usage": {"input_tokens": 1},
                }}),
            ),
            (
                "content_block_start",
                json!({"type": "content_block_start", "index": 0,
                    "content_block": {"type": "text", "text": ""}}),
            ),
            (
                "content_block_delta",
                json!({"type": "content_block_delta", "index": 0,
                    "delta": {"type": "text_delta", "text": "done"}}),
            ),
            (
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            (
                "message_delta",
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
                    "usage": {"output_tokens": 1}}),
            ),
            ("message_stop", json!({"type": "message_stop"})),
        ]);
        let app = Router::new().route(
            "/v1/messages",
            post(move |body: Bytes| {
                let seen = Arc::clone(&seen);
                let requests = Arc::clone(&requests);
                let tool = tool.clone();
                let text = text.clone();
                async move {
                    record(&requests, &body);
                    if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                        event_stream(tool)
                    } else {
                        event_stream(text)
                    }
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let mut first = anthropic_request(&base);
        first.messages = vec![
            ChatMessage::new(ChatRole::System, "be brief"),
            ChatMessage::new(ChatRole::User, "hello"),
            ChatMessage::assistant_calls(
                None,
                vec![ChatToolCall {
                    id: "toolu_1".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: "{\"path\":\"a.txt\"}".to_owned(),
                }],
            ),
            ChatMessage::tool_result("toolu_1", "file contents"),
        ];
        first.thinking = Some(ThinkingLevel::Low);
        first.continuation = None;
        let fallback = client.chat(first).await.unwrap();
        let continuation = fallback.continuation.expect("tool call state");
        assert!(fallback.tool_calls.len() == 1);

        let mut second = anthropic_request(&base);
        second.messages = vec![
            ChatMessage::new(ChatRole::System, "be brief"),
            ChatMessage::new(ChatRole::User, "hello"),
            ChatMessage::assistant_calls(
                None,
                vec![ChatToolCall {
                    id: fallback.tool_calls[0].id.clone(),
                    name: fallback.tool_calls[0].name.clone(),
                    arguments: fallback.tool_calls[0].arguments.clone(),
                }],
            ),
            ChatMessage::tool_result(fallback.tool_calls[0].id.clone(), "file contents"),
        ];
        second.thinking = Some(ThinkingLevel::Low);
        second.continuation = Some(continuation);
        let reply = client.chat(second).await.unwrap();
        assert_eq!(reply.text, "done");

        let bodies = bodies(&recorded);
        assert_eq!(bodies.len(), 2);
        assert!(bodies[0].get("thinking").is_none());
        assert!(
            bodies[1].get("thinking").is_none(),
            "the fallback stays off for the rest of the tool round: {}",
            bodies[1]
        );
        task.abort();
    }

    #[tokio::test]
    async fn an_anthropic_stream_error_is_retried() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let error = named_sse(&[(
            "error",
            json!({"type": "error", "error": {"type": "overloaded_error", "message": "busy"}}),
        )]);
        let ok = named_sse(&[
            (
                "message_start",
                json!({"type": "message_start", "message": {
                    "id": "msg_2", "type": "message", "role": "assistant",
                    "content": [], "usage": {"input_tokens": 1},
                }}),
            ),
            (
                "content_block_start",
                json!({"type": "content_block_start", "index": 0,
                    "content_block": {"type": "text", "text": ""}}),
            ),
            (
                "content_block_delta",
                json!({"type": "content_block_delta", "index": 0,
                    "delta": {"type": "text_delta", "text": "retried"}}),
            ),
            (
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            (
                "message_delta",
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
                    "usage": {"output_tokens": 1}}),
            ),
            ("message_stop", json!({"type": "message_stop"})),
        ]);
        let app = Router::new().route(
            "/v1/messages",
            post(move || {
                let seen = Arc::clone(&seen);
                let error = error.clone();
                let ok = ok.clone();
                async move {
                    if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                        event_stream(error)
                    } else {
                        event_stream(ok)
                    }
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let reply = client.chat(anthropic_request(&base)).await.unwrap();
        assert_eq!(reply.text, "retried");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[tokio::test]
    async fn an_anthropic_error_message_that_names_too_long_compacts() {
        let body = named_sse(&[(
            "error",
            json!({
                "type": "error",
                "error": {
                    "type": "invalid_request_error",
                    "message": "prompt is too long: 300000 tokens > 280000 maximum",
                },
            }),
        )]);
        let app = sse_reply(Router::new(), ProviderProtocol::AnthropicMessages, body);
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let error = client.chat(anthropic_request(&base)).await.unwrap_err();

        assert!(matches!(error, ModelError::ContextTooLarge), "{error:?}");
        task.abort();
    }

    /// An Anthropic Messages stream with a signed thinking block and one tool
    /// call, which is what a tool round needs from its native turn.
    fn native_anthropic_tool_reply() -> String {
        named_sse(&[
            (
                "message_start",
                json!({"type": "message_start", "message": {
                    "id": "msg_1",
                    "type": "message",
                    "role": "assistant",
                    "content": [],
                    "usage": {"input_tokens": 10},
                }}),
            ),
            (
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": {"type": "thinking", "thinking": ""},
                }),
            ),
            (
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {"type": "thinking_delta", "thinking": "Let me think."},
                }),
            ),
            (
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {"type": "signature_delta", "signature": "sig-abc"},
                }),
            ),
            (
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            (
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 1,
                    "content_block": {
                        "type": "tool_use",
                        "id": "toolu_1",
                        "name": "read_file",
                        "input": {},
                    },
                }),
            ),
            (
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 1}),
            ),
            (
                "message_delta",
                json!({
                    "type": "message_delta",
                    "delta": {"stop_reason": "tool_use"},
                    "usage": {"output_tokens": 15},
                }),
            ),
            ("message_stop", json!({"type": "message_stop"})),
        ])
    }

    #[tokio::test]
    async fn anthropic_sends_the_mapped_budget_and_keeps_it_for_the_tool_round() {
        use axum::body::Bytes;

        let recorded = recorder();
        let seen = Arc::clone(&recorded);
        let app = Router::new().route(
            "/v1/messages",
            post(move |body: Bytes| {
                let seen = Arc::clone(&seen);
                async move {
                    record(&seen, &body);
                    event_stream(native_anthropic_tool_reply())
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let first_map = mapping(&[
            (ThinkingLevel::Off, None),
            (ThinkingLevel::High, Some(ThinkingApi::Tokens(8192))),
        ]);
        let mut first = anthropic_request(&base);
        first.max_output = 4000;
        first.thinking = Some(ThinkingLevel::High);
        first.thinking_map = Some(first_map);
        let reply = client.chat(first).await.unwrap();
        let continuation = reply
            .continuation
            .expect("a tool call keeps the native state");
        let bodies_before = bodies(&recorded);
        assert_eq!(
            bodies_before[0]["thinking"]["budget_tokens"].as_u64(),
            Some(3999),
            "the mapped budget is clamped below the reply limit"
        );
        assert_eq!(
            continuation.state["thinking_budget"].as_u64(),
            Some(3999),
            "the continuation records the budget the native turn used"
        );

        // The Admin edits the mapping between steps: the tool round keeps the
        // budget its native turn started with.
        let edited_map = mapping(&[
            (ThinkingLevel::Off, None),
            (ThinkingLevel::High, Some(ThinkingApi::Tokens(2048))),
        ]);
        let mut second = anthropic_request(&base);
        second.max_output = 4000;
        second.thinking = Some(ThinkingLevel::High);
        second.thinking_map = Some(edited_map);
        second.messages = vec![
            ChatMessage::new(ChatRole::System, "be brief"),
            ChatMessage::new(ChatRole::User, "hello"),
            ChatMessage::assistant_calls(
                Some("Thinking about it.".to_owned()),
                vec![ChatToolCall {
                    id: "toolu_1".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: "{\"path\":\"a.txt\"}".to_owned(),
                }],
            ),
            ChatMessage::tool_result("toolu_1", "file contents"),
        ];
        second.continuation = Some(continuation);
        client.chat(second).await.unwrap();

        let bodies = bodies(&recorded);
        assert_eq!(
            bodies[1]["thinking"]["budget_tokens"].as_u64(),
            Some(3999),
            "the tool round keeps the stored budget rather than the edited one"
        );
        task.abort();
    }

    #[tokio::test]
    async fn anthropic_recovers_a_tool_round_without_a_usable_stored_budget() {
        use axum::body::Bytes;

        let recorded = recorder();
        let seen = Arc::clone(&recorded);
        let app = Router::new().route(
            "/v1/messages",
            post(move |body: Bytes| {
                let seen = Arc::clone(&seen);
                async move {
                    record(&seen, &body);
                    event_stream(native_anthropic_tool_reply())
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        // A native turn records the budget it was called with.
        let map = mapping(&[
            (ThinkingLevel::Off, None),
            (ThinkingLevel::High, Some(ThinkingApi::Tokens(8192))),
        ]);
        let mut first = anthropic_request(&base);
        first.max_output = 4000;
        first.thinking = Some(ThinkingLevel::High);
        first.thinking_map = Some(map);
        let reply = client.chat(first).await.unwrap();
        let continuation = reply
            .continuation
            .expect("a tool call keeps the native state");
        assert_eq!(continuation.state["thinking_budget"].as_u64(), Some(3999));

        // An old record carries the signed blocks but not the budget. The
        // tool round must not fill it in from the edited current mapping: it
        // recovers without native thinking instead.
        let mut old_record = continuation.clone();
        old_record
            .state
            .as_object_mut()
            .unwrap()
            .remove("thinking_budget");
        let edited = mapping(&[
            (ThinkingLevel::Off, None),
            (ThinkingLevel::High, Some(ThinkingApi::Tokens(1024))),
        ]);
        let messages = || {
            vec![
                ChatMessage::new(ChatRole::System, "be brief"),
                ChatMessage::new(ChatRole::User, "hello"),
                ChatMessage::assistant_calls(
                    Some("Thinking about it.".to_owned()),
                    vec![ChatToolCall {
                        id: "toolu_1".to_owned(),
                        name: "read_file".to_owned(),
                        arguments: "{\"path\":\"a.txt\"}".to_owned(),
                    }],
                ),
                ChatMessage::tool_result("toolu_1", "file contents"),
            ]
        };
        let mut second = anthropic_request(&base);
        second.max_output = 4000;
        second.thinking = Some(ThinkingLevel::High);
        second.thinking_map = Some(edited);
        second.messages = messages();
        second.continuation = Some(old_record);
        client.chat(second).await.unwrap();

        // A refreshed output limit can fall below the stored budget: sending
        // it would be an invalid body, so the same recovery applies.
        let mut third = anthropic_request(&base);
        third.max_output = 3000;
        third.thinking = Some(ThinkingLevel::High);
        third.thinking_map = Some(edited);
        third.messages = messages();
        third.continuation = Some(continuation);
        client.chat(third).await.unwrap();

        let bodies = bodies(&recorded);
        for (index, body) in [(1, &bodies[1]), (2, &bodies[2])] {
            assert!(
                body.get("thinking").is_none(),
                "recovered round {index} sends no thinking: {body}"
            );
            let assistant = body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|message| message["role"] == "assistant")
                .unwrap();
            let content = assistant["content"].as_array().unwrap();
            assert!(
                content.iter().all(|block| block["type"] != "thinking"),
                "the signed native blocks are not replayed: {content:?}"
            );
            assert_eq!(
                content[0]["text"], "Thinking about it.",
                "the generated assistant content is used instead"
            );
        }
        task.abort();
    }

    #[tokio::test]
    async fn anthropic_omits_thinking_when_the_reply_limit_cannot_leave_room() {
        use axum::body::Bytes;

        let recorded = recorder();
        let seen = Arc::clone(&recorded);
        let app = Router::new().route(
            "/v1/messages",
            post(move |body: Bytes| {
                let seen = Arc::clone(&seen);
                async move {
                    record(&seen, &body);
                    event_stream(named_sse(&[
                        (
                            "message_start",
                            json!({"type": "message_start", "message": {
                                "id": "msg_1",
                                "type": "message",
                                "role": "assistant",
                                "content": [],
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
                                "delta": {"type": "text_delta", "text": "ok"},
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
                    ]))
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let map = mapping(&[
            (ThinkingLevel::Off, None),
            (ThinkingLevel::Minimal, Some(ThinkingApi::Tokens(1024))),
        ]);
        let mut request = anthropic_request(&base);
        request.max_output = 1024;
        request.thinking = Some(ThinkingLevel::Minimal);
        request.thinking_map = Some(map);
        client.chat(request).await.unwrap();

        let bodies = bodies(&recorded);
        assert!(
            bodies[0].get("thinking").is_none(),
            "a reply limit with no room for thought sends no thinking control: {:?}",
            bodies[0]
        );
        task.abort();
    }

    #[tokio::test]
    async fn anthropic_sends_a_tool_results_picture_as_an_image_block() {
        use axum::body::Bytes;
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD;

        let recorded = recorder();
        let seen = Arc::clone(&recorded);
        let stream = named_sse(&[
            (
                "message_start",
                json!({"type": "message_start", "message": {
                    "id": "msg_1", "type": "message", "role": "assistant",
                    "content": [], "usage": {"input_tokens": 1},
                }}),
            ),
            (
                "content_block_start",
                json!({"type": "content_block_start", "index": 0,
                    "content_block": {"type": "text", "text": ""}}),
            ),
            (
                "content_block_delta",
                json!({"type": "content_block_delta", "index": 0,
                    "delta": {"type": "text_delta", "text": "done"}}),
            ),
            (
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            (
                "message_delta",
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
                    "usage": {"output_tokens": 1}}),
            ),
            ("message_stop", json!({"type": "message_stop"})),
        ]);
        let app = Router::new().route(
            "/v1/messages",
            post(move |body: Bytes| {
                let seen = Arc::clone(&seen);
                let stream = stream.clone();
                async move {
                    record(&seen, &body);
                    event_stream(stream)
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let image = tool_image();
        let mut request = anthropic_request(&base);
        request.messages = vec![
            ChatMessage::new(ChatRole::System, "be brief"),
            ChatMessage::new(ChatRole::User, "look at the screen"),
            screenshot_call(),
            screenshot_result(image.clone()),
        ];
        request.continuation = None;

        client.chat(request).await.unwrap();

        let body = bodies(&recorded).pop().unwrap();
        let tool_result = &body["messages"][2]["content"][0];
        assert_eq!(tool_result["type"], "tool_result");
        assert_eq!(tool_result["tool_use_id"], "call_1");
        let blocks = tool_result["content"]
            .as_array()
            .expect("a tool result with a picture sends its content as blocks");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[0]["text"], "screenshot 1280x800 (4 bytes)");
        assert_eq!(blocks[1]["type"], "image");
        assert_eq!(blocks[1]["source"]["type"], "base64");
        assert_eq!(blocks[1]["source"]["media_type"], "image/jpeg");
        assert_eq!(blocks[1]["source"]["data"], STANDARD.encode(&image.bytes));
        task.abort();
    }
}
