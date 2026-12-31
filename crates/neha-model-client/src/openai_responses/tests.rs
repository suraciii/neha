use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::OriginalUri;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use serde_json::json;

use super::image_data_url;
use crate::test_support::{ScriptedModelServer, ScriptedReply, responses_text_sse};
use crate::{
    ChatMessage, ChatRequest, ChatRole, ChatTool, ChatToolCall, ModelClient, ModelError,
    ProviderProtocol, ThinkingLevel, Usage, bodies, event_stream, provider, record, recorder,
    request, screenshot_call, screenshot_result, sse, sse_reply, tool_image, two_images, wire,
};

fn request_error(body: &serde_json::Value) -> ModelError {
    let body = body.to_string();
    ModelError::Request {
        status: 400,
        detail: body.clone(),
        body,
    }
}

fn responses_request(base_url: &str) -> ChatRequest<'static> {
    let mut request = request(base_url, "sk-test");
    request.protocol = ProviderProtocol::OpenAiResponses;
    request.thinking = Some(ThinkingLevel::High);
    request.max_output = Some(256);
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

#[test]
fn summary_rejection_reads_only_protocol_error_fields() {
    let unrelated = request_error(&json!({
        "error": {"message": "invalid request"},
        "metadata": {"detail": "summary unsupported"},
    }));
    assert!(!super::rejects_reasoning_summary(&unrelated));

    let rejected_param = request_error(&json!({"error": {
        "message": "Unsupported parameter",
        "param": "reasoning.summary",
    }}));
    assert!(super::rejects_reasoning_summary(&rejected_param));

    let coded_param = request_error(&json!({"error": {
        "code": "unknown_parameter",
        "param": "reasoning.summary",
    }}));
    assert!(super::rejects_reasoning_summary(&coded_param));

    let sibling_param = request_error(&json!({"error": {
        "code": "unknown_parameter",
        "param": "reasoning.summary_format",
    }}));
    assert!(
        !super::rejects_reasoning_summary(&sibling_param),
        "a different reasoning option is not the summary field"
    );

    let prose_parent_and_child = request_error(&json!({"error": {
        "code": "unknown_parameter",
        "message": "Unknown field 'summary' in reasoning",
    }}));
    assert!(super::rejects_reasoning_summary(&prose_parent_and_child));

    let unrelated_param = request_error(&json!({"error": {
        "message": "Unsupported parameter: reasoning.summary",
        "param": "input",
        "code": "unknown_parameter",
    }}));
    assert!(!super::rejects_reasoning_summary(&unrelated_param));
}

#[tokio::test]
async fn a_missing_param_error_naming_a_sibling_is_not_retried() {
    let server = ScriptedModelServer::start(vec![ScriptedReply::json(
        StatusCode::BAD_REQUEST,
        json!({"error": {"message": "Unknown parameter: reasoning.summary_format"}}),
    )])
    .await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client
        .chat(responses_request(server.base_url()))
        .await
        .unwrap_err();

    assert!(matches!(error, ModelError::Request { .. }), "{error:?}");
    assert_eq!(server.request_count(), 1);
}

#[tokio::test]
async fn a_missing_param_message_naming_the_summary_child_retries_once() {
    let server = ScriptedModelServer::start(vec![
        ScriptedReply::json(
            StatusCode::BAD_REQUEST,
            json!({"error": {"message": "Unknown field 'summary' in reasoning"}}),
        ),
        ScriptedReply::sse(responses_text_sse("after fallback")),
    ])
    .await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client
        .chat(responses_request(server.base_url()))
        .await
        .unwrap();

    assert_eq!(reply.text, "after fallback");
    assert_eq!(server.request_count(), 2);
    let bodies = server.bodies();
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["reasoning"]["summary"], "auto");
    assert!(bodies[1]["reasoning"].get("summary").is_none());
}

#[tokio::test]
async fn an_unrelated_responses_400_is_not_retried_without_summary() {
    let server = ScriptedModelServer::start(vec![ScriptedReply::json(
        StatusCode::BAD_REQUEST,
        json!({"error": {
            "message": "Unsupported parameter: reasoning.summary",
            "param": "input",
            "code": "unknown_parameter",
        }}),
    )])
    .await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client
        .chat(responses_request(server.base_url()))
        .await
        .unwrap_err();

    assert!(matches!(error, ModelError::Request { .. }), "{error:?}");
    assert_eq!(server.request_count(), 1);
    let bodies = server.bodies();
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["reasoning"]["summary"], "auto");
}

#[tokio::test]
async fn two_responses_400s_make_only_one_summary_fallback_request() {
    let server = ScriptedModelServer::start(vec![
        ScriptedReply::json(
            StatusCode::BAD_REQUEST,
            json!({"error": {"code": "unknown_parameter", "param": "reasoning.summary"}}),
        ),
        ScriptedReply::json(
            StatusCode::BAD_REQUEST,
            json!({"error": {"code": "invalid_request_error", "message": "still invalid"}}),
        ),
    ])
    .await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client
        .chat(responses_request(server.base_url()))
        .await
        .unwrap_err();

    assert!(matches!(error, ModelError::Request { .. }), "{error:?}");
    assert_eq!(server.request_count(), 2);
    let bodies = server.bodies();
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["reasoning"]["summary"], "auto");
    assert!(bodies[1]["reasoning"].get("summary").is_none());
    assert_eq!(bodies[1]["reasoning"]["effort"], "high");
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

            web_search_requests: 0,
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
            "item": {"type": "reasoning", "id": "rs_1", "summary": [
                {"type": "summary_text", "text": "First "},
                {"type": "summary_text", "text": "second"},
            ]},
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
                    {"type": "reasoning", "id": "rs_1", "summary": [
                        {"type": "summary_text", "text": "First "},
                        {"type": "summary_text", "text": "second"},
                    ]},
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
    let reasoning = reply.reasoning.as_ref().expect("summary is normalized");
    assert_eq!(reasoning.text.as_deref(), Some("First second"));
    assert!(!reasoning.redacted);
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

            web_search_requests: 0,
        }
    );

    let body = bodies(&recorded).pop().unwrap();
    assert_eq!(body["model"], "test-model");
    assert_eq!(body["stream"], true);
    assert_eq!(body["max_output_tokens"].as_u64(), Some(256));
    assert_eq!(body["reasoning"]["effort"], "high");
    assert_eq!(body["reasoning"]["summary"], "auto");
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
    assert_eq!(body["tools"][0]["strict"], false);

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
async fn responses_retries_once_without_summary_when_the_endpoint_rejects_it() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let recorded = recorder();
    let requests = Arc::clone(&recorded);
    let stream = sse(&[
        json!({"type": "response.output_text.delta", "delta": "done"}),
        json!({
            "type": "response.completed",
            "response": {
                "status": "completed",
                "output": [{"type": "reasoning", "id": "rs_1", "summary": [
                    {"type": "summary_text", "text": "after fallback"},
                ]}],
                "usage": {"input_tokens": 1, "output_tokens": 1,
                    "output_tokens_details": {"reasoning_tokens": 1}},
            },
        }),
    ]);
    let app = Router::new().route(
        "/v1/responses",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let requests = Arc::clone(&requests);
            let stream = stream.clone();
            async move {
                record(&requests, &body);
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    return (
                        StatusCode::BAD_REQUEST,
                        json!({"error": {
                            "message": "Unsupported parameter: reasoning.summary",
                            "type": "invalid_request_error",
                            "code": "unsupported_parameter",
                        }})
                        .to_string(),
                    )
                        .into_response();
                }
                event_stream(stream).into_response()
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client.chat(responses_request(&base)).await.unwrap();

    assert_eq!(reply.text, "done");
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(
        reply
            .reasoning
            .and_then(|reasoning| reasoning.text)
            .as_deref(),
        Some("after fallback")
    );
    let bodies = bodies(&recorded);
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["reasoning"]["summary"], "auto");
    assert!(bodies[1]["reasoning"].get("summary").is_none());
    assert_eq!(bodies[1]["reasoning"]["effort"], "high");
    task.abort();
}

#[tokio::test]
async fn responses_marks_reasoning_without_plaintext_as_redacted() {
    let stream = sse(&[
        json!({"type": "response.output_text.delta", "delta": "done"}),
        json!({
            "type": "response.completed",
            "response": {
                "status": "completed",
                "output": [{"type": "reasoning", "id": "rs_1", "summary": []}],
                "usage": {"input_tokens": 1, "output_tokens": 1,
                    "output_tokens_details": {"reasoning_tokens": 7}},
            },
        }),
    ]);
    let app = Router::new().route(
        "/v1/responses",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client.chat(responses_request(&base)).await.unwrap();

    let reasoning = reply.reasoning.expect("hidden reasoning is normalized");
    assert_eq!(reasoning.text, None);
    assert!(reasoning.redacted);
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
async fn a_user_turn_and_a_tool_result_send_every_image_in_order() {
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
    let images = two_images();
    let mut request = responses_request(&base);
    request.messages = vec![
        ChatMessage::new(ChatRole::System, "be brief"),
        ChatMessage::new(ChatRole::User, "look at both").with_images(images.clone()),
        screenshot_call(),
        ChatMessage::tool_result("call_1", "two shots").with_images(images.clone()),
    ];

    client.chat(request).await.unwrap();

    let body = bodies(&recorded).pop().unwrap();
    let user = body["input"][0]["content"]
        .as_array()
        .expect("a user turn with pictures sends content parts");
    assert_eq!(user.len(), 3);
    assert_eq!(user[0]["type"], "input_text");
    assert_eq!(user[0]["text"], "look at both");
    for (part, image) in user[1..].iter().zip(&images) {
        assert_eq!(part["type"], "input_image");
        assert_eq!(part["image_url"], image_data_url(image));
    }

    let output = &body["input"][2];
    assert_eq!(output["type"], "function_call_output");
    assert_eq!(output["call_id"], "call_1");
    let parts = output["output"]
        .as_array()
        .expect("a tool result with pictures sends its output as parts");
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0]["type"], "input_text");
    assert_eq!(parts[0]["text"], "two shots");
    for (part, image) in parts[1..].iter().zip(&images) {
        assert_eq!(part["type"], "input_image");
        assert_eq!(part["image_url"], image_data_url(image));
    }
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

/// A Responses stream that answers one short text reply.
fn text_response_stream() -> String {
    sse(&[
        json!({"type": "response.output_text.delta", "delta": "done"}),
        json!({
            "type": "response.completed",
            "response": {
                "status": "completed",
                "output": [],
                "usage": {"input_tokens": 1, "output_tokens": 1},
            },
        }),
    ])
}

#[tokio::test]
async fn responses_sends_the_prompt_cache_key_and_disables_tools() {
    use axum::body::Bytes;

    let recorded = recorder();
    let seen = Arc::clone(&recorded);
    let stream = text_response_stream();
    let app = Router::new().route(
        "/v1/responses",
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
    let mut request = responses_request(&base);
    request.cache_key = Some("neha:cache".to_owned());
    request.disable_tools = true;

    let reply = client.chat(request).await.unwrap();
    assert_eq!(reply.text, "done");

    let body = bodies(&recorded).pop().unwrap();
    assert_eq!(body["prompt_cache_key"], "neha:cache");
    assert_eq!(body["tool_choice"], "none");
    assert_eq!(
        body["tools"][0]["name"], "read_file",
        "the tools stay in the request for the cached prefix"
    );
    task.abort();
}

#[tokio::test]
async fn a_tool_choice_rejection_keeps_the_tools_a_tool_round_needs() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let recorded = recorder();
    let requests = Arc::clone(&recorded);
    let stream = text_response_stream();
    let app = Router::new().route(
        "/v1/responses",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let requests = Arc::clone(&requests);
            let stream = stream.clone();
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
                    event_stream(stream)
                }
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut request = responses_request(&base);
    request.thinking = None;
    request.disable_tools = true;
    // A mid-run summary replays a tool round: a strict endpoint refuses
    // `function_call` and `function_call_output` items beside an empty table.
    request.messages = vec![
        ChatMessage::new(ChatRole::User, "go"),
        ChatMessage::assistant_calls(
            None,
            vec![ChatToolCall {
                id: "call-1".to_owned(),
                name: "read_file".to_owned(),
                arguments: "{}".to_owned(),
            }],
        ),
        ChatMessage::tool_result("call-1", "ok"),
        ChatMessage::new(ChatRole::User, "summarize"),
    ];

    let reply = client.chat(request).await.unwrap();

    assert_eq!(reply.text, "done");
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        2,
        "a 422 refusal retries once"
    );
    let bodies = bodies(&recorded);
    assert_eq!(bodies[0]["tool_choice"], "none");
    assert!(
        bodies[1].get("tool_choice").is_none(),
        "only the refused control goes: {}",
        bodies[1]
    );
    assert_eq!(
        bodies[1]["tools"][0]["name"], "read_file",
        "the tool round's items keep their tool table"
    );
    assert!(
        bodies[1]["input"].as_array().is_some_and(|items| {
            items
                .iter()
                .any(|item| item["type"] == "function_call_output")
        }),
        "the replayed tool round stays in the retry: {}",
        bodies[1]
    );
    task.abort();
}

#[tokio::test]
async fn a_tool_choice_rejection_without_a_tool_round_drops_the_tools() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let recorded = recorder();
    let requests = Arc::clone(&recorded);
    let stream = text_response_stream();
    let app = Router::new().route(
        "/v1/responses",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let requests = Arc::clone(&requests);
            let stream = stream.clone();
            async move {
                record(&requests, &body);
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({"error": {
                            "message": "Unsupported parameter: tool_choice",
                            "param": "tool_choice",
                            "code": "unknown_parameter",
                        }})),
                    )
                        .into_response()
                } else {
                    event_stream(stream)
                }
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut request = responses_request(&base);
    request.thinking = None;
    request.disable_tools = true;

    let reply = client.chat(request).await.unwrap();

    assert_eq!(reply.text, "done");
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "one retry, no more");
    let bodies = bodies(&recorded);
    assert_eq!(bodies[0]["tool_choice"], "none");
    assert!(
        bodies[1].get("tool_choice").is_none() && bodies[1].get("tools").is_none(),
        "no tool item rides this retry, so the tools go too: {}",
        bodies[1]
    );
    task.abort();
}

#[tokio::test]
async fn responses_retries_once_without_the_prompt_cache_key_when_rejected() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let recorded = recorder();
    let requests = Arc::clone(&recorded);
    let stream = text_response_stream();
    let app = Router::new().route(
        "/v1/responses",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let requests = Arc::clone(&requests);
            let stream = stream.clone();
            async move {
                record(&requests, &body);
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({"error": {
                            "message": "Unsupported parameter: prompt_cache_key",
                            "param": "prompt_cache_key",
                            "code": "unknown_parameter",
                        }})),
                    )
                        .into_response()
                } else {
                    event_stream(stream)
                }
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut request = responses_request(&base);
    request.cache_key = Some("neha:cache".to_owned());

    let reply = client.chat(request).await.unwrap();
    assert_eq!(reply.text, "done");
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "one retry, no more");

    let bodies = bodies(&recorded);
    assert_eq!(bodies[0]["prompt_cache_key"], "neha:cache");
    assert!(
        bodies[1].get("prompt_cache_key").is_none(),
        "the retry drops the refused field: {}",
        bodies[1]
    );
    assert_eq!(
        bodies[1]["reasoning"]["summary"], "auto",
        "an unrelated optional control is kept"
    );
    task.abort();
}

#[tokio::test]
async fn responses_drops_each_refused_optional_field_in_turn() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let recorded = recorder();
    let requests = Arc::clone(&recorded);
    let stream = text_response_stream();
    let app = Router::new().route(
        "/v1/responses",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let requests = Arc::clone(&requests);
            let stream = stream.clone();
            async move {
                record(&requests, &body);
                let attempt = seen.fetch_add(1, Ordering::SeqCst);
                if attempt < 2 {
                    let error = if attempt == 0 {
                        json!({"error": {
                            "message": "Unsupported parameter: prompt_cache_key",
                            "param": "prompt_cache_key",
                            "code": "unknown_parameter",
                        }})
                    } else {
                        json!({"error": {
                            "message": "Unsupported parameter: reasoning.summary",
                            "param": "reasoning.summary",
                            "code": "unknown_parameter",
                        }})
                    };
                    (StatusCode::BAD_REQUEST, axum::Json(error)).into_response()
                } else {
                    event_stream(stream)
                }
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut request = responses_request(&base);
    request.cache_key = Some("neha:cache".to_owned());

    let reply = client.chat(request).await.unwrap();
    assert_eq!(reply.text, "done");
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        3,
        "one retry per refused field, then the answer"
    );

    let bodies = bodies(&recorded);
    assert_eq!(bodies[0]["prompt_cache_key"], "neha:cache");
    assert_eq!(bodies[0]["reasoning"]["summary"], "auto");
    assert!(
        bodies[1].get("prompt_cache_key").is_none(),
        "the first fallback drops only the cache key: {}",
        bodies[1]
    );
    assert_eq!(
        bodies[1]["reasoning"]["summary"], "auto",
        "the first fallback keeps the reasoning summary: {}",
        bodies[1]
    );
    assert!(
        bodies[2].get("prompt_cache_key").is_none(),
        "the second fallback keeps the cache key dropped: {}",
        bodies[2]
    );
    assert!(
        bodies[2]["reasoning"].get("summary").is_none(),
        "the second fallback drops the summary: {}",
        bodies[2]
    );
    assert_eq!(
        bodies[2]["reasoning"]["effort"], "high",
        "the reasoning effort stays"
    );
    task.abort();
}

#[tokio::test]
async fn an_output_limit_keeps_generated_text_and_skips_partial_tool_arguments() {
    let stream = sse(&[
        json!({"type": "response.output_text.delta", "delta": "Partial "}),
        json!({"type": "response.output_text.delta", "delta": "answer"}),
        json!({
            "type": "response.function_call_arguments.delta",
            "item_id": "fc_1",
            "delta": "{\"path\":",
        }),
        json!({
            "type": "response.incomplete",
            "response": {
                "status": "incomplete",
                "incomplete_details": {"reason": "max_output_tokens"},
                "output": [{
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "call_1",
                    "name": "write_file",
                    "arguments": "{\"path\":",
                }],
                "usage": {"input_tokens": 10, "output_tokens": 12},
            },
        }),
    ]);
    let app = Router::new().route(
        "/v1/responses",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client.chat(responses_request(&base)).await;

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
async fn openai_responses_truncation_captures_truncated_tool_name() {
    let stream = sse(&[
        json!({
            "type": "response.function_call_arguments.delta",
            "item_id": "fc_1",
            "delta": "{\"path\":",
        }),
        json!({
            "type": "response.incomplete",
            "response": {
                "status": "incomplete",
                "incomplete_details": {"reason": "max_output_tokens"},
                "output": [{
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "call_1",
                    "name": "write_file",
                    "arguments": "{\"path\":",
                }],
                "usage": {"input_tokens": 10, "output_tokens": 3},
            },
        }),
    ]);
    let app = Router::new().route(
        "/v1/responses",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client.chat(responses_request(&base)).await;

    match error {
        Err(ModelError::Truncated {
            partial_text,
            truncated_tool_call,
            truncated_tool_name,
            ..
        }) => {
            assert_eq!(partial_text, None);
            assert!(truncated_tool_call);
            assert_eq!(truncated_tool_name.as_deref(), Some("write_file"));
        }
        other => panic!("expected a truncated stream, got {other:?}"),
    }
    task.abort();
}

#[tokio::test]
async fn an_output_limit_with_only_partial_tool_arguments_keeps_no_text() {
    let stream = sse(&[
        json!({
            "type": "response.function_call_arguments.delta",
            "item_id": "fc_1",
            "delta": "{\"path\":",
        }),
        json!({
            "type": "response.incomplete",
            "response": {
                "status": "incomplete",
                "incomplete_details": {"reason": "max_output_tokens"},
                "usage": {"input_tokens": 10, "output_tokens": 3},
            },
        }),
    ]);
    let app = Router::new().route(
        "/v1/responses",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client.chat(responses_request(&base)).await;

    match error {
        Err(ModelError::Truncated { partial_text, .. }) => {
            assert_eq!(partial_text, None, "a cut tool call is not a partial reply");
        }
        other => panic!("expected a truncated stream, got {other:?}"),
    }
    task.abort();
}

#[tokio::test]
async fn an_output_limit_keeps_plaintext_reasoning_preferring_the_final_output() {
    struct Case {
        name: &'static str,
        /// The reasoning summary deltas the stream showed before the cut.
        deltas: &'static [&'static str],
        /// The final `output`: `None` carries no reasoning item, `Some(&[])`
        /// a reasoning item whose summary the cut left empty.
        output_summary: Option<&'static [&'static str]>,
        reasoning_tokens: u64,
        /// The reasoning the failure keeps.
        expected: Option<&'static str>,
    }
    let summary = |parts: &[&str]| {
        json!({"type": "reasoning", "id": "rs_1", "summary": parts
            .iter()
            .map(|part| json!({"type": "summary_text", "text": part}))
            .collect::<Vec<_>>()})
    };
    let cases = [
        Case {
            name: "the streamed deltas stand in for a summary the cut output omits",
            deltas: &["First ", "second"],
            output_summary: None,
            reasoning_tokens: 0,
            expected: Some("First second"),
        },
        Case {
            name: "the final output's summary wins over the streamed deltas",
            deltas: &["Streamed "],
            output_summary: Some(&["Final ", "summary"]),
            reasoning_tokens: 0,
            expected: Some("Final summary"),
        },
        Case {
            name: "reasoning the Provider never showed in plain text stays hidden",
            deltas: &[],
            output_summary: Some(&[]),
            reasoning_tokens: 7,
            expected: None,
        },
    ];
    for case in cases {
        let Case {
            name,
            deltas,
            output_summary,
            reasoning_tokens,
            expected,
        } = case;
        let mut events: Vec<serde_json::Value> = deltas
            .iter()
            .map(|delta| json!({"type": "response.reasoning_summary_text.delta", "delta": delta}))
            .collect();
        events.push(json!({
            "type": "response.incomplete",
            "response": {
                "status": "incomplete",
                "incomplete_details": {"reason": "max_output_tokens"},
                "output": output_summary.map_or(json!([]), |parts| json!([summary(parts)])),
                "usage": {"input_tokens": 10, "output_tokens": 12,
                    "output_tokens_details": {"reasoning_tokens": reasoning_tokens}},
            },
        }));
        let server = ScriptedModelServer::start(vec![ScriptedReply::sse(sse(&events))]).await;
        let client = ModelClient::fast_retry().unwrap();

        let error = client.chat(responses_request(server.base_url())).await;

        match error {
            Err(ModelError::Truncated {
                partial_text,
                partial_reasoning,
                ..
            }) => {
                assert_eq!(partial_text, None, "{name}");
                assert_eq!(partial_reasoning.as_deref(), expected, "{name}");
            }
            other => panic!("{name}: expected a truncated stream, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn an_unstated_max_output_is_omitted_from_responses() {
    use axum::body::Bytes;

    let recorded = recorder();
    let seen = Arc::clone(&recorded);
    let stream = sse(&[
        json!({"type": "response.output_text.delta", "delta": "ok"}),
        json!({
            "type": "response.completed",
            "response": {
                "status": "completed",
                "output": [{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "ok"}]}],
                "usage": {"input_tokens": 5, "output_tokens": 2},
            },
        }),
    ]);
    let app = Router::new().route(
        "/v1/responses",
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

    let mut req = responses_request(&base);
    req.max_output = None;
    let reply = client.chat(req).await.unwrap();
    assert_eq!(reply.text, "ok");

    let sent = bodies(&recorded);
    assert!(
        sent[0].get("max_output_tokens").is_none(),
        "an unstated output limit must not send a fabricated max_output_tokens cap: {}",
        sent[0]
    );
    task.abort();
}

#[tokio::test]
async fn a_sink_hears_the_output_text_deltas_and_nothing_else() {
    let stream = sse(&[
        json!({"type": "response.reasoning_summary_text.delta", "delta": "quiet"}),
        json!({"type": "response.output_text.delta", "delta": "Hel"}),
        json!({"type": "response.output_text.delta", "delta": ""}),
        json!({"type": "response.function_call_arguments.delta", "item_id": "fc_1", "delta": "{}"}),
        json!({"type": "response.output_text.delta", "delta": "lo"}),
        json!({
            "type": "response.completed",
            "response": {"status": "completed", "output": [], "usage": {"input_tokens": 1, "output_tokens": 1}},
        }),
    ]);
    let app = Router::new().route(
        "/v1/responses",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&heard);
    let mut req = responses_request(&base);
    req.on_text_delta = Some(Arc::new(move |delta| {
        sink.lock().unwrap().push(delta.to_owned())
    }));

    let reply = client.chat(req).await.unwrap();

    assert_eq!(reply.text, "Hello");
    assert_eq!(
        *heard.lock().unwrap(),
        ["Hel", "lo"],
        "empty, reasoning, and tool argument deltas are not text"
    );
    task.abort();
}
#[tokio::test]
async fn responses_typed_stream_ignores_unknown_events_and_dispatches_by_sse_name() {
    // A payload without a JSON `type` still dispatches by its SSE event name;
    // unknown events, including one whose `delta` is not a string, are ignored.
    let body = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hel\"}\n\n",
        "event: response.output_text.delta\ndata: {\"delta\":\"lo\"}\n\n",
        "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\"}}\n\n",
        "data: {\"type\":\"response.future.event\",\"delta\":{\"unexpected\":true}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":1}}}\n\n",
        "data: [DONE]\n\n",
    );
    let app = sse_reply(
        Router::new(),
        ProviderProtocol::OpenAiResponses,
        body.to_owned(),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client.chat(responses_request(&base)).await.unwrap();

    assert_eq!(reply.text, "Hello");
    assert_eq!(
        reply.usage,
        Usage {
            uncached_input: 3,
            cache_read: 0,
            cache_write: 0,
            output: 1,
            reasoning: 0,
            web_search_requests: 0,
        }
    );
    task.abort();
}

#[test]
fn responses_request_mixes_function_and_native_tools_but_disable_tools_suppresses_native() {
    use neha::model::NativeWebSearchSpec;

    let mut native = responses_request("https://api.openai.com/v1");
    native.vendor = Some("openai");
    native.model = "gpt-5";
    native.native_web_search = Some(NativeWebSearchSpec {
        enable_search: true,
        enable_fetch: false,
        max_uses: 6,
    });
    let body = serde_json::to_value(super::responses_body(
        &native,
        &crate::Reasoning::None,
        true,
        false,
        false,
        true,
        true,
    ))
    .unwrap();
    let tools = body["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0]["type"], "function");
    assert_eq!(tools[1]["type"], "web_search");
    assert_eq!(body["max_tool_calls"], 6);
    assert!(tools[1].get("max_tool_calls").is_none());

    native.disable_tools = true;
    let include_native = crate::web::native_fields_enabled(&native);
    let body = serde_json::to_value(super::responses_body(
        &native,
        &crate::Reasoning::None,
        true,
        false,
        true,
        include_native,
        include_native,
    ))
    .unwrap();
    assert_eq!(body["tools"].as_array().unwrap().len(), 1);
    assert_eq!(body["tools"][0]["type"], "function");
    assert!(
        body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool["type"] != "web_search")
    );
}

#[tokio::test]
async fn an_explicit_reasoning_effort_sends_none_on_openai_responses() {
    let server = ScriptedModelServer::start(vec![
        ScriptedReply::sse(responses_text_sse("ok-none")),
        ScriptedReply::sse(responses_text_sse("ok-low")),
        ScriptedReply::sse(responses_text_sse("ok-mapped-none")),
        ScriptedReply::sse(responses_text_sse("ok-high")),
    ])
    .await;
    let client = ModelClient::fast_retry().unwrap();

    // 1. Explicit "none" omits reasoning.summary.
    let mut request = responses_request(server.base_url());
    request.thinking = None;
    request.thinking_map = None;
    request.explicit_reasoning_effort = Some("none");
    request.max_output = Some(512);
    let reply = client.chat(request).await.unwrap();
    assert_eq!(reply.text, "ok-none");

    // 2. Explicit "low" (such as Auto review) also omits reasoning.summary.
    let mut explicit_low = responses_request(server.base_url());
    explicit_low.thinking = None;
    explicit_low.thinking_map = None;
    explicit_low.explicit_reasoning_effort = Some("low");
    let reply = client.chat(explicit_low).await.unwrap();
    assert_eq!(reply.text, "ok-low");

    // 3. A thinking_map level mapped to "none" omits reasoning.summary.
    let mapped_none = neha::surface::Thinking {
        levels: vec![neha::surface::ThinkingOption {
            level: ThinkingLevel::Minimal,
            api: Some(neha::surface::ThinkingApi::Text("none".to_owned())),
        }],
    };
    let mut mapped_request = responses_request(server.base_url());
    mapped_request.thinking = Some(ThinkingLevel::Minimal);
    mapped_request.thinking_map = Some(&mapped_none);
    mapped_request.explicit_reasoning_effort = None;
    let reply = client.chat(mapped_request).await.unwrap();
    assert_eq!(reply.text, "ok-mapped-none");

    // 4. Normal ThinkingLevel::High still sends summary: "auto".
    let mut high_request = responses_request(server.base_url());
    high_request.thinking = Some(ThinkingLevel::High);
    high_request.thinking_map = None;
    high_request.explicit_reasoning_effort = None;
    let reply = client.chat(high_request).await.unwrap();
    assert_eq!(reply.text, "ok-high");

    let bodies = server.bodies();
    assert_eq!(bodies[0]["reasoning"]["effort"], "none");
    assert!(bodies[0]["reasoning"].get("summary").is_none());
    assert_eq!(bodies[0]["max_output_tokens"], 512);

    assert_eq!(bodies[1]["reasoning"]["effort"], "low");
    assert!(bodies[1]["reasoning"].get("summary").is_none());

    assert_eq!(bodies[2]["reasoning"]["effort"], "none");
    assert!(bodies[2]["reasoning"].get("summary").is_none());

    assert_eq!(bodies[3]["reasoning"]["effort"], "high");
    assert_eq!(bodies[3]["reasoning"]["summary"], "auto");
}

#[tokio::test]
async fn responses_parses_web_search_calls_and_url_citations_into_activity() {
    let stream = sse(&[
        json!({
            "type": "response.output_item.added",
            "output_index": 0,
            "item": {
                "type": "web_search_call",
                "id": "ws-1",
                "status": "in_progress",
                "action": {"type": "search", "query": "topic"},
            },
        }),
        json!({"type": "response.output_text.delta", "delta": "Answer"}),
        json!({
            "type": "response.output_text.annotation.added",
            "annotation": {
                "type": "url_citation",
                "url": "https://example.com/source",
                "title": "Source",
                "start_index": 0,
                "end_index": 6,
            },
        }),
        json!({
            "type": "response.completed",
            "response": {
                "status": "completed",
                "output": [
                    {
                        "type": "web_search_call",
                        "id": "ws-1",
                        "status": "completed",
                        "action": {
                            "type": "search",
                            "query": "topic",
                            "sources": [{
                                "type": "url",
                                "url": "https://example.com/source",
                                "title": "Source",
                            }],
                        },
                    },
                    {
                        "type": "message",
                        "role": "assistant",
                        "content": [{
                            "type": "output_text",
                            "text": "Answer",
                            "annotations": [{
                                "type": "url_citation",
                                "url": "https://example.com/source",
                                "title": "Source",
                            }],
                        }],
                    },
                ],
                "usage": {"input_tokens": 4, "output_tokens": 2},
            },
        }),
    ]);
    let app = Router::new().route(
        "/v1/responses",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client.chat(responses_request(&base)).await.unwrap();

    assert_eq!(reply.text, "Answer");
    assert!(reply.tool_calls.is_empty());
    assert_eq!(reply.usage.web_search_requests, 1);
    assert_eq!(reply.web_activities.len(), 1);
    assert_eq!(reply.web_activities[0].queries, ["topic"]);
    assert_eq!(
        reply.web_activities[0].sources[0].url,
        "https://example.com/source"
    );
    let continuation = reply.continuation.expect("native items are preserved");
    assert_eq!(continuation.state["items"][0]["type"], "web_search_call");
    task.abort();
}

#[tokio::test]
async fn responses_proxy_drops_max_tool_calls_but_keeps_web_search() {
    use axum::Json;
    use neha::model::NativeWebSearchSpec;
    use serde_json::Value;

    let recorded = recorder();
    let seen = Arc::clone(&recorded);
    let ok_stream = sse(&[
        json!({"type": "response.output_text.delta", "delta": "Searched"}),
        json!({
            "type": "response.completed",
            "response": {
                "status": "completed",
                "output": [],
                "usage": {"input_tokens": 2, "output_tokens": 1},
            },
        }),
    ]);
    let app = Router::new().route(
        "/v1/responses",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let ok_stream = ok_stream.clone();
            async move {
                let parsed: Value = serde_json::from_slice(&body).unwrap();
                record(&seen, &body);
                if parsed.get("max_tool_calls").is_some() {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({
                            "error": {
                                "message": "Unknown parameter: 'max_tool_calls'",
                                "param": "max_tool_calls",
                                "code": "unknown_parameter",
                            }
                        })),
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

    let mut request = responses_request(&base);
    request.provider = "proxy-max-tool-calls";
    request.vendor = Some("openai");
    request.model = "gpt-6.2-sol";
    request.native_web_search = Some(NativeWebSearchSpec {
        enable_search: true,
        enable_fetch: false,
        max_uses: 6,
    });
    crate::web::clear_native_search_block(request.provider, request.base_url, request.model);

    let reply = client.chat(request).await.unwrap();
    assert_eq!(reply.text, "Searched");
    let bodies = bodies(&recorded);
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["max_tool_calls"], 6);
    assert!(bodies[1].get("max_tool_calls").is_none());
    assert!(
        bodies[1]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["type"] == "web_search"),
        "web_search must survive when only max_tool_calls is rejected"
    );
    assert!(
        !crate::web::native_search_is_blocked("proxy-max-tool-calls", &base, "gpt-6.2-sol"),
        "dropping max_tool_calls must not block native web_search"
    );
    task.abort();
}

#[tokio::test]
async fn responses_proxy_opaque_400_strips_native_caches_on_success_and_never_poisons_on_unrelated_errors()
 {
    use axum::Json;
    use neha::model::NativeWebSearchSpec;
    use serde_json::Value;

    // 1. Proxy rejects native tools with an opaque 400 (does not mention
    //    `web_search` or `max_tool_calls`); stripped retry succeeds and caches.
    let recorded = recorder();
    let seen = Arc::clone(&recorded);
    let ok_stream = sse(&[
        json!({"type": "response.output_text.delta", "delta": "Fallback"}),
        json!({
            "type": "response.completed",
            "response": {
                "status": "completed",
                "output": [],
                "usage": {"input_tokens": 2, "output_tokens": 1},
            },
        }),
    ]);
    let app = Router::new().route(
        "/v1/responses",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let ok_stream = ok_stream.clone();
            async move {
                let parsed: Value = serde_json::from_slice(&body).unwrap();
                record(&seen, &body);
                let has_native = parsed["tools"]
                    .as_array()
                    .is_some_and(|tools| tools.iter().any(|tool| tool["type"] == "web_search"));
                if has_native {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": {"message": "bad request"}})),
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

    let make_req = |provider_id: &'static str, base_url: &str| {
        let mut req = responses_request(base_url);
        req.provider = provider_id;
        req.vendor = Some("openai");
        req.model = "gpt-6.2-sol";
        req.native_web_search = Some(NativeWebSearchSpec {
            enable_search: true,
            enable_fetch: false,
            max_uses: 6,
        });
        req
    };
    crate::web::clear_native_search_block("proxy-opaque-ok", &base, "gpt-6.2-sol");

    let first = client
        .chat(make_req("proxy-opaque-ok", &base))
        .await
        .unwrap();
    assert_eq!(first.text, "Fallback");
    assert!(
        crate::web::native_search_is_blocked("proxy-opaque-ok", &base, "gpt-6.2-sol"),
        "a successful stripped retry remembers the refusal"
    );
    let count_after_first = bodies(&recorded).len();
    assert_eq!(count_after_first, 3);

    // Second turn skips native fields immediately (one HTTP call).
    let second = client
        .chat(make_req("proxy-opaque-ok", &base))
        .await
        .unwrap();
    assert_eq!(second.text, "Fallback");
    assert_eq!(bodies(&recorded).len(), count_after_first + 1);
    crate::web::clear_native_search_block("proxy-opaque-ok", &base, "gpt-6.2-sol");
    task.abort();

    // 2. Proxy returns an opaque 400 even after stripping native fields ->
    //    error propagates and cache is NOT poisoned.
    let app_fail = Router::new().route(
        "/v1/responses",
        post(|| async move {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": {"message": "model not available"}})),
            )
                .into_response()
        }),
    );
    let (base_fail, task_fail) = provider(app_fail).await;
    let _guard_fail = crate::web::allow_loopback_native_for_test(&base_fail);
    crate::web::clear_native_search_block("proxy-opaque-fail", &base_fail, "gpt-6.2-sol");

    let err = client
        .chat(make_req("proxy-opaque-fail", &base_fail))
        .await
        .unwrap_err();
    assert!(matches!(err, ModelError::Request { status: 400, .. }));
    assert!(
        !crate::web::native_search_is_blocked("proxy-opaque-fail", &base_fail, "gpt-6.2-sol"),
        "an unrelated 400 must never poison the native search refusal cache"
    );
    task_fail.abort();

    // 3. A 400 ContextTooLarge returns immediately on attempt 1 with no
    //    speculative retry and no refusal caching.
    let ctx_recorded = recorder();
    let ctx_seen = Arc::clone(&ctx_recorded);
    let app_ctx = Router::new().route(
        "/v1/responses",
        post(move |body: Bytes| {
            let ctx_seen = Arc::clone(&ctx_seen);
            async move {
                record(&ctx_seen, &body);
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": {
                            "code": "context_length_exceeded",
                            "message": "Your input exceeds the context window of this model."
                        }
                    })),
                )
                    .into_response()
            }
        }),
    );
    let (base_ctx, task_ctx) = provider(app_ctx).await;
    let _guard_ctx = crate::web::allow_loopback_native_for_test(&base_ctx);
    crate::web::clear_native_search_block("proxy-ctx-too-large", &base_ctx, "gpt-6.2-sol");

    let err = client
        .chat(make_req("proxy-ctx-too-large", &base_ctx))
        .await
        .unwrap_err();
    assert!(matches!(err, ModelError::ContextTooLarge));
    assert_eq!(bodies(&ctx_recorded).len(), 1);
    assert!(!crate::web::native_search_is_blocked(
        "proxy-ctx-too-large",
        &base_ctx,
        "gpt-6.2-sol"
    ));
    task_ctx.abort();
}
