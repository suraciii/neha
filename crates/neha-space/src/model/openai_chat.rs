//! The OpenAI Chat Completions protocol adapter.
//!
//! This module owns the Chat Completions wire shapes and translates its
//! streaming replies into the shared Model vocabulary.

use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    ChatImage, ChatReply, ChatRequest, ChatRole, ChatToolCall, ModelClient, ModelError, Reasoning,
    Usage, image_data_url, says_input_too_long, send, text_says_input_too_long,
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
    // A tool Message is text on this protocol: a picture a tool returned
    // follows the tool results it belongs to as a User Message, which is
    // where Chat Completions reads images from.
    let mut messages: Vec<WireMessage> = Vec::with_capacity(request.messages.len());
    let mut pictures: Vec<(Option<&str>, &ChatImage)> = Vec::new();
    for message in &request.messages {
        if message.role != ChatRole::Tool {
            push_tool_pictures(&mut messages, &mut pictures);
        }
        let content = message
            .content
            .as_deref()
            .map(|text| match (&message.image, message.role) {
                // A tool Message carries text alone; its picture follows
                // the tool results in the User Message built below.
                (Some(_), ChatRole::Tool) | (None, _) => WireContent::Text(text),
                (Some(image), _) => WireContent::Parts(vec![
                    serde_json::json!({"type": "text", "text": text}),
                    serde_json::json!({
                        "type": "image_url",
                        "image_url": {"url": image_data_url(image)},
                    }),
                ]),
            });
        messages.push(WireMessage {
            role: message.role,
            content,
            tool_calls: if message.tool_calls.is_empty() {
                None
            } else {
                Some(message.tool_calls.iter().map(WireToolCall::from).collect())
            },
            tool_call_id: message.tool_call_id.as_deref(),
        });
        if let Some(image) = &message.image
            && message.role == ChatRole::Tool
        {
            pictures.push((message.tool_call_id.as_deref(), image));
        }
    }
    push_tool_pictures(&mut messages, &mut pictures);
    let body = RequestBody {
        model: request.model,
        messages,
        tools: request
            .tools
            .iter()
            .map(|tool| WireTool {
                kind: "function",
                function: WireToolDefinition {
                    name: &tool.name,
                    description: &tool.description,
                    parameters: &tool.parameters,
                },
            })
            .collect(),
        stream: true,
        stream_options: StreamOptions {
            include_usage: true,
        },
        max_tokens: request.max_output,
        reasoning_effort: reasoning.effort(),
    };
    let response = send(
        client
            .http
            .post(url)
            .bearer_auth(request.api_key)
            .json(&body),
    )
    .await?;

    let mut events = response.bytes_stream().eventsource();
    let mut text = String::new();
    let mut calls: std::collections::BTreeMap<u32, ChatToolCall> =
        std::collections::BTreeMap::new();
    let mut usage = Usage::default();
    let mut finished = false;
    let mut finish_failure: Option<ModelError> = None;
    while let Some(event) = events.next().await {
        let event = event.map_err(|_| ModelError::Transport)?;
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
        let chunk: Chunk = serde_json::from_str(data).map_err(|_| ModelError::Protocol)?;
        if let Some(error) = &chunk.error {
            // Only the error's own protocol fields decide what a frame
            // means; an over-long input asks for a compaction, anything
            // else is the Provider's final answer for this step.
            if error.names_too_long() {
                return Err(ModelError::ContextTooLarge);
            }
            return Err(ModelError::Provider(error.message(data)));
        }
        if let Some(choice) = chunk.choices.first() {
            if let Some(reason) = choice.finish_reason.as_deref() {
                match reason {
                    "stop" | "tool_calls" | "function_call" => finished = true,
                    "length" => {
                        finished = true;
                        finish_failure = Some(ModelError::Truncated { usage });
                    }
                    "content_filter" => {
                        finished = true;
                        finish_failure = Some(ModelError::Filtered { usage });
                    }
                    _ => return Err(ModelError::Protocol),
                }
            }
            if finish_failure.is_none() {
                if let Some(delta) = &choice.delta.content {
                    text.push_str(delta);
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
        }
        if let Some(reported) = chunk.usage {
            usage = reported.normalize();
        }
    }
    if let Some(mut failure) = finish_failure {
        match &mut failure {
            ModelError::Truncated { usage: reported }
            | ModelError::Filtered { usage: reported } => *reported = usage,
            _ => {}
        }
        return Err(failure);
    }
    if !finished {
        return Err(ModelError::StreamEnded { usage });
    }
    let tool_calls: Vec<ChatToolCall> = calls.into_values().collect();
    if text.is_empty() && tool_calls.is_empty() && !request.allow_empty {
        return Err(ModelError::Empty);
    }

    Ok(ChatReply {
        text,
        tool_calls,
        usage,
        continuation: None,
    })
}

#[derive(Serialize)]
struct RequestBody<'a> {
    model: &'a str,
    messages: Vec<WireMessage<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool<'a>>,
    stream: bool,
    stream_options: StreamOptions,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
}

#[derive(Serialize)]
struct WireMessage<'a> {
    role: ChatRole,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<WireContent<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<WireToolCall<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
}

/// What one Chat Completions Message says: its text, or its text and images.
#[derive(Serialize)]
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
    pictures: &mut Vec<(Option<&'a str>, &'a ChatImage)>,
) {
    for (call, image) in pictures.drain(..) {
        messages.push(WireMessage {
            role: ChatRole::User,
            content: Some(WireContent::Parts(vec![
                serde_json::json!({"type": "text", "text": tool_picture_text(call)}),
                serde_json::json!({
                    "type": "image_url",
                    "image_url": {"url": image_data_url(image)},
                }),
            ])),
            tool_calls: None,
            tool_call_id: None,
        });
    }
}

#[derive(Serialize)]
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

#[derive(Serialize)]
struct WireFunction<'a> {
    name: &'a str,
    arguments: &'a str,
}

#[derive(Serialize)]
struct WireTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireToolDefinition<'a>,
}

#[derive(Serialize)]
struct WireToolDefinition<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a serde_json::Value,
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
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::body::Body;
    use axum::http::{HeaderMap, header::CONTENT_TYPE};
    use axum::response::Response;
    use axum::routing::post;

    use super::{image_data_url, tool_picture_text};
    use crate::model::{
        ChatMessage, ChatRole, ChatTool, ChatToolCall, ModelClient, ModelError, ThinkingApi,
        ThinkingLevel, Usage, bodies, event_stream, mapping, provider, record, recorder, request,
        screenshot_call, screenshot_result, tool_image,
    };

    #[tokio::test]
    async fn streams_a_reply_and_normalizes_usage() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{}}],\"usage\":{\"prompt_tokens\":10,",
            "\"completion_tokens\":2,\"prompt_tokens_details\":{\"cached_tokens\":4}}}\n\n",
            "data: [DONE]\n\n",
        );
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |headers: HeaderMap| async move {
                assert_eq!(
                    headers.get("authorization").unwrap().to_str().unwrap(),
                    "Bearer sk-test"
                );
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap()
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let reply = client.chat(request(&base, "sk-test")).await.unwrap();

        assert_eq!(reply.text, "Hello");
        assert_eq!(
            reply.usage,
            Usage {
                uncached_input: 6,
                cache_read: 4,
                cache_write: 0,
                output: 2,
                reasoning: 0,
            }
        );
        assert_eq!(reply.usage.budgeted(), 12);
        task.abort();
    }

    #[tokio::test]
    async fn streams_a_tool_call_and_offers_tools() {
        use axum::body::Bytes;

        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,",
            "\"id\":\"call_1\",\"type\":\"function\",\"function\":",
            "{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,",
            "\"function\":{\"arguments\":\"\\\"a.txt\\\"}\"}}]}}]}\n\n",
            "data: [DONE]\n\n",
        );
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |body: Bytes| async move {
                let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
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
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap()
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let mut request = request(&base, "sk-test");
        request.tools = vec![ChatTool {
            name: "read_file".to_owned(),
            description: "Read a file.".to_owned(),
            parameters: serde_json::json!({"type": "object"}),
        }];

        let reply = client.chat(request).await.unwrap();

        assert_eq!(reply.tool_calls.len(), 1);
        assert_eq!(reply.tool_calls[0].id, "call_1");
        assert_eq!(reply.tool_calls[0].name, "read_file");
        assert_eq!(reply.tool_calls[0].arguments, "{\"path\":\"a.txt\"}");
        assert!(reply.text.is_empty());
        task.abort();
    }

    #[tokio::test]
    async fn parses_two_tool_calls_from_one_chunk() {
        let sse = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[\
            {\"index\":0,\"id\":\"a\",\"type\":\"function\",\"function\":\
            {\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}},\
            {\"index\":1,\"id\":\"b\",\"type\":\"function\",\"function\":\
            {\"name\":\"list_files\",\"arguments\":\"{\\\"path\\\":\\\".\\\"}\"}}]}}]}\n\n\
            data: [DONE]\n\n";
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || async move {
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap()
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let reply = client.chat(request(&base, "sk-test")).await.unwrap();

        assert_eq!(reply.tool_calls.len(), 2);
        assert_eq!(reply.tool_calls[0].id, "a");
        assert_eq!(reply.tool_calls[0].name, "read_file");
        assert_eq!(reply.tool_calls[1].id, "b");
        assert_eq!(reply.tool_calls[1].name, "list_files");
        assert_eq!(reply.tool_calls[1].arguments, "{\"path\":\".\"}");
        task.abort();
    }

    #[tokio::test]
    async fn a_length_finish_releases_no_tool_call() {
        let chunk = serde_json::json!({"choices":[{
            "delta": {"tool_calls":[{
                "index": 0,
                "id": "call-1",
                "type": "function",
                "function": {
                    "name": "write_file",
                    "arguments": "{\"path\":\"a.txt\",\"content\":\"a\"}",
                },
            }]},
            "finish_reason": "length",
        }]});
        let usage = serde_json::json!({"choices":[],"usage":{
            "prompt_tokens": 40,
            "completion_tokens": 12,
        }});
        let sse = format!("data: {chunk}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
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
            Err(ModelError::Truncated { usage }) => {
                assert_eq!(usage.budgeted(), 52);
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

        assert!(matches!(error, Err(ModelError::Empty)));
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
                    event_stream("data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n")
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
}
