//! The OpenAI Responses protocol adapter.
//!
//! This module owns the Responses wire shapes and translates its streaming
//! replies into the shared Model vocabulary. The former `model::responses`
//! module path re-exports this adapter for compatibility.

use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    ChatReply, ChatRequest, ChatRole, ChatToolCall, ModelClient, ModelError, ProviderProtocol,
    Reasoning, Usage, image_data_url, protocol_wire, provider_error, says_input_too_long, send,
};

pub(super) async fn openai_responses(
    client: &ModelClient,
    request: &ChatRequest<'_>,
    reasoning: &Reasoning,
) -> Result<ChatReply, ModelError> {
    let url = format!("{}/responses", request.base_url.trim_end_matches('/'));
    let body = responses_body(request, reasoning);
    let response = send(
        client
            .http
            .post(url)
            .bearer_auth(request.api_key)
            .json(&body),
    )
    .await?;

    read_responses_stream(response, request).await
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
    tools: Vec<ResponsesTool<'a>>,
    stream: bool,
    max_output_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ResponsesReasoning>,
}

/// A tool as OpenAI Responses declares it.
#[derive(Serialize)]
struct ResponsesTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    name: &'a str,
    description: &'a str,
    parameters: &'a Value,
}

/// How much thought OpenAI Responses should give the reply.
#[derive(Serialize)]
struct ResponsesReasoning {
    effort: String,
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
        }
    }
}

/// Builds the body of one OpenAI Responses call.
fn responses_body<'a>(request: &'a ChatRequest<'_>, reasoning: &Reasoning) -> ResponsesBody<'a> {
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
            ChatRole::User => vec![serde_json::json!({
                "role": "user",
                "content": [{
                    "type": "input_text",
                    "text": message.content.as_deref().unwrap_or_default(),
                }],
            })],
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
            ChatRole::Tool => vec![match &message.image {
                Some(image) => serde_json::json!({
                    "type": "function_call_output",
                    "call_id": message.tool_call_id.as_deref().unwrap_or_default(),
                    "output": [
                        {
                            "type": "input_text",
                            "text": message.content.as_deref().unwrap_or_default(),
                        },
                        {"type": "input_image", "image_url": image_data_url(image)},
                    ],
                }),
                None => serde_json::json!({
                    "type": "function_call_output",
                    "call_id": message.tool_call_id.as_deref().unwrap_or_default(),
                    "output": message.content.as_deref().unwrap_or_default(),
                }),
            }],
        };
        normalized.push(items);
    }

    let last_assistant = request
        .messages
        .iter()
        .rposition(|message| message.role == ChatRole::Assistant);
    if let Some(index) = last_assistant
        && index + 1 < request.messages.len()
        && request.messages[index + 1..]
            .iter()
            .all(|message| message.role == ChatRole::Tool)
        && let Some(items) = responses_continuation(request)
    {
        normalized[index] = items;
    }

    let system = system_texts.join("\n\n");
    let tools = request
        .tools
        .iter()
        .map(|tool| ResponsesTool {
            kind: "function",
            name: &tool.name,
            description: &tool.description,
            parameters: &tool.parameters,
        })
        .collect();
    ResponsesBody {
        model: request.model,
        instructions: if system.is_empty() {
            None
        } else {
            Some(system)
        },
        input: normalized.into_iter().flatten().collect(),
        tools,
        stream: true,
        max_output_tokens: request.max_output,
        reasoning: reasoning
            .effort()
            .map(|effort| ResponsesReasoning { effort }),
    }
}

/// The raw OpenAI Responses items to replay, when this Provider supplies them.
fn responses_continuation(request: &ChatRequest<'_>) -> Option<Vec<Value>> {
    request
        .continuation_state(ProviderProtocol::OpenAiResponses)?
        .get("items")?
        .as_array()
        .cloned()
}

/// Reads one OpenAI Responses stream into the shared reply vocabulary.
async fn read_responses_stream(
    response: reqwest::Response,
    request: &ChatRequest<'_>,
) -> Result<ChatReply, ModelError> {
    let mut events = response.bytes_stream().eventsource();
    let mut text = String::new();
    let mut items = Vec::new();
    let mut arguments: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    let mut usage = Usage::default();
    let mut completed = false;
    let mut incomplete: Option<String> = None;
    let mut output: Option<Vec<Value>> = None;

    while let Some(event) = events.next().await {
        let event = event.map_err(|_| ModelError::Transport)?;
        let data = event.data.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            break;
        }
        let value: Value = serde_json::from_str(data).map_err(|_| ModelError::Protocol)?;
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(event.event.as_str());
        match kind {
            "response.output_text.delta" => {
                if let Some(delta) = value.get("delta").and_then(Value::as_str) {
                    text.push_str(delta);
                }
            }
            "response.function_call_arguments.delta" => {
                if let (Some(item_id), Some(delta)) = (
                    value.get("item_id").and_then(Value::as_str),
                    value.get("delta").and_then(Value::as_str),
                ) {
                    arguments
                        .entry(item_id.to_owned())
                        .or_default()
                        .push_str(delta);
                }
            }
            "response.output_item.done" => {
                if let Some(item) = value.get("item")
                    && !item.is_null()
                {
                    items.push(item.clone());
                }
            }
            "response.completed" | "response.incomplete" => {
                completed = true;
                let Some(report) = value.get("response") else {
                    return Err(ModelError::Protocol);
                };
                if let Some(reported) = report.get("usage") {
                    usage = serde_json::from_value::<ResponsesUsage>(reported.clone())
                        .map_err(|_| ModelError::Protocol)?
                        .normalize();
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
                let message = provider_error(&value, data);
                // A failed response whose own error fields name an over-long
                // input is the context limit, not a Provider fault.
                if says_input_too_long(&value) {
                    return Err(ModelError::ContextTooLarge);
                }
                let usage = value
                    .pointer("/response/usage")
                    .and_then(|reported| {
                        serde_json::from_value::<ResponsesUsage>(reported.clone()).ok()
                    })
                    .map_or(usage, ResponsesUsage::normalize);
                return Err(ModelError::ProviderStream {
                    message,
                    usage,
                    retryable: responses_error_retryable(&value),
                });
            }
            _ => {}
        }
    }

    if let Some(reason) = incomplete {
        return Err(match reason.as_str() {
            "max_output_tokens" => ModelError::Truncated { usage },
            "content_filter" => ModelError::Filtered { usage },
            _ => ModelError::Protocol,
        });
    }
    if !completed {
        return Err(ModelError::StreamEnded { usage });
    }

    let output = output.unwrap_or(items);
    let tool_calls = responses_tool_calls(&output, &arguments);
    if text.is_empty() && tool_calls.is_empty() && !request.allow_empty {
        return Err(ModelError::Empty);
    }
    let continuation = if tool_calls.is_empty() {
        None
    } else {
        Some(neha_loop::Continuation {
            protocol: protocol_wire(ProviderProtocol::OpenAiResponses),
            provider: request.provider.to_owned(),
            model: request.model.to_owned(),
            state: serde_json::json!({"items": output}),
        })
    };

    Ok(ChatReply {
        text,
        tool_calls,
        usage,
        continuation,
    })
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
mod tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::OriginalUri;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::post;
    use serde_json::json;

    use super::image_data_url;
    use crate::model::{
        ChatMessage, ChatRequest, ChatRole, ChatTool, ChatToolCall, ModelClient, ModelError,
        ProviderProtocol, ThinkingLevel, Usage, bodies, event_stream, provider, record, recorder,
        request, screenshot_call, screenshot_result, sse, sse_reply, tool_image, wire,
    };

    fn responses_request(base_url: &str) -> ChatRequest<'static> {
        let mut request = request(base_url, "sk-test");
        request.protocol = ProviderProtocol::OpenAiResponses;
        request.thinking = Some(ThinkingLevel::High);
        request.max_output = 256;
        request.tools = vec![ChatTool {
            name: "read_file".to_owned(),
            description: "Read a file.".to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {"path": {"type": "string"}},
            }),
        }];
        request
    }

    #[tokio::test]
    async fn a_failed_responses_call_is_retried_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let stream = sse(&[
            json!({"type": "response.output_text.delta", "delta": "retried"}),
            json!({
                "type": "response.completed",
                "response": {"status": "completed", "usage": {"input_tokens": 1, "output_tokens": 1}},
            }),
        ]);
        let app = Router::new().route(
            "/v1/responses",
            post(move || {
                let seen = Arc::clone(&seen);
                let stream = stream.clone();
                async move {
                    if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                        return (StatusCode::INTERNAL_SERVER_ERROR, "later").into_response();
                    }
                    event_stream(stream).into_response()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let reply = client.chat(responses_request(&base)).await.unwrap();

        assert_eq!(reply.text, "retried");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[tokio::test]
    async fn a_failed_responses_stream_keeps_its_usage_and_is_retried() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let failed = sse(&[json!({
            "type": "response.failed",
            "response": {
                "status": "failed",
                "error": {"code": "server_error", "message": "later"},
                "usage": {"input_tokens": 5, "output_tokens": 2},
            },
        })]);
        let ok = sse(&[
            json!({"type": "response.output_text.delta", "delta": "retried"}),
            json!({
                "type": "response.completed",
                "response": {"status": "completed",
                    "usage": {"input_tokens": 3, "output_tokens": 1}},
            }),
        ]);
        let app = Router::new().route(
            "/v1/responses",
            post(move || {
                let seen = Arc::clone(&seen);
                let failed = failed.clone();
                let ok = ok.clone();
                async move {
                    if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                        event_stream(failed)
                    } else {
                        event_stream(ok)
                    }
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let reply = client.chat(responses_request(&base)).await.unwrap();
        assert_eq!(reply.text, "retried");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(
            reply.usage,
            Usage {
                uncached_input: 8,
                cache_read: 0,
                cache_write: 0,
                output: 3,
                reasoning: 0,
            }
        );
        task.abort();
    }

    #[tokio::test]
    async fn openai_responses_streams_text_and_tool_calls_with_reasoning() {
        let recorded = recorder();
        let seen = Arc::clone(&recorded);
        let stream = sse(&[
            json!({
                "type": "response.output_item.done",
                "item": {"type": "reasoning", "id": "rs_1", "summary": []},
            }),
            json!({"type": "response.output_text.delta", "delta": "Done"}),
            json!({
                "type": "response.function_call_arguments.delta",
                "item_id": "fc_1",
                "delta": "{\"path\":\"a.txt\"}",
            }),
            json!({
                "type": "response.output_item.done",
                "item": {
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "call_1",
                    "name": "read_file",
                    "arguments": "{\"path\":\"a.txt\"}",
                },
            }),
            json!({
                "type": "response.completed",
                "response": {
                    "status": "completed",
                    "output": [
                        {"type": "reasoning", "id": "rs_1", "summary": []},
                        {
                            "type": "message",
                            "id": "msg_1",
                            "role": "assistant",
                            "content": [{"type": "output_text", "text": "Done"}],
                        },
                        {
                            "type": "function_call",
                            "id": "fc_1",
                            "call_id": "call_1",
                            "name": "read_file",
                            "arguments": "{\"path\":\"a.txt\"}",
                        },
                    ],
                    "usage": {
                        "input_tokens": 10,
                        "input_tokens_details": {"cached_tokens": 4, "cache_write_tokens": 2},
                        "output_tokens": 2,
                        "output_tokens_details": {"reasoning_tokens": 1},
                    },
                },
            }),
        ]);
        let app = Router::new().route(
            "/v1/responses",
            post(move |uri: OriginalUri, headers: HeaderMap, body: Bytes| {
                let seen = Arc::clone(&seen);
                let stream = stream.clone();
                async move {
                    assert_eq!(uri.path(), "/v1/responses");
                    assert_eq!(
                        headers.get("authorization").unwrap().to_str().unwrap(),
                        "Bearer sk-test"
                    );
                    record(&seen, &body);
                    event_stream(stream)
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let reply = client.chat(responses_request(&base)).await.unwrap();

        assert_eq!(reply.text, "Done");
        assert_eq!(reply.tool_calls.len(), 1);
        assert_eq!(reply.tool_calls[0].id, "call_1");
        assert_eq!(reply.tool_calls[0].name, "read_file");
        assert_eq!(reply.tool_calls[0].arguments, "{\"path\":\"a.txt\"}");
        assert_eq!(
            reply.usage,
            Usage {
                uncached_input: 4,
                cache_read: 4,
                cache_write: 2,
                output: 2,
                reasoning: 1,
            }
        );

        let body = bodies(&recorded).pop().unwrap();
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["stream"], true);
        assert_eq!(body["max_output_tokens"].as_u64(), Some(256));
        assert_eq!(body["reasoning"]["effort"], "high");
        assert_eq!(body["instructions"], "be brief");
        assert!(body.get("messages").is_none());
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 1);
        assert_eq!(input[0]["role"], "user");
        assert_eq!(input[0]["content"][0]["type"], "input_text");
        assert_eq!(input[0]["content"][0]["text"], "hello");
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["name"], "read_file");
        assert_eq!(body["tools"][0]["description"], "Read a file.");
        assert_eq!(body["tools"][0]["parameters"]["type"], "object");

        let continuation = reply
            .continuation
            .expect("a tool call keeps the native state");
        assert_eq!(
            continuation.protocol,
            wire(ProviderProtocol::OpenAiResponses)
        );
        assert_eq!(continuation.provider, "test-provider");
        assert_eq!(continuation.model, "test-model");
        let items = continuation.state["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0]["type"], "reasoning");
        assert_eq!(items[1]["type"], "message");
        assert_eq!(items[2]["type"], "function_call");
        assert_eq!(items[2]["call_id"], "call_1");
        task.abort();
    }

    #[tokio::test]
    async fn openai_responses_continuation_replays_the_native_assistant_items() {
        let native = sse(&[
            json!({
                "type": "response.output_item.done",
                "item": {"type": "reasoning", "id": "rs_1", "summary": []},
            }),
            json!({
                "type": "response.output_item.done",
                "item": {
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "call_1",
                    "name": "read_file",
                    "arguments": "{\"path\":\"a.txt\"}",
                },
            }),
            json!({
                "type": "response.completed",
                "response": {
                    "status": "completed",
                    "output": [
                        {"type": "reasoning", "id": "rs_1", "summary": []},
                        {
                            "type": "function_call",
                            "id": "fc_1",
                            "call_id": "call_1",
                            "name": "read_file",
                            "arguments": "{\"path\":\"a.txt\"}",
                        },
                    ],
                    "usage": {"input_tokens": 8, "output_tokens": 3},
                },
            }),
        ]);
        let app = Router::new().route(
            "/v1/responses",
            post(move || {
                let native = native.clone();
                async move { event_stream(native) }
            }),
        );
        let (first_base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let first = client.chat(responses_request(&first_base)).await.unwrap();
        assert!(first.text.is_empty());
        assert_eq!(first.tool_calls.len(), 1);
        let continuation = first
            .continuation
            .expect("a tool call keeps the native state");
        task.abort();

        let recorded = recorder();
        let seen = Arc::clone(&recorded);
        let second = sse(&[
            json!({"type": "response.output_text.delta", "delta": "ok"}),
            json!({
                "type": "response.completed",
                "response": {"status": "completed", "usage": {"input_tokens": 5, "output_tokens": 1}},
            }),
        ]);
        let app = Router::new().route(
            "/v1/responses",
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
        let mut request = responses_request(&base);
        request.messages = vec![
            ChatMessage::new(ChatRole::System, "be brief"),
            ChatMessage::new(ChatRole::User, "hello"),
            ChatMessage::assistant_calls(
                Some("Calling read_file.".to_owned()),
                vec![ChatToolCall {
                    id: "call_1".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: "{\"path\":\"a.txt\"}".to_owned(),
                }],
            ),
            ChatMessage::tool_result("call_1", "file contents"),
        ];
        request.continuation = Some(continuation);

        let reply = client.chat(request).await.unwrap();

        assert_eq!(reply.text, "ok");
        let body = bodies(&recorded).pop().unwrap();
        let input = body["input"].as_array().unwrap();
        assert_eq!(
            input.len(),
            4,
            "the native items replace the generated assistant message"
        );
        assert_eq!(input[0]["role"], "user");
        assert_eq!(input[1]["type"], "reasoning");
        assert_eq!(input[2]["type"], "function_call");
        assert_eq!(input[2]["call_id"], "call_1");
        assert_eq!(input[3]["type"], "function_call_output");
        assert_eq!(input[3]["call_id"], "call_1");
        assert_eq!(input[3]["output"], "file contents");
        assert!(
            input.iter().all(|item| item["role"] != "assistant"),
            "no generated assistant message survives: {input:?}"
        );
        task.abort();
    }

    #[tokio::test]
    async fn responses_sends_a_tool_results_picture_as_input_image() {
        let recorded = recorder();
        let seen = Arc::clone(&recorded);
        let reply = sse(&[
            json!({"type": "response.output_text.delta", "delta": "ok"}),
            json!({
                "type": "response.completed",
                "response": {"status": "completed", "usage": {"input_tokens": 5, "output_tokens": 1}},
            }),
        ]);
        let app = Router::new().route(
            "/v1/responses",
            post(move |body: Bytes| {
                let seen = Arc::clone(&seen);
                let reply = reply.clone();
                async move {
                    record(&seen, &body);
                    event_stream(reply)
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let image = tool_image();
        let mut request = responses_request(&base);
        request.messages = vec![
            ChatMessage::new(ChatRole::System, "be brief"),
            ChatMessage::new(ChatRole::User, "look at the screen"),
            screenshot_call(),
            screenshot_result(image.clone()),
        ];

        client.chat(request).await.unwrap();

        let body = bodies(&recorded).pop().unwrap();
        let output = &body["input"][2];
        assert_eq!(output["type"], "function_call_output");
        assert_eq!(output["call_id"], "call_1");
        let parts = output["output"]
            .as_array()
            .expect("a tool result with a picture sends its output as parts");
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["type"], "input_text");
        assert_eq!(parts[0]["text"], "screenshot 1280x800 (4 bytes)");
        assert_eq!(parts[1]["type"], "input_image");
        assert_eq!(parts[1]["image_url"], image_data_url(&image));
        task.abort();
    }

    #[tokio::test]
    async fn a_responses_failure_reads_only_its_error_fields() {
        // The failed response's own error is an invalid key; a fixture value
        // elsewhere in the payload mentions the context limit.
        let body = sse(&[json!({
            "type": "response.failed",
            "response": {
                "status": "failed",
                "error": {"code": "invalid_api_key", "message": "invalid API key"},
                "metadata": {"test_case": "context_length_exceeded"},
            },
        })]);
        let app = sse_reply(Router::new(), ProviderProtocol::OpenAiResponses, body);
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let error = client.chat(responses_request(&base)).await.unwrap_err();

        assert!(
            !matches!(error, ModelError::ContextTooLarge),
            "an unrelated error is not the context limit: {error:?}"
        );
        match error {
            ModelError::ProviderStream { message, .. } => {
                assert_eq!(message, "invalid API key");
            }
            other => panic!("expected the Provider's own error, got {other:?}"),
        }
        task.abort();
    }

    #[tokio::test]
    async fn a_responses_error_code_that_names_too_long_compacts() {
        let body = sse(&[json!({
            "type": "response.failed",
            "response": {
                "status": "failed",
                "error": {"code": "context_length_exceeded", "message": "too long"},
            },
        })]);
        let app = sse_reply(Router::new(), ProviderProtocol::OpenAiResponses, body);
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let error = client.chat(responses_request(&base)).await.unwrap_err();

        assert!(matches!(error, ModelError::ContextTooLarge), "{error:?}");
        task.abort();
    }
}
