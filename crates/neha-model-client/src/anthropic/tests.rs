use std::sync::Arc;

use axum::Router;
use axum::routing::post;
use serde_json::json;

use crate::test_support::{ScriptedModelServer, ScriptedReply, named_sse};
use crate::{
    ChatMessage, ChatRequest, ChatRole, ChatTool, ChatToolCall, ModelClient, ModelError,
    ProviderProtocol, ThinkingApi, ThinkingLevel, Usage, bodies, event_stream, mapping, provider,
    record, recorder, request, screenshot_call, screenshot_result, sse_reply, tool_image,
    two_images, wire,
};

fn anthropic_request(base_url: &str) -> ChatRequest<'static> {
    let mut request = request(base_url, "sk-test");
    request.protocol = ProviderProtocol::AnthropicMessages;
    request.max_output = Some(2000);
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
    let server = ScriptedModelServer::start(vec![ScriptedReply::sse(stream)]).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client
        .chat(anthropic_request(server.base_url()))
        .await
        .unwrap();

    let recorded = server.requests();
    assert_eq!(recorded[0].header("x-api-key"), Some("sk-test"));
    assert_eq!(recorded[0].header("anthropic-version"), Some("2023-06-01"));
    assert!(
        recorded[0].header("authorization").is_none(),
        "Anthropic authenticates with x-api-key"
    );
    assert_eq!(reply.text, "Hi");
    let reasoning = reply.reasoning.as_ref().expect("thinking is normalized");
    assert_eq!(reasoning.text.as_deref(), Some("Let me think."));
    assert!(!reasoning.redacted);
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

            web_search_requests: 0,
        }
    );

    let body = &recorded[0].body;
    assert_eq!(body["model"], "test-model");
    assert_eq!(body["max_tokens"].as_u64(), Some(2000));
    assert_eq!(body["stream"], true);
    assert_eq!(body["system"][0]["type"], "text");
    assert_eq!(body["system"][0]["text"], "be brief\n\nand kind");
    assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
    assert_eq!(body["thinking"]["type"], "enabled");
    assert_eq!(body["thinking"]["budget_tokens"].as_u64(), Some(1500));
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
}

#[tokio::test]
async fn anthropic_final_reply_keeps_thinking_and_redaction_without_native_state() {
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
                "content_block": {"type": "thinking", "thinking": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "thinking_delta", "thinking": "First "}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "signature_delta", "signature": "sig-secret"}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 1,
                "content_block": {"type": "redacted_thinking", "data": "opaque-secret"}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 1}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 2,
                "content_block": {"type": "thinking", "thinking": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 2,
                "delta": {"type": "thinking_delta", "thinking": "second"}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 2}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 3,
                "content_block": {"type": "text", "text": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 3,
                "delta": {"type": "text_delta", "text": "done"}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 3}),
        ),
        (
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
                "usage": {"output_tokens": 9, "output_tokens_details": {"thinking_tokens": 5}}}),
        ),
        ("message_stop", json!({"type": "message_stop"})),
    ]);
    let app = Router::new().route(
        "/v1/messages",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client.chat(anthropic_request(&base)).await.unwrap();

    assert_eq!(reply.text, "done");
    assert!(reply.tool_calls.is_empty());
    assert!(reply.continuation.is_none());
    let reasoning = reply.reasoning.expect("thinking is normalized");
    assert_eq!(reasoning.text.as_deref(), Some("First second"));
    assert!(reasoning.redacted);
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
async fn anthropic_tool_round_with_trailing_user_note_merges_user_and_keeps_thinking() {
    use axum::body::Bytes;

    let recorded = recorder();
    let seen = Arc::clone(&recorded);
    let reply_stream = single_text_sse("split and finished");
    let app = Router::new().route(
        "/v1/messages",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let reply_stream = reply_stream.clone();
            async move {
                record(&seen, &body);
                event_stream(reply_stream)
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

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
        ChatMessage::new(ChatRole::User, "retry in smaller chunks"),
    ];
    request.continuation = Some(neha::model::Continuation {
        protocol: wire(ProviderProtocol::AnthropicMessages).to_owned(),
        provider: "test-provider".to_owned(),
        model: "test-model".to_owned(),
        state: json!({
            "thinking_budget": 1999,
            "blocks": [
                {"type": "thinking", "thinking": "Let me think.", "signature": "sig-abc"},
                {"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {"path": "a.txt"}},
            ]
        }),
    });

    let reply = client.chat(request).await.unwrap();
    assert_eq!(reply.text, "split and finished");

    let body = bodies(&recorded).pop().unwrap();
    assert_eq!(
        body["thinking"]["type"], "enabled",
        "a trailing recovery note after tool results stays in the tool round so signed thinking stays enabled: {body}"
    );
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(
        messages.len(),
        3,
        "tool_result and trailing user note merge into one user message: {messages:?}"
    );
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[1]["content"][0]["type"], "thinking");
    assert_eq!(messages[1]["content"][0]["signature"], "sig-abc");
    assert_eq!(messages[2]["role"], "user");
    let user_blocks = messages[2]["content"].as_array().unwrap();
    assert_eq!(user_blocks.len(), 2, "{user_blocks:?}");
    assert_eq!(user_blocks[0]["type"], "tool_result");
    assert_eq!(user_blocks[0]["tool_use_id"], "toolu_1");
    assert_eq!(user_blocks[1]["type"], "text");
    assert_eq!(user_blocks[1]["text"], "retry in smaller chunks");
    task.abort();
}

#[tokio::test]
async fn thinking_tokens_without_text_are_reported_as_redacted() {
    let stream = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":1,\"output_tokens_details\":{\"thinking_tokens\":7}}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Answer.\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );
    let app = Router::new().route(
        "/v1/messages",
        post(move || {
            let stream = stream.to_owned();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let reply = client.chat(anthropic_request(&base)).await.unwrap();
    assert_eq!(reply.text, "Answer.");
    let reasoning = reply
        .reasoning
        .as_ref()
        .expect("hidden reasoning is explicit");
    assert_eq!(reasoning.text, None);
    assert!(reasoning.redacted);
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
    let reasoning = reply.reasoning.as_ref().expect("redaction is normalized");
    assert_eq!(reasoning.text, None);
    assert!(reasoning.redacted);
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
async fn a_max_tokens_stop_keeps_generated_text_and_skips_partial_tool_input() {
    let stream = named_sse(&[
        (
            "message_start",
            json!({"type": "message_start", "message": {
                "id": "msg_1",
                "type": "message",
                "role": "assistant",
                "content": [],
                "model": "test-model",
                "usage": {"input_tokens": 10},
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
                "delta": {"type": "text_delta", "text": "Partial "}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "text_delta", "text": "answer"}}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 1,
                "content_block": {"type": "tool_use", "id": "toolu_1",
                    "name": "write_file", "input": {}}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 1,
                "delta": {"type": "input_json_delta", "partial_json": "{\"path\":\"a.txt\""}}),
        ),
        (
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"},
                "usage": {"output_tokens": 12}}),
        ),
    ]);
    let app = Router::new().route(
        "/v1/messages",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client.chat(anthropic_request(&base)).await;

    match error {
        Err(ModelError::Truncated {
            usage,
            partial_text,
            ..
        }) => {
            assert_eq!(partial_text.as_deref(), Some("Partial answer"));
            assert_eq!(usage.budgeted(), 22);
        }
        other => panic!("expected a truncated stream, got {other:?}"),
    }
    task.abort();
}

#[tokio::test]
async fn anthropic_truncation_captures_truncated_tool_name() {
    let stream = named_sse(&[
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 0,
                "content_block": {"type": "tool_use", "id": "toolu_1",
                    "name": "present_widget", "input": {}}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "input_json_delta", "partial_json": "{\"html\":\"<div"}}),
        ),
        (
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"},
                "usage": {"output_tokens": 3}}),
        ),
    ]);
    let app = Router::new().route(
        "/v1/messages",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client.chat(anthropic_request(&base)).await;

    match error {
        Err(ModelError::Truncated {
            truncated_tool_call,
            truncated_tool_name,
            ..
        }) => {
            assert!(truncated_tool_call);
            assert_eq!(truncated_tool_name.as_deref(), Some("present_widget"));
        }
        other => panic!("expected a truncated stream, got {other:?}"),
    }
    task.abort();
}

#[tokio::test]
async fn a_max_tokens_stop_with_only_partial_tool_input_keeps_no_text() {
    let stream = named_sse(&[
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 0,
                "content_block": {"type": "tool_use", "id": "toolu_1",
                    "name": "write_file", "input": {}}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "input_json_delta", "partial_json": "{\"path\":\"a.txt\""}}),
        ),
        (
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"},
                "usage": {"output_tokens": 3}}),
        ),
    ]);
    let app = Router::new().route(
        "/v1/messages",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client.chat(anthropic_request(&base)).await;

    match error {
        Err(ModelError::Truncated {
            partial_text,
            partial_reasoning,
            ..
        }) => {
            assert_eq!(partial_text, None, "a cut tool call is not a partial reply");
            assert_eq!(partial_reasoning, None, "no thinking block, no reasoning");
        }
        other => panic!("expected a truncated stream, got {other:?}"),
    }
    task.abort();
}

#[tokio::test]
async fn a_max_tokens_stop_keeps_only_the_thinking_text_it_produced() {
    let stream = named_sse(&[
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 0,
                "content_block": {"type": "thinking", "thinking": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "thinking_delta", "thinking": "First "}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "thinking_delta", "thinking": "thought"}}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 1,
                "content_block": {"type": "redacted_thinking", "data": "opaque"}}),
        ),
        (
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"},
                "usage": {"output_tokens": 12}}),
        ),
    ]);
    let app = Router::new().route(
        "/v1/messages",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client.chat(anthropic_request(&base)).await;

    match error {
        Err(ModelError::Truncated {
            partial_text,
            partial_reasoning,
            ..
        }) => {
            assert_eq!(
                partial_text, None,
                "a cut before any text keeps no reply text"
            );
            assert_eq!(
                partial_reasoning.as_deref(),
                Some("First thought"),
                "the thinking text is kept in block order; the redacted block adds nothing"
            );
        }
        other => panic!("expected a truncated stream, got {other:?}"),
    }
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
    first.max_output = Some(4000);
    first.thinking = Some(ThinkingLevel::High);
    first.thinking_map = Some(first_map);
    let reply = client.chat(first).await.unwrap();
    let continuation = reply
        .continuation
        .expect("a tool call keeps the native state");
    let bodies_before = bodies(&recorded);
    assert_eq!(
        bodies_before[0]["thinking"]["budget_tokens"].as_u64(),
        Some(3000),
        "the mapped budget reserves room for the reply below the output limit"
    );
    assert_eq!(
        continuation.state["thinking_budget"].as_u64(),
        Some(3000),
        "the continuation records the budget the native turn used"
    );

    // The Admin edits the mapping between steps: the tool round keeps the
    // budget its native turn started with.
    let edited_map = mapping(&[
        (ThinkingLevel::Off, None),
        (ThinkingLevel::High, Some(ThinkingApi::Tokens(2048))),
    ]);
    let mut second = anthropic_request(&base);
    second.max_output = Some(4000);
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
        Some(3000),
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
    first.max_output = Some(4000);
    first.thinking = Some(ThinkingLevel::High);
    first.thinking_map = Some(map);
    let reply = client.chat(first).await.unwrap();
    let continuation = reply
        .continuation
        .expect("a tool call keeps the native state");
    assert_eq!(continuation.state["thinking_budget"].as_u64(), Some(3000));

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
    second.max_output = Some(4000);
    second.thinking = Some(ThinkingLevel::High);
    second.thinking_map = Some(edited);
    second.messages = messages();
    second.continuation = Some(old_record);
    client.chat(second).await.unwrap();

    // A refreshed output limit can fall below the stored budget: sending
    // it would be an invalid body, so the same recovery applies.
    let mut third = anthropic_request(&base);
    third.max_output = Some(3000);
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
    request.max_output = Some(1024);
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

#[test]
fn anthropic_request_mixes_function_and_native_tools_but_disable_tools_suppresses_native() {
    use neha::model::NativeWebSearchSpec;

    let mut native = anthropic_request("https://api.anthropic.com/v1");
    native.vendor = Some("anthropic");
    native.model = "claude-sonnet-4";
    native.native_web_search = Some(NativeWebSearchSpec {
        enable_search: true,
        enable_fetch: false,
        max_uses: 6,
    });
    let (body, _) = super::anthropic_body(&native, &crate::Reasoning::None, true, false, true);
    let body = serde_json::to_value(body).unwrap();
    let tools = body["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0]["name"], "read_file");
    assert_eq!(tools[1]["type"], "web_search_20250305");
    assert_eq!(tools[1]["name"], "web_search");
    assert_eq!(tools[1]["max_uses"], 6);

    native.disable_tools = true;
    let client = ModelClient::new(neha_net::net::SecurityPolicy::default()).unwrap();
    let include_native = crate::web::native_fields_enabled(&client, &native);
    let (body, _) =
        super::anthropic_body(&native, &crate::Reasoning::None, true, true, include_native);
    let body = serde_json::to_value(body).unwrap();
    assert_eq!(body["tools"].as_array().unwrap().len(), 1);
    assert_eq!(body["tools"][0]["name"], "read_file");
    assert!(
        body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool["type"] != "web_search_20250305")
    );
}

#[tokio::test]
async fn anthropic_preserves_server_blocks_citations_and_search_usage() {
    let stream = named_sse(&[
        (
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "server_tool_use",
                    "id": "srv-1",
                    "name": "web_search",
                    "input": {"query": "topic"},
                    "caller": {"type": "direct"},
                },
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
                    "type": "web_search_tool_result",
                    "tool_use_id": "srv-1",
                    "content": [{
                        "type": "web_search_result",
                        "title": "Source",
                        "url": "https://example.com/source",
                        "snippet": "Snippet",
                    }],
                },
            }),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 1}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 2,
                "content_block": {"type": "text", "text": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 2,
                "delta": {"type": "text_delta", "text": "Answer"}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 2,
            "delta": {"type": "citations_delta", "citation": {
                "type": "web_search_result_location",
                "url": "https://example.com/source",
                "title": "Source",
                "encrypted_index": "",
            }}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 2}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 3,
                "content_block": {"type": "tool_use", "id": "toolu-1", "name": "read_file", "input": {}}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 3}),
        ),
        (
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": {"stop_reason": "tool_use"},
                "usage": {"output_tokens": 5, "server_tool_use": {"web_search_requests": 1}},
            }),
        ),
        ("message_stop", json!({"type": "message_stop"})),
    ]);
    let app = Router::new().route(
        "/v1/messages",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client.chat(anthropic_request(&base)).await.unwrap();

    assert_eq!(reply.text, "Answer");
    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(reply.tool_calls[0].name, "read_file");
    assert_eq!(reply.usage.web_search_requests, 1);
    assert_eq!(reply.web_activities.len(), 1);
    assert_eq!(reply.web_activities[0].queries, ["topic"]);
    assert_eq!(
        reply.web_activities[0].sources[0].url,
        "https://example.com/source"
    );
    let continuation = reply.continuation.expect("mixed native state is preserved");
    let blocks = continuation.state["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), 4);
    assert_eq!(blocks[0]["type"], "server_tool_use");
    assert_eq!(blocks[0]["caller"]["type"], "direct");
    assert_eq!(blocks[1]["type"], "web_search_tool_result");
    assert_eq!(
        blocks[2]["citations"][0]["url"],
        "https://example.com/source"
    );
    assert_eq!(blocks[3]["type"], "tool_use");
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

#[tokio::test]
async fn a_user_turn_and_a_tool_result_send_every_image_in_order() {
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
    let images = two_images();
    let mut request = anthropic_request(&base);
    request.messages = vec![
        ChatMessage::new(ChatRole::System, "be brief"),
        ChatMessage::new(ChatRole::User, "look at both").with_images(images.clone()),
        screenshot_call(),
        ChatMessage::tool_result("call_1", "two shots").with_images(images.clone()),
    ];
    request.continuation = None;

    client.chat(request).await.unwrap();

    let body = bodies(&recorded).pop().unwrap();
    let user = body["messages"][0]["content"]
        .as_array()
        .expect("the user turn is content blocks");
    assert_eq!(user.len(), 3);
    assert_eq!(user[0]["type"], "text");
    assert_eq!(user[0]["text"], "look at both");
    for (block, image) in user[1..].iter().zip(&images) {
        assert_eq!(block["type"], "image");
        assert_eq!(block["source"]["type"], "base64");
        assert_eq!(block["source"]["media_type"], image.media_type);
        assert_eq!(block["source"]["data"], STANDARD.encode(&image.bytes));
    }

    let tool = body["messages"][2]["content"][0]["content"]
        .as_array()
        .expect("a tool result with pictures sends content blocks");
    assert_eq!(tool.len(), 3);
    assert_eq!(tool[0]["type"], "text");
    assert_eq!(tool[0]["text"], "two shots");
    for (block, image) in tool[1..].iter().zip(&images) {
        assert_eq!(block["type"], "image");
        assert_eq!(block["source"]["media_type"], image.media_type);
        assert_eq!(block["source"]["data"], STANDARD.encode(&image.bytes));
    }
    task.abort();
}

/// A request whose history ends with a plain User Message.
fn cache_breakpoint_request(base_url: &str) -> ChatRequest<'static> {
    let mut request = anthropic_request(base_url);
    request.thinking = None;
    request.messages = vec![
        ChatMessage::new(ChatRole::System, "be brief"),
        ChatMessage::new(ChatRole::System, "and kind"),
        ChatMessage::new(ChatRole::User, "first"),
        ChatMessage::new(ChatRole::Assistant, "an answer"),
        ChatMessage::new(ChatRole::User, "second"),
    ];
    request
}

/// Counts the cache breakpoints in one request body.
fn cache_breakpoints(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::Object(map) => {
            usize::from(map.contains_key("cache_control"))
                + map.values().map(cache_breakpoints).sum::<usize>()
        }
        serde_json::Value::Array(items) => items.iter().map(cache_breakpoints).sum(),
        _ => 0,
    }
}

/// A complete Messages stream that answers one short text reply.
fn single_text_sse(text: &str) -> String {
    named_sse(&[
        (
            "message_start",
            json!({"type": "message_start", "message": {
                "id": "msg_1", "type": "message", "role": "assistant",
                "content": [], "usage": {"input_tokens": 1},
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

#[test]
fn anthropic_sends_three_cache_breakpoints_on_system_stable_history_and_last_message() {
    let request = cache_breakpoint_request("https://api.anthropic.com/v1");
    let (body, _) = super::anthropic_body(&request, &crate::Reasoning::None, true, true, false);
    let body = serde_json::to_value(body).unwrap();

    assert_eq!(body["system"][0]["type"], "text");
    assert_eq!(body["system"][0]["text"], "be brief\n\nand kind");
    assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(
        cache_breakpoints(&serde_json::Value::Array(messages.clone())),
        2,
        "the stable history boundary and the last message carry breakpoints: {messages:?}"
    );
    assert_eq!(
        messages[1]["content"][0]["cache_control"]["type"], "ephemeral",
        "the stable history boundary before the trigger User turn carries BP2: {messages:?}"
    );
    assert_eq!(
        messages.last().unwrap()["content"][0]["cache_control"]["type"],
        "ephemeral",
        "the last message's text block carries the breakpoint: {messages:?}"
    );
    assert_eq!(cache_breakpoints(&body), 3, "BP1, BP2, and BP3");
}

#[test]
fn anthropic_splits_the_static_system_prefix_at_static_system_bytes() {
    let mut request = request("https://api.anthropic.com/v1", "sk-test");
    request.protocol = ProviderProtocol::AnthropicMessages;
    let system = "stable instructions\n\ndynamic memory";
    request.messages = vec![
        ChatMessage::new(ChatRole::System, system),
        ChatMessage::new(ChatRole::User, "hello"),
    ];
    request.static_system_bytes = Some("stable instructions\n\n".len());
    let (body, _) = super::anthropic_body(&request, &crate::Reasoning::None, true, true, false);
    let body = serde_json::to_value(body).unwrap();

    let blocks = body["system"].as_array().expect("two system blocks");
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0]["text"], "stable instructions\n\n");
    assert_eq!(blocks[0]["cache_control"]["type"], "ephemeral");
    assert_eq!(blocks[1]["text"], "dynamic memory");
    assert!(blocks[1].get("cache_control").is_none());
    assert_eq!(cache_breakpoints(&body), 2, "BP1 and the last message");
}

#[test]
fn anthropic_keeps_one_system_block_for_missing_or_invalid_static_split() {
    let system = "static\n\ndynamic";
    let unicode_system = "界static\ndynamic";
    for (messages, split) in [
        (vec![ChatMessage::new(ChatRole::System, system)], None),
        (vec![ChatMessage::new(ChatRole::System, system)], Some(0)),
        (
            vec![ChatMessage::new(ChatRole::System, system)],
            Some(system.len()),
        ),
        (
            vec![ChatMessage::new(ChatRole::System, system)],
            Some(system.len() + 1),
        ),
        (
            vec![ChatMessage::new(ChatRole::System, unicode_system)],
            Some(1),
        ),
        // A split whose head or tail is only whitespace would send a blank
        // cache_control block, which Anthropic rejects with HTTP 400.
        (
            vec![ChatMessage::new(ChatRole::System, "   hello")],
            Some(3),
        ),
        (
            vec![ChatMessage::new(ChatRole::System, "hello\n\n")],
            Some(5),
        ),
        (
            vec![
                ChatMessage::new(ChatRole::System, "first"),
                ChatMessage::new(ChatRole::System, "second"),
            ],
            Some(3),
        ),
    ] {
        let mut request = request("https://api.anthropic.com/v1", "sk-test");
        request.protocol = ProviderProtocol::AnthropicMessages;
        let expected = if messages.len() == 1 {
            messages[0].content.clone().unwrap()
        } else {
            "first\n\nsecond".to_owned()
        };
        request.messages = messages;
        request.static_system_bytes = split;
        let (body, _) = super::anthropic_body(&request, &crate::Reasoning::None, true, true, false);
        let body = serde_json::to_value(body).unwrap();
        let blocks = body["system"].as_array().expect("one system block");
        assert_eq!(
            blocks.len(),
            1,
            "invalid split falls back to one block: {body}"
        );
        assert_eq!(blocks[0]["text"], expected);
        assert_eq!(blocks[0]["cache_control"]["type"], "ephemeral");
    }

    let mut request = request("https://api.anthropic.com/v1", "sk-test");
    request.protocol = ProviderProtocol::AnthropicMessages;
    request.messages = vec![ChatMessage::new(ChatRole::System, system)];
    request.static_system_bytes = Some(6);
    let (body, _) = super::anthropic_body(&request, &crate::Reasoning::None, false, true, false);
    let body = serde_json::to_value(body).unwrap();
    assert_eq!(
        body["system"], system,
        "include_cache=false sends plain text"
    );
    assert_eq!(cache_breakpoints(&body), 0);
}

#[test]
fn anthropic_keeps_bp2_fixed_across_tool_loop_steps_and_caps_breakpoints() {
    let mut request = request("https://api.anthropic.com/v1", "sk-test");
    request.protocol = ProviderProtocol::AnthropicMessages;
    let system = "stable prefix\n\ndynamic tail";
    request.static_system_bytes = Some("stable prefix\n\n".len());
    let mut messages = vec![
        ChatMessage::new(ChatRole::System, system),
        ChatMessage::new(ChatRole::User, "first"),
        ChatMessage::new(ChatRole::Assistant, "reply"),
        ChatMessage::new(ChatRole::User, "trigger"),
    ];
    let mut bodies = Vec::new();
    for step in 1..=3 {
        if step > 1 {
            let call_id = format!("call-{step}");
            messages.push(ChatMessage::assistant_calls(
                None,
                vec![ChatToolCall {
                    id: call_id.clone(),
                    name: "read_file".to_owned(),
                    arguments: "{}".to_owned(),
                }],
            ));
            messages.push(ChatMessage::tool_result(call_id, format!("result {step}")));
        }
        request.messages = messages.clone();
        let (body, _) =
            super::anthropic_body(&request, &crate::Reasoning::None, true, false, false);
        bodies.push(serde_json::to_value(body).unwrap());
    }
    for body in &bodies {
        assert_eq!(
            cache_breakpoints(body),
            3,
            "BP1 + BP2 + BP3, never more: {body}"
        );
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(
            messages[1]["content"][0]["text"], "reply",
            "BP2 stays on the same stable history message across steps: {messages:?}"
        );
        assert_eq!(
            messages[1]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );
        assert_eq!(
            messages.last().unwrap()["content"][0]["cache_control"]["type"],
            "ephemeral",
            "BP3 stays on the last message"
        );
    }

    request.messages = messages;
    let (body, _) = super::anthropic_body(&request, &crate::Reasoning::None, false, false, false);
    let body = serde_json::to_value(body).unwrap();
    assert_eq!(
        cache_breakpoints(&body),
        0,
        "include_cache=false sends no breakpoint"
    );
}

#[test]
fn a_message_without_cacheable_blocks_is_skipped_for_the_breakpoint() {
    let mut messages = vec![
        serde_json::json!({
            "role": "user",
            "content": [{"type": "text", "text": "hello"}],
        }),
        serde_json::json!({
            "role": "assistant",
            "content": [
                {"type": "thinking", "thinking": "hmm"},
                {"type": "redacted_thinking", "data": "opaque"},
                {"type": "text", "text": ""},
            ],
        }),
    ];
    super::attach_message_cache_control(&mut messages);

    assert_eq!(
        messages[0]["content"][0]["cache_control"]["type"], "ephemeral",
        "the breakpoint falls back to the earlier user message: {messages:?}"
    );
    assert!(
        messages[1]["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|block| block.get("cache_control").is_none()),
        "a thinking-only message carries no breakpoint: {messages:?}"
    );

    // A string content becomes the one-block array a breakpoint needs.
    let mut plain = vec![serde_json::json!({"role": "user", "content": "plain text"})];
    super::attach_message_cache_control(&mut plain);
    assert_eq!(plain[0]["content"][0]["type"], "text");
    assert_eq!(plain[0]["content"][0]["text"], "plain text");
    assert_eq!(plain[0]["content"][0]["cache_control"]["type"], "ephemeral");

    // Whitespace-only text is not a cacheable block either.
    let mut blank = vec![
        serde_json::json!({
            "role": "user",
            "content": [{"type": "text", "text": "hello"}],
        }),
        serde_json::json!({
            "role": "assistant",
            "content": [{"type": "text", "text": "  \n "}],
        }),
    ];
    super::attach_message_cache_control(&mut blank);
    assert_eq!(
        blank[0]["content"][0]["cache_control"]["type"], "ephemeral",
        "a whitespace-only text block is skipped: {blank:?}"
    );
    assert!(
        blank[1]["content"][0].get("cache_control").is_none(),
        "a whitespace-only text block carries no breakpoint: {blank:?}"
    );
    let mut blank_plain = vec![serde_json::json!({"role": "user", "content": "   "})];
    super::attach_message_cache_control(&mut blank_plain);
    assert_eq!(blank_plain[0]["content"], "   ");
}

#[test]
fn anthropic_never_caches_a_blank_system() {
    let mut request = cache_breakpoint_request("https://api.anthropic.com/v1");
    request.messages = vec![
        ChatMessage::new(ChatRole::System, "   "),
        ChatMessage::new(ChatRole::System, "\n"),
        ChatMessage::new(ChatRole::User, "second"),
    ];
    let (body, _) = super::anthropic_body(&request, &crate::Reasoning::None, true, false, false);
    let body = serde_json::to_value(body).unwrap();

    assert!(
        body.get("system").is_none(),
        "a blank system is not sent at all: {body}"
    );
    assert_eq!(
        cache_breakpoints(&body),
        1,
        "only the message breakpoint remains: {body}"
    );
    assert_eq!(
        body["messages"][0]["content"][0]["cache_control"]["type"], "ephemeral",
        "the message breakpoint still reaches the text block: {body}"
    );
}

#[test]
fn anthropic_sends_tool_choice_none_only_when_a_private_call_disables_tools() {
    let mut request = cache_breakpoint_request("https://api.anthropic.com/v1");
    request.disable_tools = true;
    let (body, _) = super::anthropic_body(&request, &crate::Reasoning::None, true, true, false);
    let body = serde_json::to_value(body).unwrap();
    assert_eq!(body["tool_choice"]["type"], "none");
    assert_eq!(
        body["tools"][0]["name"], "read_file",
        "the tool table stays in the request for the cached prefix"
    );

    request.disable_tools = false;
    let (body, _) = super::anthropic_body(&request, &crate::Reasoning::None, true, true, false);
    let body = serde_json::to_value(body).unwrap();
    assert!(
        body.get("tool_choice").is_none(),
        "an ordinary call leaves the Model free to call tools: {body}"
    );

    // A refused private call sends no tools at all, so nothing can be called.
    request.disable_tools = true;
    let (body, _) = super::anthropic_body(&request, &crate::Reasoning::None, true, false, false);
    let body = serde_json::to_value(body).unwrap();
    assert!(body.get("tools").is_none(), "{body}");
    assert!(body.get("tool_choice").is_none(), "{body}");
}

#[tokio::test]
async fn a_cache_control_rejection_is_retried_once_without_it() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let recorded = recorder();
    let requests = Arc::clone(&recorded);
    let ok = single_text_sse("done");
    let app = Router::new().route(
        "/v1/messages",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let requests = Arc::clone(&requests);
            let ok = ok.clone();
            async move {
                record(&requests, &body);
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({"type": "error", "error": {
                            "type": "invalid_request_error",
                            "message": "messages.0.content.0.cache_control: Extra inputs are not permitted",
                        }})),
                    )
                        .into_response()
                } else {
                    event_stream(ok)
                }
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client.chat(cache_breakpoint_request(&base)).await.unwrap();
    assert_eq!(reply.text, "done");
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "one retry, no more");

    let bodies = bodies(&recorded);
    assert_eq!(cache_breakpoints(&bodies[0]), 3);
    assert_eq!(bodies[1]["system"], "be brief\n\nand kind");
    assert_eq!(
        cache_breakpoints(&bodies[1]),
        0,
        "the retry sends no cache marker at all: {}",
        bodies[1]
    );
    task.abort();
}

#[tokio::test]
async fn a_rejected_system_array_is_retried_once_as_plain_text() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let recorded = recorder();
    let requests = Arc::clone(&recorded);
    let ok = single_text_sse("done");
    let app = Router::new().route(
        "/v1/messages",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let requests = Arc::clone(&requests);
            let ok = ok.clone();
            async move {
                record(&requests, &body);
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({"type": "error", "error": {
                            "type": "invalid_request_error",
                            "param": "system",
                            "message": "system: system must be a string",
                        }})),
                    )
                        .into_response()
                } else {
                    event_stream(ok)
                }
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client.chat(cache_breakpoint_request(&base)).await.unwrap();
    assert_eq!(reply.text, "done");
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "one retry, no more");

    let bodies = bodies(&recorded);
    assert!(
        bodies[0]["system"].is_array(),
        "the first request sends the cached block form: {}",
        bodies[0]
    );
    assert_eq!(
        bodies[1]["system"], "be brief\n\nand kind",
        "the retry sends a plain string system"
    );
    assert_eq!(
        cache_breakpoints(&bodies[1]),
        0,
        "dropping the system cache form drops the message marker too: {}",
        bodies[1]
    );
    task.abort();
}

#[tokio::test]
async fn a_system_rejection_without_a_system_is_not_retried() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let app = Router::new().route(
        "/v1/messages",
        post(move || {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::BAD_REQUEST,
                    axum::Json(json!({"type": "error", "error": {
                        "type": "invalid_request_error",
                        "param": "system",
                        "message": "system: system must be a string",
                    }})),
                )
                    .into_response()
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut request = cache_breakpoint_request(&base);
    request.messages = vec![
        ChatMessage::new(ChatRole::System, "   "),
        ChatMessage::new(ChatRole::User, "second"),
    ];

    let error = client.chat(request).await.unwrap_err();
    assert!(
        matches!(error, ModelError::Request { status: 400, .. }),
        "{error:?}"
    );
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "a blank system is never the field this request sent"
    );
    task.abort();
}

#[tokio::test]
async fn a_message_only_system_type_error_is_retried_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let recorded = recorder();
    let requests = Arc::clone(&recorded);
    let ok = single_text_sse("done");
    let app = Router::new().route(
        "/v1/messages",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let requests = Arc::clone(&requests);
            let ok = ok.clone();
            async move {
                record(&requests, &body);
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({"type": "error", "error": {
                            "type": "invalid_request_error",
                            "message": "system must be a string",
                        }})),
                    )
                        .into_response()
                } else {
                    event_stream(ok)
                }
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client.chat(cache_breakpoint_request(&base)).await.unwrap();
    assert_eq!(reply.text, "done");
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "one retry, no more");

    let bodies = bodies(&recorded);
    assert!(
        bodies[0]["system"].is_array(),
        "the first request sends the cached block form: {}",
        bodies[0]
    );
    assert_eq!(bodies[1]["system"], "be brief\n\nand kind");
    assert_eq!(cache_breakpoints(&bodies[1]), 0);
    task.abort();
}

#[tokio::test]
async fn a_message_that_merely_contains_system_does_not_downgrade() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let app = Router::new().route(
        "/v1/messages",
        post(move || {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::BAD_REQUEST,
                    axum::Json(json!({"type": "error", "error": {
                        "type": "invalid_request_error",
                        "message": "Unsupported parameter: system_prompt",
                    }})),
                )
                    .into_response()
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client
        .chat(cache_breakpoint_request(&base))
        .await
        .unwrap_err();
    assert!(
        matches!(error, ModelError::Request { status: 400, .. }),
        "{error:?}"
    );
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "another field whose name contains `system` keeps the cache form"
    );
    task.abort();
}

#[tokio::test]
async fn a_tool_choice_rejection_retries_without_tools() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let recorded = recorder();
    let requests = Arc::clone(&recorded);
    let ok = single_text_sse("done");
    let app = Router::new().route(
        "/v1/messages",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let requests = Arc::clone(&requests);
            let ok = ok.clone();
            async move {
                record(&requests, &body);
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({"type": "error", "error": {
                            "type": "invalid_request_error",
                            "param": "tool_choice",
                            "message": "tool_choice: Unsupported parameter",
                        }})),
                    )
                        .into_response()
                } else {
                    event_stream(ok)
                }
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut request = cache_breakpoint_request(&base);
    request.disable_tools = true;

    let reply = client.chat(request).await.unwrap();
    assert_eq!(reply.text, "done");
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "one retry, no more");

    let bodies = bodies(&recorded);
    assert_eq!(bodies[0]["tool_choice"]["type"], "none");
    assert_eq!(bodies[0]["tools"][0]["name"], "read_file");
    assert!(
        bodies[1].get("tool_choice").is_none() && bodies[1].get("tools").is_none(),
        "the retry sends no tools the Model could call: {}",
        bodies[1]
    );
    assert_eq!(
        bodies[1]["system"][0]["cache_control"]["type"], "ephemeral",
        "dropping the tool choice keeps the cache form"
    );
    task.abort();
}

#[tokio::test]
async fn a_tool_choice_rejection_keeps_the_tools_a_tool_round_needs() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let recorded = recorder();
    let requests = Arc::clone(&recorded);
    let ok = single_text_sse("done");
    let app = Router::new().route(
        "/v1/messages",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let requests = Arc::clone(&requests);
            let ok = ok.clone();
            async move {
                record(&requests, &body);
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({"type": "error", "error": {
                            "type": "invalid_request_error",
                            "param": "tool_choice",
                            "message": "tool_choice: Unsupported parameter",
                        }})),
                    )
                        .into_response()
                } else {
                    event_stream(ok)
                }
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut request = cache_breakpoint_request(&base);
    request.disable_tools = true;
    // A mid-run summary replays a tool round: Anthropic refuses a `tool_use`
    // block or a `tool_result` beside an empty tool table.
    request.messages = vec![
        ChatMessage::new(ChatRole::User, "go"),
        ChatMessage::assistant_calls(
            None,
            vec![ChatToolCall {
                id: "toolu_1".to_owned(),
                name: "read_file".to_owned(),
                arguments: "{}".to_owned(),
            }],
        ),
        ChatMessage::tool_result("toolu_1", "ok"),
        ChatMessage::new(ChatRole::User, "summarize"),
    ];

    let reply = client.chat(request).await.unwrap();

    assert_eq!(reply.text, "done");
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "one retry, no more");
    let bodies = bodies(&recorded);
    assert_eq!(bodies[0]["tool_choice"]["type"], "none");
    assert!(
        bodies[1].get("tool_choice").is_none(),
        "only the refused control goes: {}",
        bodies[1]
    );
    assert_eq!(
        bodies[1]["tools"][0]["name"], "read_file",
        "the tool round's Messages keep their tool table"
    );
    assert_eq!(
        bodies[1]["messages"][1]["content"][0]["type"], "tool_use",
        "the replayed tool round stays in the retry"
    );
    task.abort();
}

#[tokio::test]
async fn a_422_tool_choice_refusal_retries_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    // A compatible gateway behind the Messages protocol answers 422 with
    // its own wording for a control it does not accept.
    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let recorded = recorder();
    let requests = Arc::clone(&recorded);
    let ok = single_text_sse("done");
    let app = Router::new().route(
        "/v1/messages",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let requests = Arc::clone(&requests);
            let ok = ok.clone();
            async move {
                record(&requests, &body);
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        axum::Json(json!({"error": {
                            "code": "InvalidParameter",
                            "message": "tool_choice only 'auto' is supported",
                        }})),
                    )
                        .into_response()
                } else {
                    event_stream(ok)
                }
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut request = cache_breakpoint_request(&base);
    request.disable_tools = true;

    let reply = client.chat(request).await.unwrap();

    assert_eq!(reply.text, "done");
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "one retry, no more");
    let bodies = bodies(&recorded);
    assert_eq!(bodies[0]["tool_choice"]["type"], "none");
    assert!(
        bodies[1].get("tool_choice").is_none() && bodies[1].get("tools").is_none(),
        "no tool Message rides this retry, so the tools go too: {}",
        bodies[1]
    );
    task.abort();
}

#[tokio::test]
async fn an_unrelated_400_never_disables_cache_control() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let app = Router::new().route(
        "/v1/messages",
        post(move || {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::BAD_REQUEST,
                    axum::Json(json!({"type": "error", "error": {
                        "type": "invalid_request_error",
                        "message": "max_tokens: value must be greater than 0",
                    }})),
                )
                    .into_response()
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client
        .chat(cache_breakpoint_request(&base))
        .await
        .unwrap_err();
    assert!(
        matches!(error, ModelError::Request { status: 400, .. }),
        "{error:?}"
    );
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "a rejected request is not retried for an unrelated reason"
    );
    task.abort();
}

#[tokio::test]
async fn anthropic_unstated_max_output_uses_modern_default_and_reserves_reply_headroom() {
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
                        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                    ),
                    (
                        "content_block_delta",
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "ok"}}),
                    ),
                    (
                        "content_block_stop",
                        json!({"type": "content_block_stop", "index": 0}),
                    ),
                    (
                        "message_delta",
                        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}),
                    ),
                    ("message_stop", json!({"type": "message_stop"})),
                ]))
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let mut req = anthropic_request(&base);
    req.max_output = None;
    req.thinking = Some(ThinkingLevel::Max);
    req.thinking_map = None;
    let reply = client.chat(req).await.unwrap();
    assert_eq!(reply.text, "ok");

    let sent = bodies(&recorded);
    assert_eq!(sent[0]["max_tokens"].as_u64(), Some(16_384));
    assert_eq!(
        sent[0]["thinking"]["budget_tokens"].as_u64(),
        Some(12_288),
        "Max thinking leaves a 4096-token reserve for tool calls and reply text"
    );
    task.abort();
}

#[tokio::test]
async fn a_sink_hears_the_text_deltas_and_nothing_else() {
    let stream = named_sse(&[
        (
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_1", "type": "message", "role": "assistant", "content": [], "model": "test-model", "usage": {"input_tokens": 1, "output_tokens": 1}}}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "quiet"}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig"}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Hel"}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "lo"}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 1}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {}}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{}"}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 2}),
        ),
        ("message_stop", json!({"type": "message_stop"})),
    ]);
    let app = Router::new().route(
        "/v1/messages",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&heard);
    let mut req = anthropic_request(&base);
    req.on_text_delta = Some(Arc::new(move |delta| {
        sink.lock().unwrap().push(delta.to_owned())
    }));

    let reply = client.chat(req).await.unwrap();

    assert_eq!(reply.text, "Hello");
    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(
        *heard.lock().unwrap(),
        ["Hel", "lo"],
        "empty, thinking, signature, and tool input deltas are not text"
    );
    task.abort();
}

#[tokio::test]
async fn anthropic_typed_stream_ignores_unknown_events_and_dispatches_by_sse_name() {
    // A payload without a JSON `type` still dispatches by its SSE event name,
    // an unknown event with unexpected field shapes is ignored, and a null
    // delta carries no content.
    let body = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":2}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: ping\ndata: {\"type\":\"ping\",\"index\":\"not-a-number\",\"delta\":{\"unexpected\":true}}\n\n",
        "event: content_block_delta\ndata: {\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":null}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    let app = sse_reply(
        Router::new(),
        ProviderProtocol::AnthropicMessages,
        body.to_owned(),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client.chat(anthropic_request(&base)).await.unwrap();

    assert_eq!(reply.text, "Hi");
    assert_eq!(reply.usage.uncached_input, 2);
    assert_eq!(reply.usage.output, 1);
    task.abort();
}

#[tokio::test]
async fn anthropic_proxy_opaque_400_strips_native_and_caches_only_on_success() {
    use axum::{Json, body::Bytes, http::StatusCode, response::IntoResponse};
    use neha::model::NativeWebSearchSpec;
    use serde_json::Value;

    let recorded = recorder();
    let seen = Arc::clone(&recorded);
    let ok_stream = named_sse(&[
        (
            "message_start",
            json!({"type": "message_start", "message": {"usage": {"input_tokens": 2}}}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Fallback"}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        (
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}),
        ),
        ("message_stop", json!({"type": "message_stop"})),
    ]);
    let app = Router::new().route(
        "/v1/messages",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let ok_stream = ok_stream.clone();
            async move {
                let parsed: Value = serde_json::from_slice(&body).unwrap();
                record(&seen, &body);
                let has_native = parsed["tools"].as_array().is_some_and(|tools| {
                    tools
                        .iter()
                        .any(|tool| tool["type"] == "web_search_20250305")
                });
                if has_native {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": {"type": "invalid_request_error", "message": "unsupported request"}})),
                    )
                        .into_response();
                }
                event_stream(ok_stream)
            }
        }),
    );
    let (base, task) = provider(app).await;
    let _guard = crate::web::allow_loopback_native_for_test(&base);
    let client = ModelClient::fast_retry().unwrap();

    let mut req = anthropic_request(&base);
    req.provider = "anthropic-proxy-opaque";
    req.vendor = Some("anthropic");
    req.model = "claude-sonnet-4";
    req.native_web_search = Some(NativeWebSearchSpec {
        enable_search: true,
        enable_fetch: false,
        max_uses: 6,
    });
    let reply = client.chat(req).await.unwrap();
    assert_eq!(reply.text, "Fallback");
    assert_eq!(bodies(&recorded).len(), 2);
    assert!(client.native_search_is_blocked("anthropic-proxy-opaque", &base, "claude-sonnet-4"));
    task.abort();

    // Unrelated opaque 400 (fails even after stripping native tools) must not
    // poison the refusal cache.
    let app_fail = Router::new().route(
        "/v1/messages",
        post(|| async move {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": {"type": "invalid_request_error", "message": "model unavailable"}})),
            )
                .into_response()
        }),
    );
    let (base_fail, task_fail) = provider(app_fail).await;
    let _guard_fail = crate::web::allow_loopback_native_for_test(&base_fail);
    let mut fail_req = anthropic_request(&base_fail);
    fail_req.provider = "anthropic-proxy-opaque-fail";
    fail_req.vendor = Some("anthropic");
    fail_req.model = "claude-sonnet-4";
    fail_req.native_web_search = Some(NativeWebSearchSpec {
        enable_search: true,
        enable_fetch: false,
        max_uses: 6,
    });

    let err = client.chat(fail_req).await.unwrap_err();
    assert!(matches!(err, ModelError::Request { status: 400, .. }));
    assert!(!client.native_search_is_blocked(
        "anthropic-proxy-opaque-fail",
        &base_fail,
        "claude-sonnet-4"
    ));
    task_fail.abort();
}

#[test]
fn multi_step_tool_round_preserves_signed_thinking_blocks_across_earlier_assistant_turns() {
    let step1_cont = neha::Continuation {
        protocol: "anthropic_messages".to_owned(),
        provider: "prov-1".to_owned(),
        model: "claude-sonnet-4".to_owned(),
        state: json!({
            "thinking_budget": 4096,
            "blocks": [
                {"type": "thinking", "thinking": "first step plan", "signature": "sig-1"},
                {"type": "tool_use", "id": "call-1", "name": "shell", "input": {"command": "ls"}}
            ]
        }),
    };
    let step2_cont = neha::Continuation {
        protocol: "anthropic_messages".to_owned(),
        provider: "prov-1".to_owned(),
        model: "claude-sonnet-4".to_owned(),
        state: json!({
            "thinking_budget": 4096,
            "blocks": [
                {"type": "thinking", "thinking": "second step plan", "signature": "sig-2"},
                {"type": "tool_use", "id": "call-2", "name": "shell", "input": {"command": "pwd"}}
            ]
        }),
    };
    let mut request = anthropic_request("https://api.anthropic.com/v1");
    request.provider = "prov-1";
    request.model = "claude-sonnet-4";
    request.max_output = Some(16_384);
    request.continuation = Some(step2_cont.clone());
    request.messages = vec![
        ChatMessage::new(ChatRole::System, "be brief"),
        ChatMessage::new(ChatRole::User, "inspect workspace"),
        ChatMessage::assistant_calls(
            None,
            vec![ChatToolCall {
                id: "call-1".to_owned(),
                name: "shell".to_owned(),
                arguments: r#"{"command":"ls"}"#.to_owned(),
            }],
        )
        .with_continuation(Some(step1_cont)),
        ChatMessage::tool_result("call-1", "Cargo.toml"),
        ChatMessage::assistant_calls(
            None,
            vec![ChatToolCall {
                id: "call-2".to_owned(),
                name: "shell".to_owned(),
                arguments: r#"{"command":"pwd"}"#.to_owned(),
            }],
        )
        .with_continuation(Some(step2_cont)),
        ChatMessage::tool_result("call-2", "/workspace"),
    ];

    let (body, budget) = super::anthropic_body(
        &request,
        &crate::Reasoning::Budget(4096),
        true,
        false,
        false,
    );
    assert_eq!(budget, Some(4096));
    let wire = serde_json::to_value(&body).unwrap();
    let messages = wire["messages"].as_array().unwrap();
    // Both step 1 (index 1) and step 2 (index 3) retain their signed thinking
    // blocks so the prefix remains append-only across multi-step tool rounds.
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[1]["content"][0]["type"], "thinking");
    assert_eq!(messages[1]["content"][0]["signature"], "sig-1");
    assert_eq!(messages[3]["role"], "assistant");
    assert_eq!(messages[3]["content"][0]["type"], "thinking");
    assert_eq!(messages[3]["content"][0]["signature"], "sig-2");

    // Switching to another model drops provider/model-mismatched continuations
    // cleanly without emitting orphaned thinking blocks.
    request.model = "claude-opus-4";
    let (switched, switched_budget) = super::anthropic_body(
        &request,
        &crate::Reasoning::Budget(4096),
        true,
        false,
        false,
    );
    assert_eq!(switched_budget, None);
    let switched_wire = serde_json::to_value(&switched).unwrap();
    let switched_msgs = switched_wire["messages"].as_array().unwrap();
    assert_eq!(switched_msgs[1]["content"][0]["type"], "tool_use");
    assert_eq!(switched_msgs[3]["content"][0]["type"], "tool_use");
}

#[test]
fn retained_blocks_reject_disabled_thinking_bad_budgets_unsigned_thinking_and_empty_blocks() {
    let make_req = |earlier_state: serde_json::Value, latest_cont: Option<neha::Continuation>| {
        let mut request = anthropic_request("https://api.anthropic.com/v1");
        request.provider = "prov-1";
        request.model = "claude-sonnet-4";
        request.max_output = Some(16_384);
        request.continuation = latest_cont.clone();
        request.messages = vec![
            ChatMessage::new(ChatRole::System, "be brief"),
            ChatMessage::new(ChatRole::User, "inspect workspace"),
            ChatMessage::assistant_calls(
                None,
                vec![ChatToolCall {
                    id: "call-1".to_owned(),
                    name: "shell".to_owned(),
                    arguments: r#"{"command":"ls"}"#.to_owned(),
                }],
            )
            .with_continuation(Some(neha::Continuation {
                protocol: "anthropic_messages".to_owned(),
                provider: "prov-1".to_owned(),
                model: "claude-sonnet-4".to_owned(),
                state: earlier_state,
            })),
            ChatMessage::tool_result("call-1", "Cargo.toml"),
            ChatMessage::assistant_calls(
                None,
                vec![ChatToolCall {
                    id: "call-2".to_owned(),
                    name: "shell".to_owned(),
                    arguments: r#"{"command":"pwd"}"#.to_owned(),
                }],
            )
            .with_continuation(latest_cont),
            ChatMessage::tool_result("call-2", "/workspace"),
        ];
        request
    };
    let valid_latest = Some(neha::Continuation {
        protocol: "anthropic_messages".to_owned(),
        provider: "prov-1".to_owned(),
        model: "claude-sonnet-4".to_owned(),
        state: json!({
            "thinking_budget": 4096,
            "blocks": [
                {"type": "thinking", "thinking": "step 2", "signature": "sig-2"},
                {"type": "tool_use", "id": "call-2", "name": "shell", "input": {"command": "pwd"}}
            ]
        }),
    });

    // 1. Thinking disabled (`latest_cont == None` -> `thinking_budget == None`):
    // earlier signed thinking must not be emitted.
    let disabled_req = make_req(
        json!({
            "thinking_budget": 4096,
            "blocks": [
                {"type": "thinking", "thinking": "step 1", "signature": "sig-1"},
                {"type": "tool_use", "id": "call-1", "name": "shell", "input": {"command": "ls"}}
            ]
        }),
        None,
    );
    let (body, budget) =
        super::anthropic_body(&disabled_req, &crate::Reasoning::None, true, false, false);
    assert_eq!(budget, None);
    let wire = serde_json::to_value(&body).unwrap();
    assert_eq!(wire["messages"][1]["content"][0]["type"], "tool_use");

    // 2. Mismatched budget, missing budget, unsigned thinking, empty redacted
    // thinking, and empty `blocks: []` all fall back cleanly to synthesized
    // `tool_use` blocks without dropping the assistant message.
    for (label, bad_state) in [
        (
            "mismatched budget",
            json!({
                "thinking_budget": 2048,
                "blocks": [
                    {"type": "thinking", "thinking": "step 1", "signature": "sig-1"},
                    {"type": "tool_use", "id": "call-1", "name": "shell", "input": {"command": "ls"}}
                ]
            }),
        ),
        (
            "missing stored budget",
            json!({
                "blocks": [
                    {"type": "thinking", "thinking": "step 1", "signature": "sig-1"},
                    {"type": "tool_use", "id": "call-1", "name": "shell", "input": {"command": "ls"}}
                ]
            }),
        ),
        (
            "unsigned thinking block",
            json!({
                "thinking_budget": 4096,
                "blocks": [
                    {"type": "thinking", "thinking": "unsigned"},
                    {"type": "tool_use", "id": "call-1", "name": "shell", "input": {"command": "ls"}}
                ]
            }),
        ),
        (
            "empty redacted_thinking data",
            json!({
                "thinking_budget": 4096,
                "blocks": [
                    {"type": "redacted_thinking", "data": ""},
                    {"type": "tool_use", "id": "call-1", "name": "shell", "input": {"command": "ls"}}
                ]
            }),
        ),
        (
            "empty blocks array",
            json!({"thinking_budget": 4096, "blocks": []}),
        ),
    ] {
        let req = make_req(bad_state, valid_latest.clone());
        let (body, budget) =
            super::anthropic_body(&req, &crate::Reasoning::Budget(4096), true, false, false);
        assert_eq!(budget, Some(4096), "{label}");
        let wire = serde_json::to_value(&body).unwrap();
        let msgs = wire["messages"].as_array().unwrap();
        assert_eq!(
            msgs[1]["role"], "assistant",
            "{label}: assistant turn must not be dropped"
        );
        assert_eq!(msgs[1]["content"][0]["type"], "tool_use", "{label}");
        assert_eq!(msgs[1]["content"][0]["id"], "call-1", "{label}");
    }
}

#[test]
fn anthropic_body_merges_consecutive_assistant_turns_and_guards_leading_assistant() {
    let mut req = anthropic_request("http://localhost");
    req.thinking = None;
    req.tools.clear();
    req.messages = vec![
        ChatMessage::new(ChatRole::Assistant, "first"),
        ChatMessage::new(ChatRole::Assistant, "second"),
        ChatMessage::new(ChatRole::User, "follow up"),
    ];
    let (body, _) = super::anthropic_body(&req, &crate::Reasoning::None, true, false, false);
    let wire = serde_json::to_value(&body).unwrap();
    let msgs = wire["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[0]["role"], "user");
    assert_eq!(msgs[1]["role"], "assistant");
    let assistant_blocks = msgs[1]["content"].as_array().unwrap();
    assert_eq!(assistant_blocks.len(), 2);
    assert_eq!(assistant_blocks[0]["text"], "first");
    assert_eq!(assistant_blocks[1]["text"], "second");
    assert_eq!(msgs[2]["role"], "user");

    // When a second consecutive assistant turn carries signed thinking blocks,
    // keep it intact at index 0 behind a synthetic User separator rather than
    // concatenating after earlier text blocks (which Anthropic rejects with 400).
    let mut thinking_req = anthropic_request("https://api.anthropic.com/v1");
    thinking_req.provider = "prov-1";
    thinking_req.model = "claude-sonnet-4";
    thinking_req.max_output = Some(16_384);
    let signed_cont = neha::Continuation {
        protocol: "anthropic_messages".to_owned(),
        provider: "prov-1".to_owned(),
        model: "claude-sonnet-4".to_owned(),
        state: json!({
            "thinking_budget": 1024,
            "blocks": [
                {"type": "thinking", "thinking": "step 1", "signature": "sig-1"},
                {"type": "tool_use", "id": "call-1", "name": "read_file", "input": {}}
            ]
        }),
    };
    thinking_req.continuation = Some(signed_cont.clone());
    thinking_req.messages = vec![
        ChatMessage::new(ChatRole::User, "start"),
        ChatMessage::new(ChatRole::Assistant, "plain prior"),
        ChatMessage::assistant_calls(
            None,
            vec![ChatToolCall {
                id: "call-1".to_owned(),
                name: "read_file".to_owned(),
                arguments: "{}".to_owned(),
            }],
        )
        .with_continuation(Some(signed_cont)),
        ChatMessage::tool_result("call-1", "ok"),
    ];
    let (body, _) = super::anthropic_body(
        &thinking_req,
        &crate::Reasoning::Budget(1024),
        true,
        false,
        false,
    );
    let wire = serde_json::to_value(&body).unwrap();
    let msgs = wire["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 5);
    assert_eq!(msgs[0]["role"], "user");
    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[2]["role"], "user");
    assert_eq!(msgs[3]["role"], "assistant");
    assert_eq!(msgs[3]["content"][0]["type"], "thinking");
    assert_eq!(msgs[4]["role"], "user");
}
