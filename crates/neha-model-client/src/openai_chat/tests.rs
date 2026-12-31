use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::header::CONTENT_TYPE;
use axum::response::Response;
use axum::routing::post;

use super::{image_data_url, tool_picture_text};
use crate::test_support::{ScriptedModelServer, ScriptedReply, sse_data_done};
use crate::{
    ChatMessage, ChatRole, ChatTool, ChatToolCall, ModelClient, ModelError, ThinkingApi,
    ThinkingLevel, Usage, bodies, event_stream, mapping, provider, record, recorder, request,
    screenshot_call, screenshot_result, sse, tool_image, two_images,
};

#[tokio::test]
async fn streams_a_reply_and_normalizes_usage() {
    let server = ScriptedModelServer::start(vec![ScriptedReply::sse(concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{}}],\"usage\":{\"prompt_tokens\":10,",
        "\"completion_tokens\":2,\"prompt_tokens_details\":{\"cached_tokens\":4}}}\n\n",
        "data: [DONE]\n\n",
    ))])
    .await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client
        .chat(request(server.base_url(), "sk-test"))
        .await
        .unwrap();

    assert_eq!(
        server.requests()[0].header("authorization"),
        Some("Bearer sk-test")
    );
    assert_eq!(reply.text, "Hello");
    assert!(reply.reasoning.is_none());
    assert_eq!(
        reply.usage,
        Usage {
            uncached_input: 6,
            cache_read: 4,
            cache_write: 0,
            output: 2,
            reasoning: 0,

            web_search_requests: 0,
        }
    );
    assert_eq!(reply.usage.budgeted(), 12);
}

#[tokio::test]
async fn streams_a_reply_that_begins_with_a_byte_order_mark() {
    let server = ScriptedModelServer::start(vec![ScriptedReply::sse(concat!(
        "\u{feff}data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
        "data: [DONE]\n\n",
    ))])
    .await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client
        .chat(request(server.base_url(), "sk-test"))
        .await
        .unwrap();

    assert_eq!(reply.text, "Hello");
}

#[tokio::test]
async fn a_tool_call_only_stream_reports_its_first_stream_delta_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let server = ScriptedModelServer::start(vec![ScriptedReply::tool(
        "shell",
        serde_json::json!({"command": "ls"}),
    )])
    .await;
    let client = ModelClient::fast_retry().unwrap();
    let seen = Arc::new(AtomicUsize::new(0));
    let seen_by_sink = Arc::clone(&seen);
    let mut request = request(server.base_url(), "sk-test");
    request.on_first_stream_delta = Some(Arc::new(move || {
        seen_by_sink.fetch_add(1, Ordering::SeqCst);
    }));

    let reply = client.chat(request).await.unwrap();

    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(
        seen.load(Ordering::SeqCst),
        1,
        "a tool-call-only stream reports the first stream delta once"
    );
}

#[tokio::test]
async fn streams_both_reasoning_fields_with_reasoning_content_taking_precedence() {
    let stream = sse_data_done(&[
        serde_json::json!({"choices": [{"delta": {
            "reasoning_content": "think ",
            "reasoning": "ignored",
            "content": "done",
        }}]}),
        serde_json::json!({"choices": [{"delta": {"reasoning_content": "more"}}]}),
        serde_json::json!({"choices": [{"delta": {"reasoning_content": "", "reasoning": " empty"}}]}),
        serde_json::json!({"choices": [{"delta": {"reasoning": " fallback"}}]}),
    ]);
    let server = ScriptedModelServer::start(vec![ScriptedReply::sse(stream)]).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client
        .chat(request(server.base_url(), "sk-test"))
        .await
        .unwrap();

    assert_eq!(reply.text, "done");
    let reasoning = reply.reasoning.expect("reasoning is normalized");
    assert_eq!(reasoning.text.as_deref(), Some("think more empty fallback"));
    assert!(!reasoning.redacted);
}

#[tokio::test]
async fn reasoning_tokens_without_plaintext_are_a_redacted_capture() {
    let stream = sse_data_done(&[
        serde_json::json!({"choices": [{"delta": {"content": "done"}}]}),
        serde_json::json!({"choices": [], "usage": {
            "prompt_tokens": 3,
            "completion_tokens": 5,
            "completion_tokens_details": {"reasoning_tokens": 4},
        }}),
    ]);
    let server = ScriptedModelServer::start(vec![ScriptedReply::sse(stream)]).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client
        .chat(request(server.base_url(), "sk-test"))
        .await
        .unwrap();

    assert_eq!(reply.text, "done");
    let reasoning = reply.reasoning.expect("token-only reasoning is normalized");
    assert_eq!(reasoning.text, None);
    assert!(reasoning.redacted);
    assert_eq!(reply.usage.reasoning, 4);
}

#[tokio::test]
async fn streams_a_tool_call_and_offers_tools() {
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,",
        "\"id\":\"call_1\",\"type\":\"function\",\"function\":",
        "{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,",
        "\"function\":{\"arguments\":\"\\\"a.txt\\\"}\"}}]}}]}\n\n",
        "data: [DONE]\n\n",
    );
    let server = ScriptedModelServer::start(vec![ScriptedReply::sse(sse)]).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut req = request(server.base_url(), "sk-test");
    req.tools = vec![ChatTool {
        name: "read_file".to_owned(),
        description: "Read a file.".to_owned(),
        parameters: serde_json::json!({"type": "object"}),
    }];

    let reply = client.chat(req).await.unwrap();

    let body = &server.bodies()[0];
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["tools"][0]["function"]["name"], "read_file");
    assert_eq!(
        body["messages"][0]["role"], "system",
        "the adapter sends roles"
    );
    assert!(
        body["messages"][0].get("tool_calls").is_none(),
        "a plain message must not carry an empty tool_calls field"
    );
    assert!(body["messages"][1].get("tool_calls").is_none());
    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(reply.tool_calls[0].id, "call_1");
    assert_eq!(reply.tool_calls[0].name, "read_file");
    assert_eq!(reply.tool_calls[0].arguments, "{\"path\":\"a.txt\"}");
    assert!(reply.text.is_empty());
}

#[tokio::test]
async fn parses_two_tool_calls_from_one_chunk() {
    let sse = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[\
            {\"index\":0,\"id\":\"a\",\"type\":\"function\",\"function\":\
            {\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}},\
            {\"index\":1,\"id\":\"b\",\"type\":\"function\",\"function\":\
            {\"name\":\"list_files\",\"arguments\":\"{\\\"path\\\":\\\".\\\"}\"}}]}}]}\n\n\
            data: [DONE]\n\n";
    let server = ScriptedModelServer::start(vec![ScriptedReply::sse(sse)]).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client
        .chat(request(server.base_url(), "sk-test"))
        .await
        .unwrap();

    assert_eq!(reply.tool_calls.len(), 2);
    assert_eq!(reply.tool_calls[0].id, "a");
    assert_eq!(reply.tool_calls[0].name, "read_file");
    assert_eq!(reply.tool_calls[1].id, "b");
    assert_eq!(reply.tool_calls[1].name, "list_files");
    assert_eq!(reply.tool_calls[1].arguments, "{\"path\":\".\"}");
}

#[tokio::test]
async fn a_length_finish_releases_no_tool_call() {
    let server = ScriptedModelServer::start(vec![ScriptedReply::truncated_tool(
        "write_file",
        serde_json::json!({"path": "a.txt", "content": "a"}),
        40,
        12,
    )])
    .await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client.chat(request(server.base_url(), "sk-test")).await;

    match error {
        Err(ModelError::Truncated {
            usage,
            partial_text,
            partial_reasoning,
            ..
        }) => {
            assert_eq!(usage.budgeted(), 52);
            assert_eq!(partial_text, None, "the cut tool call is no reply text");
            assert_eq!(partial_reasoning, None, "no reasoning streamed, none kept");
        }
        other => panic!("expected a truncated stream, got {other:?}"),
    }
}

#[tokio::test]
async fn openai_chat_truncation_captures_truncated_tool_name() {
    let server = ScriptedModelServer::start(vec![ScriptedReply::truncated_tool(
        "write_file",
        serde_json::json!({"path": "a.txt", "content": "a"}),
        40,
        12,
    )])
    .await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client.chat(request(server.base_url(), "sk-test")).await;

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
}

#[tokio::test]
async fn a_length_finish_keeps_the_streamed_reasoning() {
    let server = ScriptedModelServer::start(vec![ScriptedReply::sse(sse_data_done(&[
        serde_json::json!({"choices": [{"delta": {"reasoning_content": "First "}}]}),
        serde_json::json!({"choices": [{"delta": {"reasoning": "second"}}]}),
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "length"}]}),
    ]))])
    .await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client.chat(request(server.base_url(), "sk-test")).await;

    match error {
        Err(ModelError::Truncated {
            partial_text,
            partial_reasoning,
            ..
        }) => {
            assert_eq!(partial_text, None, "no reply text streamed");
            assert_eq!(
                partial_reasoning.as_deref(),
                Some("First second"),
                "both reasoning fields accumulate in stream order"
            );
        }
        other => panic!("expected a truncated stream, got {other:?}"),
    }
}

#[tokio::test]
async fn a_length_finish_keeps_generated_text_and_skips_partial_tool_arguments() {
    let first = serde_json::json!({"choices":[{"delta":{"content":"Partial "}}]});
    let second = serde_json::json!({"choices":[{"delta":{"content":"answer"}}]});
    let cut = serde_json::json!({"choices":[{
        "delta": {
            "content": "!",
            "tool_calls":[{
                "index": 0,
                "id": "call-1",
                "type": "function",
                "function": {"name": "write_file", "arguments": "{\"path\":\"a.txt\""},
            }],
        },
        "finish_reason": "length",
    }]});
    let usage = serde_json::json!({"choices":[],"usage":{
        "prompt_tokens": 40,
        "completion_tokens": 12,
    }});
    let sse = format!(
        "data: {first}\n\ndata: {second}\n\ndata: {cut}\n\ndata: {usage}\n\ndata: [DONE]\n\n"
    );
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let sse = sse.clone();
            async move {
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap()
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client.chat(request(&base, "sk-test")).await;

    match error {
        Err(ModelError::Truncated {
            usage,
            partial_text,
            ..
        }) => {
            assert_eq!(usage.budgeted(), 52);
            assert_eq!(
                partial_text.as_deref(),
                Some("Partial answer!"),
                "the generated text survives the cut, including the cut chunk"
            );
        }
        other => panic!("expected a truncated stream, got {other:?}"),
    }
    task.abort();
}

#[tokio::test]
async fn an_empty_stream_is_an_empty_reply() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Response::builder()
                .header(CONTENT_TYPE, "text/event-stream")
                .body(Body::from("data: [DONE]\n\n"))
                .unwrap()
        }),
    );
    let (base, task) = provider(app).await;
    let client = Arc::new(ModelClient::fast_retry().unwrap());

    let error = client.chat(request(&base, "sk-test")).await;

    assert!(matches!(error, Err(ModelError::Empty { .. })));
    let mut allowed = request(&base, "sk-test");
    allowed.allow_empty = true;
    let reply = client.chat(allowed).await.unwrap();
    assert!(reply.text.is_empty());
    assert!(reply.tool_calls.is_empty());
    task.abort();
}

#[tokio::test]
async fn chat_completions_sends_reasoning_effort_only_when_thinking() {
    use axum::body::Bytes;

    let recorded = recorder();
    let seen = Arc::clone(&recorded);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            async move {
                record(&seen, &body);
                event_stream(concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ))
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let levels = [
        (ThinkingLevel::Minimal, "minimal"),
        (ThinkingLevel::Low, "low"),
        (ThinkingLevel::Medium, "medium"),
        (ThinkingLevel::High, "high"),
        (ThinkingLevel::Max, "max"),
    ];
    for (level, _) in levels {
        let mut request = request(&base, "sk-test");
        request.thinking = Some(level);
        client.chat(request).await.unwrap();
    }
    let mut plain = request(&base, "sk-test");
    plain.thinking = None;
    client.chat(plain).await.unwrap();

    let bodies = bodies(&recorded);
    assert_eq!(bodies.len(), 6);
    for (index, (_, wire)) in levels.iter().enumerate() {
        assert_eq!(bodies[index]["reasoning_effort"], *wire);
    }
    assert!(
        bodies[5].get("reasoning_effort").is_none(),
        "thinking None sends no reasoning_effort"
    );
    task.abort();
}

#[tokio::test]
async fn a_plain_data_error_that_names_too_long_compacts() {
    // A Chat Completions stream can carry the error as a plain data frame
    // instead of a chunk; its protocol fields still name the context limit.
    let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                event_stream(
                    "data: {\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"prompt is too long\"}}\n\n",
                )
            }),
        );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client.chat(request(&base, "sk-test")).await.unwrap_err();

    assert!(matches!(error, ModelError::ContextTooLarge), "{error:?}");
    task.abort();
}

#[tokio::test]
async fn a_named_error_frame_that_names_too_long_compacts() {
    let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                event_stream(
                    "event: error\ndata: {\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"prompt is too long\"}}\n\n",
                )
            }),
        );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client.chat(request(&base, "sk-test")).await.unwrap_err();

    assert!(matches!(error, ModelError::ContextTooLarge), "{error:?}");
    task.abort();
}

#[tokio::test]
async fn a_plain_data_error_that_is_not_too_long_ends_the_step() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    event_stream(
                        "data: {\"error\":{\"code\":\"invalid_request_error\",\"message\":\"the request is malformed\"}}\n\n",
                    )
                }
            }),
        );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let error = client.chat(request(&base, "sk-test")).await.unwrap_err();

    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "a Provider error is returned without a retry"
    );
    match error {
        ModelError::Provider(message) => assert_eq!(message, "the request is malformed"),
        other => panic!("expected the Provider's own error, got {other:?}"),
    }
    task.abort();
}

#[tokio::test]
async fn a_models_mapping_decides_what_chat_completions_receives() {
    use axum::body::Bytes;

    let recorded = recorder();
    let seen = Arc::clone(&recorded);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            async move {
                record(&seen, &body);
                event_stream(concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ))
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let map = mapping(&[
        (ThinkingLevel::Off, None),
        (
            ThinkingLevel::High,
            Some(ThinkingApi::Text("xhigh".to_owned())),
        ),
        (ThinkingLevel::Medium, None),
    ]);

    let mut high = request(&base, "sk-test");
    high.thinking = Some(ThinkingLevel::High);
    high.thinking_map = Some(map);
    client.chat(high).await.unwrap();

    let mut medium = request(&base, "sk-test");
    medium.thinking = Some(ThinkingLevel::Medium);
    medium.thinking_map = Some(map);
    client.chat(medium).await.unwrap();

    let mut off = request(&base, "sk-test");
    off.thinking = Some(ThinkingLevel::Off);
    off.thinking_map = Some(map);
    client.chat(off).await.unwrap();

    // An accepted `off` suppresses reasoning whatever its entry holds.
    let stray = mapping(&[
        (
            ThinkingLevel::Off,
            Some(ThinkingApi::Text("off".to_owned())),
        ),
        (
            ThinkingLevel::High,
            Some(ThinkingApi::Text("xhigh".to_owned())),
        ),
    ]);
    let mut stray_off = request(&base, "sk-test");
    stray_off.thinking = Some(ThinkingLevel::Off);
    stray_off.thinking_map = Some(stray);
    client.chat(stray_off).await.unwrap();

    let bodies = bodies(&recorded);
    assert_eq!(
        bodies[0]["reasoning_effort"], "xhigh",
        "the mapping's value, not the level's name, is what the Provider receives"
    );
    assert!(
        bodies[1].get("reasoning_effort").is_none(),
        "an accepted level whose value is null sends no control"
    );
    assert!(
        bodies[2].get("reasoning_effort").is_none(),
        "off sends no reasoning control"
    );
    assert!(
        bodies[3].get("reasoning_effort").is_none(),
        "an accepted off sends no reasoning control even with a stray value"
    );
    task.abort();
}

#[tokio::test]
async fn an_explicit_reasoning_effort_sends_none_on_chat_completions() {
    use axum::body::Bytes;

    let recorded = recorder();
    let seen = Arc::clone(&recorded);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            async move {
                record(&seen, &body);
                event_stream(concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ))
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut explicit = request(&base, "sk-test");
    explicit.explicit_reasoning_effort = Some("none");
    client.chat(explicit).await.unwrap();

    let bodies = bodies(&recorded);
    assert_eq!(bodies[0]["reasoning_effort"], "none");
    task.abort();
}

/// The assistant turn that requested the two calls the Chat Completions
/// golden's results answer.
///
/// A real provider rejects a tool result whose call its assistant turn did
/// not declare, so the fixture declares every call the results answer.
fn screenshot_and_read_call() -> ChatMessage {
    ChatMessage::assistant_calls(
        None,
        vec![
            ChatToolCall {
                id: "call_1".to_owned(),
                name: "screenshot".to_owned(),
                arguments: "{}".to_owned(),
            },
            ChatToolCall {
                id: "call_2".to_owned(),
                name: "read_file".to_owned(),
                arguments: "{\"path\":\"notes.txt\"}".to_owned(),
            },
        ],
    )
}

/// Asserts every tool result on the wire answers a call its assistant turn
/// declared, and every declared call has a result.
fn assert_calls_are_paired(body: &serde_json::Value) {
    let messages = body["messages"]
        .as_array()
        .expect("the body carries the request's messages");
    let mut declared = Vec::new();
    let mut answered = Vec::new();
    for message in messages {
        if let Some(calls) = message["tool_calls"].as_array() {
            declared.extend(
                calls
                    .iter()
                    .map(|call| call["id"].as_str().expect("a call id").to_owned()),
            );
        }
        if message["role"] == "tool" {
            answered.push(
                message["tool_call_id"]
                    .as_str()
                    .expect("a tool result names its call")
                    .to_owned(),
            );
        }
    }
    declared.sort();
    answered.sort();
    assert_eq!(
        declared, answered,
        "every tool result answers a declared call and every call has a result"
    );
}

#[tokio::test]
async fn chat_completions_sends_a_tool_results_picture_as_a_user_message() {
    use axum::body::Bytes;

    let recorded = recorder();
    let seen = Arc::clone(&recorded);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            async move {
                record(&seen, &body);
                event_stream(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
                )
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let image = tool_image();
    let mut carrying = request(&base, "sk-test");
    carrying.messages = vec![
        ChatMessage::new(ChatRole::System, "be brief"),
        ChatMessage::new(ChatRole::User, "look at the screen"),
        screenshot_and_read_call(),
        screenshot_result(image.clone()),
        ChatMessage::tool_result("call_2", "file contents"),
    ];

    let reply = client.chat(carrying).await.unwrap();

    assert_eq!(reply.text, "ok");
    let body = bodies(&recorded).pop().unwrap();
    assert_calls_are_paired(&body);
    // The tool Messages stay strings: this protocol reads no image there.
    let tool = &body["messages"][3];
    assert_eq!(tool["role"], "tool");
    assert_eq!(tool["tool_call_id"], "call_1");
    assert_eq!(tool["content"], "screenshot 1280x800 (4 bytes)");
    // The picture follows the outstanding tool results in a User Message.
    assert_eq!(body["messages"][4]["role"], "tool");
    assert_eq!(body["messages"][4]["tool_call_id"], "call_2");
    assert_eq!(body["messages"][4]["content"], "file contents");
    let picture = &body["messages"][5];
    assert_eq!(picture["role"], "user");
    let parts = picture["content"]
        .as_array()
        .expect("the picture travels as content parts");
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["type"], "text");
    assert_eq!(
        parts[0]["text"],
        tool_picture_text(Some("call_1")),
        "the caption names the call whose picture travels with it"
    );
    assert_eq!(parts[1]["type"], "image_url");
    assert_eq!(parts[1]["image_url"]["url"], image_data_url(&image));

    // A tool result with no picture keeps the plain string content and
    // adds no User Message.
    let mut plain = request(&base, "sk-test");
    plain.messages = vec![
        ChatMessage::new(ChatRole::System, "be brief"),
        ChatMessage::new(ChatRole::User, "read a file"),
        screenshot_call(),
        ChatMessage::tool_result("call_1", "file contents"),
    ];
    client.chat(plain).await.unwrap();
    let body = bodies(&recorded).pop().unwrap();
    assert_calls_are_paired(&body);
    assert_eq!(body["messages"][3]["content"], "file contents");
    assert!(
        body["messages"].as_array().unwrap().len() == 4,
        "no picture sends no extra Message: {body}"
    );
    task.abort();
}

#[tokio::test]
async fn a_user_turn_and_a_tool_result_send_every_image_part_in_order() {
    let recorded = recorder();
    let seen = Arc::clone(&recorded);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            async move {
                record(&seen, &body);
                event_stream(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
                )
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let images = two_images();
    let mut carrying = request(&base, "sk-test");
    carrying.messages = vec![
        ChatMessage::new(ChatRole::System, "be brief"),
        ChatMessage::new(ChatRole::User, "look at both").with_images(images.clone()),
        screenshot_call(),
        ChatMessage::tool_result("call_1", "two shots").with_images(images.clone()),
    ];

    client.chat(carrying).await.unwrap();

    let body = bodies(&recorded).pop().unwrap();
    let user = body["messages"][1]["content"]
        .as_array()
        .expect("a user turn with pictures sends content parts");
    assert_eq!(user.len(), 3);
    assert_eq!(user[0]["type"], "text");
    assert_eq!(user[0]["text"], "look at both");
    for (part, image) in user[1..].iter().zip(&images) {
        assert_eq!(part["type"], "image_url");
        assert_eq!(part["image_url"]["url"], image_data_url(image));
    }

    // The tool message stays text only; all its pictures follow together in
    // the caption Message that names the call.
    let tool = &body["messages"][3];
    assert_eq!(tool["role"], "tool");
    assert_eq!(tool["content"], "two shots");
    let pictures = &body["messages"][4];
    assert_eq!(pictures["role"], "user");
    let parts = pictures["content"]
        .as_array()
        .expect("the tool's pictures travel as content parts");
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0]["type"], "text");
    assert_eq!(parts[0]["text"], tool_picture_text(Some("call_1")));
    for (part, image) in parts[1..].iter().zip(&images) {
        assert_eq!(part["type"], "image_url");
        assert_eq!(part["image_url"]["url"], image_data_url(image));
    }
    task.abort();
}

fn tool(name: &str) -> ChatTool {
    ChatTool {
        name: name.to_owned(),
        description: "Read a file.".to_owned(),
        parameters: serde_json::json!({"type": "object"}),
    }
}

#[test]
fn only_the_public_openai_endpoint_receives_the_prompt_cache_key() {
    let mut official = request("https://api.openai.com/v1", "sk-test");
    official.cache_key = Some("neha:cache".to_owned());
    official.disable_tools = true;
    official.tools = vec![tool("read_file")];
    assert!(
        super::sends_prompt_cache_key(&official),
        "the public endpoint defines the field"
    );
    let body = serde_json::to_value(super::request_body(
        &official,
        &crate::Reasoning::None,
        &[],
        true,
        true,
        false,
    ))
    .unwrap();
    assert_eq!(body["prompt_cache_key"], "neha:cache");
    assert_eq!(body["tool_choice"], "none");
    assert_eq!(body["tools"][0]["function"]["name"], "read_file");
    // A refused private call sends no tools at all, so nothing can be called.
    let body = serde_json::to_value(super::request_body(
        &official,
        &crate::Reasoning::None,
        &[],
        true,
        false,
        false,
    ))
    .unwrap();
    assert!(body.get("tools").is_none(), "{body}");
    assert!(body.get("tool_choice").is_none(), "{body}");

    let mut proxy = request("https://proxy.example/v1", "sk-test");
    proxy.cache_key = Some("neha:cache".to_owned());
    proxy.disable_tools = true;
    proxy.tools = vec![tool("read_file")];
    assert!(
        !super::sends_prompt_cache_key(&proxy),
        "a compatible Gateway never receives an unknown top-level field"
    );
    let body = serde_json::to_value(super::request_body(
        &proxy,
        &crate::Reasoning::None,
        &[],
        false,
        true,
        false,
    ))
    .unwrap();
    assert!(body.get("prompt_cache_key").is_none(), "{body}");
    assert_eq!(body["tool_choice"], "none");
}

#[tokio::test]
async fn a_third_party_gateway_sends_no_prompt_cache_key() {
    use axum::body::Bytes;

    let recorded = recorder();
    let seen = Arc::clone(&recorded);
    let stream = sse(&[
        serde_json::json!({"choices": [{"delta": {"content": "done"}}]}),
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ]);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let stream = stream.clone();
            async move {
                record(&seen, &body);
                event_stream(format!("{stream}data: [DONE]\n\n"))
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut request = request(&base, "sk-test");
    request.cache_key = Some("neha:cache".to_owned());
    request.disable_tools = true;
    request.tools = vec![tool("read_file")];

    client.chat(request).await.unwrap();

    let body = bodies(&recorded).pop().unwrap();
    assert!(
        body.get("prompt_cache_key").is_none(),
        "a proxy of another host never reads the OpenAI-only field: {body}"
    );
    assert_eq!(body["tool_choice"], "none", "{body}");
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
    let stream = sse(&[
        serde_json::json!({"choices": [{"delta": {"content": "done"}}]}),
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ]);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let requests = Arc::clone(&requests);
            let stream = stream.clone();
            async move {
                record(&requests, &body);
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        StatusCode::BAD_REQUEST,
                        axum::Json(serde_json::json!({"error": {
                            "message": "Unsupported parameter: tool_choice",
                            "param": "tool_choice",
                            "code": "unknown_parameter",
                        }})),
                    )
                        .into_response()
                } else {
                    event_stream(format!("{stream}data: [DONE]\n\n"))
                }
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut request = request(&base, "sk-test");
    request.disable_tools = true;
    request.tools = vec![tool("read_file")];

    let reply = client.chat(request).await.unwrap();
    assert_eq!(reply.text, "done");
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "one retry, no more");

    let bodies = bodies(&recorded);
    assert_eq!(bodies[0]["tool_choice"], "none");
    assert_eq!(bodies[0]["tools"][0]["function"]["name"], "read_file");
    assert!(
        bodies[1].get("tool_choice").is_none() && bodies[1].get("tools").is_none(),
        "the retry sends no tools the Model could call: {}",
        bodies[1]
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
    let stream = sse(&[
        serde_json::json!({"choices": [{"delta": {"content": "done"}}]}),
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ]);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let requests = Arc::clone(&requests);
            let stream = stream.clone();
            async move {
                record(&requests, &body);
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        StatusCode::BAD_REQUEST,
                        axum::Json(serde_json::json!({"error": {
                            "message": "Unsupported parameter: tool_choice",
                            "param": "tool_choice",
                            "code": "unknown_parameter",
                        }})),
                    )
                        .into_response()
                } else {
                    event_stream(format!("{stream}data: [DONE]\n\n"))
                }
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut request = request(&base, "sk-test");
    request.disable_tools = true;
    request.tools = vec![tool("read_file")];
    // A mid-run summary replays a tool round: a strict endpoint refuses
    // those Messages beside an empty tool table.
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
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "one retry, no more");
    let bodies = bodies(&recorded);
    assert_eq!(bodies[0]["tool_choice"], "none");
    assert!(
        bodies[1].get("tool_choice").is_none(),
        "only the refused control goes: {}",
        bodies[1]
    );
    assert_eq!(
        bodies[1]["tools"][0]["function"]["name"], "read_file",
        "the tool round's Messages keep their tool table"
    );
    task.abort();
}

#[tokio::test]
async fn a_422_tool_choice_refusal_retries_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    // Zhipu and DashScope answer 422 with their own wording for a control
    // they do not accept.
    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let recorded = recorder();
    let requests = Arc::clone(&recorded);
    let stream = sse(&[
        serde_json::json!({"choices": [{"delta": {"content": "done"}}]}),
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ]);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let requests = Arc::clone(&requests);
            let stream = stream.clone();
            async move {
                record(&requests, &body);
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        axum::Json(serde_json::json!({"error": {
                            "code": "InvalidParameter",
                            "message": "tool_choice only 'auto' is supported",
                        }})),
                    )
                        .into_response()
                } else {
                    event_stream(format!("{stream}data: [DONE]\n\n"))
                }
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut request = request(&base, "sk-test");
    request.disable_tools = true;
    request.tools = vec![tool("read_file")];

    let reply = client.chat(request).await.unwrap();

    assert_eq!(reply.text, "done");
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "one retry, no more");
    let bodies = bodies(&recorded);
    assert_eq!(bodies[0]["tool_choice"], "none");
    assert!(
        bodies[1].get("tool_choice").is_none() && bodies[1].get("tools").is_none(),
        "no tool Message rides this retry, so the tools go too: {}",
        bodies[1]
    );
    task.abort();
}

#[test]
fn a_prompt_cache_key_rejection_names_only_the_exact_field() {
    let rejection = |body: serde_json::Value| crate::ModelError::Request {
        status: 400,
        detail: body.to_string(),
        body: body.to_string(),
    };
    assert!(crate::rejects_named_field(
        &rejection(serde_json::json!({"error": {
            "message": "Unsupported parameter: prompt_cache_key",
            "param": "prompt_cache_key",
        }})),
        "prompt_cache_key"
    ));
    assert!(crate::rejects_named_field(
        &rejection(serde_json::json!({"error": {
            "code": "unknown_parameter",
            "message": "Unknown parameter 'prompt_cache_key'",
        }})),
        "prompt_cache_key"
    ));
    assert!(
        !crate::rejects_named_field(
            &rejection(serde_json::json!({"error": {
                "param": "prompt_cache_key_extra",
                "message": "Unsupported parameter",
            }})),
            "prompt_cache_key"
        ),
        "a sibling parameter never triggers the fallback"
    );
    assert!(
        !crate::rejects_named_field(
            &rejection(serde_json::json!({"error": {
                "message": "the prompt_cache_key is invalid",
            }})),
            "prompt_cache_key"
        ),
        "a message that names the field without a rejection phrase keeps the request"
    );
}

#[tokio::test]
async fn an_unstated_max_output_is_omitted_from_chat_completions() {
    use axum::body::Bytes;

    let recorded = recorder();
    let seen = Arc::clone(&recorded);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            async move {
                record(&seen, &body);
                event_stream(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                )
            }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let mut req = request(&base, "sk-test");
    req.max_output = None;
    let reply = client.chat(req).await.unwrap();
    assert_eq!(reply.text, "ok");

    let sent = bodies(&recorded);
    assert!(
        sent[0].get("max_tokens").is_none(),
        "an unstated output limit must not send a fabricated max_tokens cap: {}",
        sent[0]
    );
    task.abort();
}

#[tokio::test]
async fn a_sink_hears_the_text_deltas_and_nothing_else() {
    let stream = sse(&[
        serde_json::json!({"choices": [{"delta": {"content": "Hel"}}]}),
        serde_json::json!({"choices": [{"delta": {"content": ""}}]}),
        serde_json::json!({"choices": [{"delta": {"reasoning_content": "quiet", "content": "lo"}}]}),
        serde_json::json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call_1", "type": "function", "function": {"name": "read_file", "arguments": "{}"}}]}}]}),
        serde_json::json!({"choices": [{"delta": {"content": "!"}, "finish_reason": "tool_calls"}]}),
    ]);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&heard);
    let mut req = request(&base, "sk-test");
    req.on_text_delta = Some(Arc::new(move |delta| {
        sink.lock().unwrap().push(delta.to_owned())
    }));

    let reply = client.chat(req).await.unwrap();

    assert_eq!(reply.text, "Hello!");
    assert_eq!(
        *heard.lock().unwrap(),
        ["Hel", "lo", "!"],
        "empty, reasoning, and tool deltas are not text"
    );
    task.abort();
}

#[test]
fn chat_request_mixes_function_and_native_tools_but_disable_tools_suppresses_native() {
    use neha::model::NativeWebSearchSpec;

    let mut native = request("https://open.bigmodel.cn/api/paas/v4", "sk-test");
    native.vendor = Some("zhipuai");
    native.model = "glm-4.7";
    native.tools = vec![tool("read_file")];
    native.native_web_search = Some(NativeWebSearchSpec {
        enable_search: true,
        enable_fetch: true,
        max_uses: 6,
    });
    let body = serde_json::to_value(super::request_body(
        &native,
        &crate::Reasoning::None,
        &[],
        false,
        false,
        true,
    ))
    .unwrap();
    let tools = body["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0]["type"], "function");
    assert_eq!(tools[1]["type"], "web_search");
    assert_eq!(tools[1]["web_search"]["enable"], true);
    assert_eq!(tools[1]["web_search"]["search_result"], true);

    native.disable_tools = true;
    let include_native = crate::web::native_fields_enabled(&native);
    let body = serde_json::to_value(super::request_body(
        &native,
        &crate::Reasoning::None,
        &[],
        false,
        true,
        include_native,
    ))
    .unwrap();
    assert_eq!(body["tools"].as_array().unwrap().len(), 1);
    assert_eq!(body["tools"][0]["type"], "function");
    assert!(body.get("enable_search").is_none());

    let mut qwen = request(
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        "sk-test",
    );
    qwen.vendor = Some("alibaba-cn");
    qwen.model = "qwen3-max";
    qwen.native_web_search = Some(NativeWebSearchSpec {
        enable_search: true,
        enable_fetch: false,
        max_uses: 6,
    });
    let body = serde_json::to_value(super::request_body(
        &qwen,
        &crate::Reasoning::None,
        &[],
        false,
        false,
        true,
    ))
    .unwrap();
    assert_eq!(body["enable_search"], true);
    assert!(body.get("tools").is_none());
}

#[tokio::test]
async fn deepseek_server_tool_calls_become_web_activity_not_client_tool_calls() {
    let stream = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Answer\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"server_tool_calls\":[{\"index\":0,\"calls\":[{\"id\":\"srv-1\",\"type\":\"deepseek_web_search\",\"kind\":\"search\",\"action\":{\"type\":\"search\",\"queries\":[\"topic\"]},\"status\":\"completed\",\"sources\":[{\"type\":\"url\",\"title\":\"Source\",\"url\":\"https://example.com/source\",\"snippet\":\"Snippet\"}]}]}],\"annotations\":[{\"type\":\"url_citation\",\"url_citation\":{\"url\":\"https://example.com/source\",\"title\":\"Source\"}}]},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"server_tool_use\":{\"tool_search\":1}}}\n\n",
        "data: [DONE]\n\n",
    );
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let stream = stream.to_owned();
            async move { event_stream(stream) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut request = request(&base, "sk-test");
    request.vendor = Some("deepseek");
    request.model = "deepseek-flash";

    let reply = client.chat(request).await.unwrap();

    assert_eq!(reply.text, "Answer");
    assert!(reply.tool_calls.is_empty());
    assert_eq!(reply.usage.web_search_requests, 1);
    assert_eq!(reply.web_activities.len(), 1);
    assert_eq!(reply.web_activities[0].queries, ["topic"]);
    assert_eq!(
        reply.web_activities[0].sources[0].url,
        "https://example.com/source"
    );
    let continuation = reply.continuation.expect("native calls keep their state");
    assert_eq!(
        continuation.state["server_tool_calls"][0]["calls"][0]["id"],
        "srv-1"
    );
    assert_eq!(continuation.state["annotations"][0]["type"], "url_citation");
    task.abort();
}

#[tokio::test]
async fn streaming_usage_keeps_search_counts_and_native_arrays_append() {
    let stream = sse(&[
        serde_json::json!({"choices": [{"delta": {
            "content": "Answer",
            "server_tool_calls": [{"id": "first"}],
            "annotations": [{"type": "url_citation", "url": "https://example.com/first"}],
        }}]}),
        serde_json::json!({"choices": [{"delta": {
            "server_tool_calls": [{"id": "second"}],
            "annotations": [{"type": "url_citation", "url": "https://example.com/second"}],
        }}]}),
        serde_json::json!({"choices": [], "usage": {
            "prompt_tokens": 3,
            "completion_tokens": 2,
            "web_search_requests": 2,
        }}),
        serde_json::json!({"choices": [], "usage": {
            "prompt_tokens": 3,
            "completion_tokens": 2,
        }}),
    ]);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(format!("{stream}data: [DONE]\n\n")) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client.chat(request(&base, "sk-test")).await.unwrap();

    assert_eq!(reply.usage.web_search_requests, 2);
    let continuation = reply.continuation.expect("native arrays keep state");
    assert_eq!(
        continuation.state["server_tool_calls"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        continuation.state["annotations"].as_array().unwrap().len(),
        2
    );
    task.abort();
}

#[tokio::test]
async fn glm_top_level_web_search_results_become_taint_activity_and_usage() {
    let stream = sse(&[serde_json::json!({
        "choices": [{"delta": {"content": "Answer"}}],
        "web_search": [{
            "title": "Rust",
            "link": "https://example.com/rust",
            "content": "A systems language",
            "media": "site",
        }],
    })]);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(format!("{stream}data: [DONE]\n\n")) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();

    let reply = client.chat(request(&base, "sk-test")).await.unwrap();

    assert_eq!(reply.usage.web_search_requests, 1);
    assert_eq!(reply.web_activities.len(), 1);
    assert_eq!(
        reply.web_activities[0].kind,
        neha::model::WebActivityKind::Search
    );
    assert_eq!(reply.web_activities[0].sources[0].title, "Rust");
    assert_eq!(
        reply.web_activities[0].sources[0].snippet.as_deref(),
        Some("A systems language")
    );
    task.abort();
}

#[tokio::test]
async fn qwen_search_info_sources_and_x_tools_usage_are_recorded() {
    use neha::model::NativeWebSearchSpec;

    let stream = sse(&[
        serde_json::json!({"choices": [{"delta": {
            "content": "Answer",
            "search_info": {
                "search_queries": ["topic"],
                "search_results": [
                    {"type": "web_search_result", "title": "First", "url": "https://example.com/first", "snippet": "First snippet"},
                    {"type": "web_search_result", "title": "Second", "url": "https://example.com/second"},
                ],
            },
        }}]}),
        serde_json::json!({"choices": [], "usage": {
            "prompt_tokens": 3,
            "completion_tokens": 2,
            "x_tools": {"search": {"count": 1}},
        }}),
    ]);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let stream = stream.clone();
            async move { event_stream(format!("{stream}data: [DONE]\n\n")) }
        }),
    );
    let (base, task) = provider(app).await;
    let client = ModelClient::fast_retry().unwrap();
    let mut request = request(&base, "sk-test");
    request.vendor = Some("alibaba-cn");
    request.model = "qwen3-max";
    request.native_web_search = Some(NativeWebSearchSpec {
        enable_search: true,
        enable_fetch: false,
        max_uses: 6,
    });

    let reply = client.chat(request).await.unwrap();

    assert_eq!(reply.text, "Answer");
    assert_eq!(reply.usage.web_search_requests, 1);
    assert_eq!(reply.web_activities.len(), 1);
    assert_eq!(
        reply.web_activities[0].kind,
        neha::model::WebActivityKind::Search
    );
    assert_eq!(reply.web_activities[0].queries, ["topic"]);
    assert_eq!(reply.web_activities[0].sources.len(), 2);
    assert_eq!(reply.web_activities[0].sources[0].title, "First");
    assert_eq!(
        reply.web_activities[0].sources[0].snippet.as_deref(),
        Some("First snippet")
    );
    assert_eq!(
        reply.web_activities[0].sources[1].url,
        "https://example.com/second"
    );
    task.abort();
}

#[tokio::test]
async fn qwen_usage_without_search_info_still_creates_taint_and_bills() {
    for (usage, expected) in [
        (serde_json::json!({"x_tools": {"search": {"count": 2}}}), 2),
        (
            serde_json::json!({"x_tools": {"web_search": {"count": 3}}}),
            3,
        ),
        (serde_json::json!({"x_tools": {"search": 4}}), 4),
        (serde_json::json!({"plugins": {"search": {"count": 5}}}), 5),
        (serde_json::json!({"plugins": {"search": 6}}), 6),
    ] {
        let stream = sse(&[
            serde_json::json!({"choices": [{"delta": {"content": "Answer"}}]}),
            serde_json::json!({"choices": [], "usage": usage}),
        ]);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let stream = stream.clone();
                async move { event_stream(format!("{stream}data: [DONE]\n\n")) }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let reply = client.chat(request(&base, "sk-test")).await.unwrap();

        assert_eq!(reply.usage.web_search_requests, expected, "{usage}");
        assert_eq!(reply.web_activities.len(), 1, "{usage}");
        assert_eq!(
            reply.web_activities[0].kind,
            neha::model::WebActivityKind::Search
        );
        assert!(reply.web_activities[0].queries.is_empty(), "{usage}");
        assert!(reply.web_activities[0].sources.is_empty(), "{usage}");
        task.abort();
    }
}

#[tokio::test]
async fn chat_proxy_opaque_422_strips_native_and_caches_only_on_success() {
    use axum::{Json, body::Bytes, http::StatusCode, response::IntoResponse};
    use neha::model::NativeWebSearchSpec;

    let recorded = recorder();
    let seen = Arc::clone(&recorded);
    let ok_stream = sse(&[
        serde_json::json!({"choices": [{"delta": {"content": "Fallback"}}]}),
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ]);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |body: Bytes| {
            let seen = Arc::clone(&seen);
            let ok_stream = ok_stream.clone();
            async move {
                let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
                record(&seen, &body);
                if parsed.get("enable_search").is_some() {
                    return (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(serde_json::json!({"error": {"message": "validation failed"}})),
                    )
                        .into_response();
                }
                event_stream(format!("{ok_stream}data: [DONE]\n\n"))
            }
        }),
    );
    let (base, task) = provider(app).await;
    let _guard = crate::web::allow_loopback_native_for_test(&base);
    let client = ModelClient::fast_retry().unwrap();

    let mut req = request(&base, "sk-test");
    req.provider = "chat-proxy-opaque";
    req.vendor = Some("alibaba-cn");
    req.model = "qwen3-max";
    req.native_web_search = Some(NativeWebSearchSpec {
        enable_search: true,
        enable_fetch: false,
        max_uses: 6,
    });
    crate::web::clear_native_search_block(req.provider, req.base_url, req.model);

    let reply = client.chat(req).await.unwrap();
    assert_eq!(reply.text, "Fallback");
    assert_eq!(bodies(&recorded).len(), 2);
    assert!(crate::web::native_search_is_blocked(
        "chat-proxy-opaque",
        &base,
        "qwen3-max"
    ));
    crate::web::clear_native_search_block("chat-proxy-opaque", &base, "qwen3-max");
    task.abort();

    // Unrelated opaque 422 (fails even after stripping `enable_search`) must
    // not poison the refusal cache.
    let app_fail = Router::new().route(
        "/v1/chat/completions",
        post(|| async move {
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({"error": {"message": "model unavailable"}})),
            )
                .into_response()
        }),
    );
    let (base_fail, task_fail) = provider(app_fail).await;
    let _guard_fail = crate::web::allow_loopback_native_for_test(&base_fail);
    let mut fail_req = request(&base_fail, "sk-test");
    fail_req.provider = "chat-proxy-opaque-fail";
    fail_req.vendor = Some("alibaba-cn");
    fail_req.model = "qwen3-max";
    fail_req.native_web_search = Some(NativeWebSearchSpec {
        enable_search: true,
        enable_fetch: false,
        max_uses: 6,
    });
    crate::web::clear_native_search_block(fail_req.provider, fail_req.base_url, fail_req.model);

    let err = client.chat(fail_req).await.unwrap_err();
    assert!(matches!(err, ModelError::Request { status: 422, .. }));
    assert!(!crate::web::native_search_is_blocked(
        "chat-proxy-opaque-fail",
        &base_fail,
        "qwen3-max"
    ));
    task_fail.abort();
}
