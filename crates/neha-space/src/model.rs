//! The Model protocol adapters and provider catalog.
//!
//! The Space speaks one protocol to a Provider, streams the reply, and
//! records the usage the Provider reports in one normalized form.

use std::time::Duration;

const MAX_ATTEMPTS: u32 = 5;
const BASE_DELAY: Duration = Duration::from_millis(500);
const MAX_DELAY: Duration = Duration::from_secs(10);

/// The Anthropic API version this adapter speaks.
const ANTHROPIC_VERSION: &str = "2023-06-01";

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use neha::error::ErrorCode;
use neha::surface::{ProviderProtocol, Thinking, ThinkingApi, ThinkingLevel};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

pub use neha::usage::Usage;

pub mod catalog;

/// The role of a Message sent to a Model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    /// The Space's instructions.
    System,
    /// A person's Message.
    User,
    /// A Bot's earlier Message.
    Assistant,
    /// A tool result.
    Tool,
}

/// A tool call on the wire.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatToolCall {
    /// The identifier the Model gave the call.
    pub id: String,
    /// The tool's name.
    pub name: String,
    /// The raw JSON arguments.
    pub arguments: String,
}

/// An image a tool result carries for the Model to read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatImage {
    /// The media type, such as `image/jpeg`.
    pub media_type: String,
    /// The picture's bytes.
    pub bytes: Vec<u8>,
}

/// One Message in a Model request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatMessage {
    /// The role.
    pub role: ChatRole,
    /// The text.
    pub content: Option<String>,
    /// The tool calls an assistant Message requested.
    pub tool_calls: Vec<ChatToolCall>,
    /// The call a tool Message answers.
    pub tool_call_id: Option<String>,
    /// The image a tool Message carries beside its text.
    pub image: Option<ChatImage>,
}

impl ChatMessage {
    /// Builds a Message.
    #[must_use]
    pub fn new(role: ChatRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: None,
            image: None,
        }
    }

    /// Builds an assistant Message that requested tools.
    #[must_use]
    pub fn assistant_calls(content: Option<String>, tool_calls: Vec<ChatToolCall>) -> Self {
        Self {
            role: ChatRole::Assistant,
            content,
            tool_calls,
            tool_call_id: None,
            image: None,
        }
    }

    /// Builds a tool result Message.
    #[must_use]
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Tool,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            image: None,
        }
    }

    /// Builds a tool result Message that carries one image.
    #[must_use]
    pub fn tool_result_with_image(
        tool_call_id: impl Into<String>,
        content: impl Into<String>,
        image: ChatImage,
    ) -> Self {
        Self {
            image: Some(image),
            ..Self::tool_result(tool_call_id, content)
        }
    }
}

/// The data URL a Provider reads one image from.
fn image_data_url(image: &ChatImage) -> String {
    format!(
        "data:{};base64,{}",
        image.media_type,
        STANDARD.encode(&image.bytes)
    )
}

/// A tool offered to a Model.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatTool {
    /// Its name.
    pub name: String,
    /// What it does.
    pub description: String,
    /// Its JSON schema.
    pub parameters: serde_json::Value,
}

/// A reply from a Model.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatReply {
    /// The reply text.
    pub text: String,
    /// The tool calls the Model requested.
    pub tool_calls: Vec<ChatToolCall>,
    /// The usage the Provider reported.
    pub usage: Usage,
    /// Provider-native state the next step may need.
    pub continuation: Option<neha_loop::Continuation>,
}

/// A request to a Provider.
pub struct ChatRequest<'a> {
    /// The Provider's base address.
    pub base_url: &'a str,
    /// The Provider's API key.
    pub api_key: &'a str,
    /// The Model's name at the Provider.
    pub model: &'a str,
    /// The Provider's identifier, so native state can be matched to it.
    pub provider: &'a str,
    /// The Messages, oldest first.
    pub messages: Vec<ChatMessage>,
    /// The tools the Model may call.
    pub tools: Vec<ChatTool>,
    /// The largest reply in tokens.
    pub max_output: u32,
    /// The protocol the Provider speaks.
    pub protocol: ProviderProtocol,
    /// How much thought the Model should give this reply.
    pub thinking: Option<ThinkingLevel>,
    /// The thinking mapping of the Model this call runs on.
    ///
    /// Absent means the record names no mapping; the protocol's default table
    /// then stands in for it.
    pub thinking_map: Option<&'a Thinking>,
    /// Provider-native state from the previous step.
    pub continuation: Option<neha_loop::Continuation>,
    /// Whether an empty reply is valid.
    pub allow_empty: bool,
}

impl ChatRequest<'_> {
    /// The native state left by this same Provider, Model, and protocol.
    ///
    /// A continuation from another Model or adapter is not this request's
    /// history. Each adapter keeps the protocol it accepts explicit; the
    /// identity check that makes the state safe to read belongs here.
    fn continuation_state(&self, protocol: ProviderProtocol) -> Option<&Value> {
        let continuation = self.continuation.as_ref()?;
        if continuation.protocol != protocol_wire(protocol)
            || continuation.provider != self.provider
            || continuation.model != self.model
        {
            return None;
        }
        Some(&continuation.state)
    }
}

/// How a step retries a failed call.
#[derive(Clone, Copy, Debug)]
struct RetryPolicy {
    max_attempts: u32,
    base_delay: Duration,
    max_delay: Duration,
    jitter: bool,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: MAX_ATTEMPTS,
            base_delay: BASE_DELAY,
            max_delay: MAX_DELAY,
            jitter: true,
        }
    }
}

/// A client for OpenAI Chat Completions providers.
pub struct ModelClient {
    http: reqwest::Client,
    policy: RetryPolicy,
}

impl ModelClient {
    /// Builds the client.
    pub fn new() -> Result<Self, ModelError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|_| ModelError::Transport)?;

        Ok(Self {
            http,
            policy: RetryPolicy::default(),
        })
    }

    #[cfg(test)]
    fn fast_retry() -> Result<Self, ModelError> {
        let mut client = Self::new()?;
        client.policy = RetryPolicy {
            max_attempts: MAX_ATTEMPTS,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(5),
            jitter: false,
        };

        Ok(client)
    }

    /// Sends a request and returns the complete reply.
    ///
    /// A step is retried as a whole: rate limits, provider failures, empty
    /// replies, and transport failures try again up to five times with
    /// jittered exponential backoff, honoring `Retry-After` when it is in
    /// range. A rejected or oversized request is not retried.
    pub async fn chat(&self, request: ChatRequest<'_>) -> Result<ChatReply, ModelError> {
        use tracing::Instrument as _;

        let span = tracing::info_span!(
            target: "neha::model",
            "model.call",
            "gen_ai.operation.name" = "chat",
            "gen_ai.provider.name" = %request.provider,
            "gen_ai.request.model" = %request.model,
            otel.kind = "client",
        );
        let started = std::time::Instant::now();
        let result = self.chat_inner(&request).instrument(span.clone()).await;
        let elapsed = started.elapsed();
        let duration_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        let protocol = protocol_label(request.protocol);
        let metrics = crate::metrics::install();
        match &result {
            Ok(reply) => {
                metrics.model_call(protocol, "ok", elapsed.as_secs_f64());
                metrics.tokens("uncached_input", reply.usage.uncached_input);
                metrics.tokens("cache_read", reply.usage.cache_read);
                metrics.tokens("cache_write", reply.usage.cache_write);
                metrics.tokens("output", reply.usage.output);
                metrics.tokens("reasoning", reply.usage.reasoning);
            }
            Err(error) => {
                let kind = model_error_kind(error);
                metrics.model_call(protocol, "failed", elapsed.as_secs_f64());
                metrics.model_failure(kind);
                if let Some(usage) = error.usage() {
                    metrics.tokens("uncached_input", usage.uncached_input);
                    metrics.tokens("cache_read", usage.cache_read);
                    metrics.tokens("cache_write", usage.cache_write);
                    metrics.tokens("output", usage.output);
                    metrics.tokens("reasoning", usage.reasoning);
                }
            }
        }
        span.in_scope(|| match &result {
            Ok(reply) => tracing::info!(
                target: "neha::model",
                event = "model.call",
                outcome = "ok",
                duration_ms,
                input_tokens = reply.usage.uncached_input,
                cache_read_tokens = reply.usage.cache_read,
                output_tokens = reply.usage.output,
                reasoning_tokens = reply.usage.reasoning,
                "the Model answered"
            ),
            Err(error) => tracing::warn!(
                target: "neha::model",
                event = "model.call",
                outcome = "failed",
                error_kind = model_error_kind(error),
                duration_ms,
                "the Model call failed"
            ),
        });
        result
    }

    async fn chat_inner(&self, request: &ChatRequest<'_>) -> Result<ChatReply, ModelError> {
        let mut attempt = 0_u32;
        let mut reported = Usage::default();
        loop {
            match self.attempt(request).await {
                Ok(mut reply) => {
                    reply.usage += reported;
                    return Ok(reply);
                }
                Err(error) if error.retryable() && attempt + 1 < self.policy.max_attempts => {
                    crate::metrics::install()
                        .model_retry(protocol_label(request.protocol), model_error_kind(&error));
                    reported += error.usage().unwrap_or_default();
                    let delay = error.retry_after().unwrap_or_else(|| self.backoff(attempt));
                    tokio::time::sleep(delay.min(self.policy.max_delay)).await;
                    attempt += 1;
                }
                Err(error) => {
                    if reported == Usage::default() {
                        return Err(error);
                    }
                    return Err(ModelError::Retried {
                        usage: reported + error.usage().unwrap_or_default(),
                        source: Box::new(error),
                    });
                }
            }
        }
    }

    fn backoff(&self, attempt: u32) -> Duration {
        let base = self
            .policy
            .base_delay
            .saturating_mul(1_u32 << attempt.min(5));
        let factor = if self.policy.jitter {
            0.5 + rand::random::<f64>()
        } else {
            1.0
        };
        base.mul_f64(factor).min(self.policy.max_delay)
    }

    async fn attempt(&self, request: &ChatRequest<'_>) -> Result<ChatReply, ModelError> {
        // The mapping resolves before the call: a level the Model does not
        // offer, or a value its protocol cannot send, fails without asking the
        // Provider.
        let reasoning = resolve_thinking(request)?;
        match request.protocol {
            ProviderProtocol::ChatCompletions => self.chat_completions(request, &reasoning).await,
            ProviderProtocol::OpenAiResponses => self.openai_responses(request, &reasoning).await,
            ProviderProtocol::AnthropicMessages => {
                self.anthropic_messages(request, &reasoning).await
            }
        }
    }

    async fn chat_completions(
        &self,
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
            let content =
                message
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
        let response = send(self.http.post(url).bearer_auth(request.api_key).json(&body)).await?;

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

    async fn openai_responses(
        &self,
        request: &ChatRequest<'_>,
        reasoning: &Reasoning,
    ) -> Result<ChatReply, ModelError> {
        let url = format!("{}/responses", request.base_url.trim_end_matches('/'));
        let body = responses_body(request, reasoning);
        let response = send(self.http.post(url).bearer_auth(request.api_key).json(&body)).await?;

        read_responses_stream(response, request).await
    }

    async fn anthropic_messages(
        &self,
        request: &ChatRequest<'_>,
        reasoning: &Reasoning,
    ) -> Result<ChatReply, ModelError> {
        let url = format!("{}/messages", request.base_url.trim_end_matches('/'));
        let (body, thinking_budget) = anthropic_body(request, reasoning);
        let response = send(
            self.http
                .post(url)
                .header("x-api-key", request.api_key)
                .header("anthropic-version", ANTHROPIC_VERSION)
                .json(&body),
        )
        .await?;

        read_anthropic_stream(response, request, thinking_budget).await
    }
}

/// Sends a request, mapping a failed status to the shared error vocabulary.
async fn send(builder: reqwest::RequestBuilder) -> Result<reqwest::Response, ModelError> {
    let response = builder.send().await.map_err(|_| ModelError::Transport)?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let retry_after = retry_after(response.headers());
    let text = response.text().await.unwrap_or_default();
    Err(map_status(status, retry_after, &text))
}

/// The delay an HTTP response names, when it names one this client honors.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// The reasoning control one call sends.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Reasoning {
    /// Send no reasoning control.
    None,
    /// A textual effort value on an OpenAI protocol.
    Effort(String),
    /// A token budget on Anthropic Messages.
    Budget(u32),
}

impl Reasoning {
    /// The effort value this control sends on an OpenAI protocol.
    fn effort(&self) -> Option<String> {
        match self {
            Self::Effort(value) => Some(value.clone()),
            Self::None | Self::Budget(_) => None,
        }
    }
}

/// Resolves the Bot's level against the Model's mapping.
///
/// This is the one place a level becomes a wire value: a level the Model does
/// not offer, or a value the protocol cannot send, fails before the Provider
/// is called. A record written before mappings existed falls back to its
/// protocol's default table, which is what the adapters used to hardcode.
fn resolve_thinking(request: &ChatRequest<'_>) -> Result<Reasoning, ModelError> {
    let Some(level) = request.thinking else {
        return Ok(Reasoning::None);
    };
    let defaults;
    let mapping = match request.thinking_map {
        Some(mapping) => mapping,
        None => {
            defaults = Thinking::defaults(request.protocol);
            &defaults
        }
    };
    // `off` is a level like any other: the Model states whether it is offered,
    // and a mapping without it refuses the step before the Provider is called.
    let Some(option) = mapping.option(level) else {
        return Err(ModelError::Thinking(format!(
            "the Model does not accept the {level:?} thinking level"
        )));
    };
    if level == ThinkingLevel::Off {
        return Ok(Reasoning::None);
    }
    match option.api.as_ref() {
        None => Ok(Reasoning::None),
        Some(ThinkingApi::Text(value)) => match request.protocol {
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {
                Ok(Reasoning::Effort(value.clone()))
            }
            ProviderProtocol::AnthropicMessages => Err(ModelError::Thinking(
                "Anthropic Messages sends a token budget, not a text thinking value".to_owned(),
            )),
        },
        Some(ThinkingApi::Tokens(tokens)) => match request.protocol {
            ProviderProtocol::AnthropicMessages => Ok(Reasoning::Budget(*tokens)),
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {
                Err(ModelError::Thinking(
                    "an OpenAI protocol sends an effort value, not a token budget".to_owned(),
                ))
            }
        },
    }
}

/// The wire name of a Provider protocol, exactly as the surface serializes it.
fn protocol_wire(protocol: ProviderProtocol) -> String {
    match serde_json::to_value(protocol) {
        Ok(Value::String(wire)) => wire,
        _ => String::new(),
    }
}

/// The message a protocol's error payload carries.
fn provider_error(value: &Value, fallback: &str) -> String {
    value
        .pointer("/error/message")
        .or_else(|| value.pointer("/response/error/message"))
        .or_else(|| value.get("message"))
        .and_then(Value::as_str)
        .unwrap_or(fallback)
        .to_owned()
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

/// The loop's Model seam, backed by this adapter.
pub struct SpaceModel<'a> {
    client: &'a ModelClient,
    base_url: &'a str,
    api_key: &'a str,
    model: &'a str,
    provider: &'a str,
    protocol: ProviderProtocol,
    thinking: Option<Thinking>,
}

impl<'a> SpaceModel<'a> {
    /// Builds the adapter for one Provider and Model.
    #[must_use]
    pub fn new(
        client: &'a ModelClient,
        base_url: &'a str,
        api_key: &'a str,
        model: &'a str,
        provider: &'a str,
        protocol: ProviderProtocol,
        thinking: Option<Thinking>,
    ) -> Self {
        Self {
            client,
            base_url,
            api_key,
            model,
            provider,
            protocol,
            thinking,
        }
    }
}

impl neha_loop::Model for SpaceModel<'_> {
    // The trait promises a `Send` future; `async fn` would not state that.
    #[allow(clippy::manual_async_fn)]
    fn complete(
        &self,
        request: neha_loop::ModelRequest,
    ) -> impl std::future::Future<Output = Result<neha_loop::ModelReply, neha_loop::ModelFailure>> + Send
    {
        async move {
            let messages = request
                .messages
                .into_iter()
                .map(|message| {
                    let calls = message
                        .tool_calls
                        .into_iter()
                        .map(|call| ChatToolCall {
                            id: call.id,
                            name: call.name,
                            arguments: call.arguments,
                        })
                        .collect();
                    let role = match message.role {
                        neha_loop::Role::System => ChatRole::System,
                        neha_loop::Role::User => ChatRole::User,
                        neha_loop::Role::Assistant => ChatRole::Assistant,
                        neha_loop::Role::Tool => ChatRole::Tool,
                    };
                    ChatMessage {
                        role,
                        content: message.content,
                        tool_calls: calls,
                        tool_call_id: message.tool_call_id,
                        image: message.picture.map(|picture| ChatImage {
                            media_type: picture.media_type.to_owned(),
                            bytes: picture.bytes,
                        }),
                    }
                })
                .collect();
            let tools = request
                .tools
                .into_iter()
                .map(|tool| ChatTool {
                    name: tool.name,
                    description: tool.description,
                    parameters: tool.parameters,
                })
                .collect();
            let reply = self
                .client
                .chat(ChatRequest {
                    base_url: self.base_url,
                    api_key: self.api_key,
                    model: self.model,
                    provider: self.provider,
                    messages,
                    tools,
                    max_output: request.max_output,
                    protocol: self.protocol,
                    thinking: request.thinking,
                    thinking_map: self.thinking.as_ref(),
                    continuation: request.continuation,
                    allow_empty: request.allow_empty,
                })
                .await
                .map_err(|error| neha_loop::ModelFailure {
                    code: error.code(),
                    detail: error.to_string(),
                    usage: error.usage().unwrap_or_default(),
                    context_too_large: error.context_too_large(),
                })?;

            Ok(neha_loop::ModelReply {
                content: if reply.text.is_empty() {
                    None
                } else {
                    Some(reply.text)
                },
                tool_calls: reply
                    .tool_calls
                    .into_iter()
                    .map(|call| neha_loop::ToolCall {
                        id: call.id,
                        name: call.name,
                        arguments: call.arguments,
                    })
                    .collect(),
                usage: reply.usage,
                continuation: reply.continuation,
            })
        }
    }
}

fn map_status(
    status: reqwest::StatusCode,
    retry_after: Option<Duration>,
    body: &str,
) -> ModelError {
    match status.as_u16() {
        401 | 403 => ModelError::Unauthorized,
        429 => ModelError::RateLimited { retry_after },
        413 => ModelError::ContextTooLarge,
        500..=599 => ModelError::Server { retry_after },
        _ if body_says_input_too_long(body) => ModelError::ContextTooLarge,
        _ => ModelError::Request(body.to_owned()),
    }
}

/// The phrases a Provider uses for an input larger than its context.
///
/// Only these mean the request was too long. A rejected parameter that merely
/// mentions the context (`unsupported context parameter`) is a request error
/// and must not compact the conversation.
const INPUT_TOO_LONG_MARKERS: [&str; 6] = [
    "context_length_exceeded",
    "context length exceeded",
    "context_window_exceeded",
    "prompt is too long",
    "input is too long",
    "maximum context length",
];

/// Returns whether one error text names an input that is too long.
fn text_says_input_too_long(text: &str) -> bool {
    let text = text.to_lowercase();

    INPUT_TOO_LONG_MARKERS
        .iter()
        .any(|marker| text.contains(marker))
}

/// Returns the protocol-defined error strings of one error object.
///
/// A Provider error carries its meaning in `code`, `type`, and `message`.
/// Nothing else in the payload is read: unrelated data that happens to
/// contain one of the phrases must not change a run.
fn error_strings<'a>(value: &'a Value, base: &str) -> Vec<&'a str> {
    let Some(error) = value.pointer(base) else {
        return Vec::new();
    };

    ["code", "type", "message"]
        .iter()
        .filter_map(|field| error.get(*field).and_then(Value::as_str))
        .collect()
}

/// Returns whether one parsed Provider error names an input that is too long.
///
/// The fields read are the protocol's own: an HTTP error body's `error`
/// object, a Responses failure's `response.error`, and the zero-level error
/// object some protocols put the fields on.
fn says_input_too_long(value: &Value) -> bool {
    ["/error", "/response/error", ""].iter().any(|base| {
        error_strings(value, base)
            .iter()
            .any(|text| text_says_input_too_long(text))
    })
}

/// Parses one raw HTTP error body and reads only its protocol error fields.
fn body_says_input_too_long(body: &str) -> bool {
    serde_json::from_str::<Value>(body).is_ok_and(|value| says_input_too_long(&value))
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

/// A Model call failed.
/// Names a Provider protocol for a metric label.
fn protocol_label(protocol: ProviderProtocol) -> &'static str {
    match protocol {
        ProviderProtocol::ChatCompletions => "chat_completions",
        ProviderProtocol::OpenAiResponses => "openai_responses",
        ProviderProtocol::AnthropicMessages => "anthropic_messages",
    }
}

/// Names a Model failure without its display text, which can quote a
/// Provider body.
fn model_error_kind(error: &ModelError) -> &'static str {
    match error {
        ModelError::Unauthorized => "unauthorized",
        ModelError::RateLimited { .. } => "rate_limited",
        ModelError::ContextTooLarge => "context_too_large",
        ModelError::Server { .. } => "server",
        ModelError::Transport => "transport",
        ModelError::Empty => "empty",
        ModelError::StreamEnded { .. } => "stream_ended",
        ModelError::Truncated { .. } => "truncated",
        ModelError::Filtered { .. } => "filtered",
        ModelError::ProviderStream { .. } => "provider_stream",
        ModelError::Retried { .. } => "retried",
        ModelError::Protocol => "protocol",
        ModelError::Provider(_) => "provider",
        ModelError::Request(_) => "request",
        ModelError::Thinking(_) => "thinking",
    }
}

#[derive(Debug, Error)]
pub enum ModelError {
    /// The Provider's credential is not accepted.
    #[error("the Provider rejected the credential")]
    Unauthorized,
    /// The Provider asked the Space to slow down.
    #[error("the Provider rate-limited the call")]
    RateLimited {
        /// The delay the Provider named.
        retry_after: Option<Duration>,
    },
    /// The request is larger than the Model's context.
    #[error("the request is larger than the Model's context")]
    ContextTooLarge,
    /// The Provider failed.
    #[error("the Provider failed")]
    Server {
        /// The delay the Provider named.
        retry_after: Option<Duration>,
    },
    /// The connection failed.
    #[error("the Provider could not be reached")]
    Transport,
    /// The reply was empty.
    #[error("the Model returned an empty reply")]
    Empty,
    /// The provider stream ended before it said the reply was complete.
    #[error("the Provider closed the stream before the reply was complete")]
    StreamEnded {
        /// The usage it reported before it ended.
        usage: Usage,
    },
    /// The provider cut the reply at its output limit.
    #[error("the Provider cut the reply at its output limit")]
    Truncated {
        /// The usage it reported.
        usage: Usage,
    },
    /// The provider filtered the reply.
    #[error("the Provider filtered the reply")]
    Filtered {
        /// The usage it reported.
        usage: Usage,
    },
    /// The Provider reported a failure inside the stream.
    #[error("the Provider reported an error: {message}")]
    ProviderStream {
        /// What the Provider said.
        message: String,
        /// The usage it reported before the failure.
        usage: Usage,
        /// Whether the Provider's error looks transient.
        retryable: bool,
    },
    /// The call failed after earlier attempts reported usage.
    #[error("{source}")]
    Retried {
        /// The usage every attempt reported.
        usage: Usage,
        /// The failure that ended the call.
        source: Box<ModelError>,
    },
    /// The Provider's stream did not fit the protocol.
    #[error("the Provider's reply did not fit the protocol")]
    Protocol,
    /// The Provider reported an error in the stream.
    #[error("the Provider reported an error: {0}")]
    Provider(String),
    /// The request itself was rejected.
    #[error("the Provider rejected the request: {0}")]
    Request(String),
    /// The Model's thinking mapping cannot serve the step, so nothing is sent.
    #[error("the Model cannot serve this thinking level: {0}")]
    Thinking(String),
}

impl ModelError {
    /// Returns whether retrying the step can help.
    #[must_use]
    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. }
                | Self::Server { .. }
                | Self::Transport
                | Self::Empty
                | Self::StreamEnded { .. }
                | Self::ProviderStream {
                    retryable: true,
                    ..
                }
        )
    }

    /// Returns the delay the Provider asked for, when it named one.
    #[must_use]
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::RateLimited { retry_after } | Self::Server { retry_after } => *retry_after,
            Self::Retried { source, .. } => source.retry_after(),
            _ => None,
        }
    }

    /// Returns the usage the Provider reported for a failed call.
    #[must_use]
    pub fn usage(&self) -> Option<Usage> {
        match self {
            Self::StreamEnded { usage }
            | Self::Truncated { usage }
            | Self::Filtered { usage }
            | Self::ProviderStream { usage, .. }
            | Self::Retried { usage, .. } => Some(*usage),
            _ => None,
        }
    }

    /// Returns whether the Provider said the request was larger than the
    /// Model's context.
    #[must_use]
    pub fn context_too_large(&self) -> bool {
        match self {
            Self::ContextTooLarge => true,
            Self::Retried { source, .. } => source.context_too_large(),
            _ => false,
        }
    }

    /// Returns the command-surface code for this failure.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Unauthorized => ErrorCode::Unauthorized,
            Self::RateLimited { .. } => ErrorCode::RateLimited,
            Self::Server { .. }
            | Self::Transport
            | Self::StreamEnded { .. }
            | Self::ProviderStream { .. } => ErrorCode::Unavailable,
            Self::Retried { source, .. } => source.code(),
            Self::ContextTooLarge
            | Self::Empty
            | Self::Protocol
            | Self::Truncated { .. }
            | Self::Filtered { .. }
            | Self::Provider(_)
            | Self::Request(_)
            | Self::Thinking(_) => ErrorCode::InvalidArgument,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::body::Body;
    use axum::http::{HeaderMap, StatusCode, header::CONTENT_TYPE};
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use serde_json::json;
    use tokio::net::TcpListener;

    use super::{
        ChatImage, ChatMessage, ChatRequest, ChatRole, ChatTool, ChatToolCall, ModelClient,
        ModelError, ProviderProtocol, Thinking, ThinkingApi, ThinkingLevel, Usage, image_data_url,
        map_status, says_input_too_long, tool_picture_text,
    };
    use neha::surface::ThinkingOption;

    async fn provider(app: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        (format!("http://{addr}/v1"), task)
    }

    fn request(base_url: &str, api_key: &'static str) -> ChatRequest<'static> {
        let base: &'static str = Box::leak(base_url.to_owned().into_boxed_str());

        ChatRequest {
            base_url: base,
            api_key,
            model: "test-model",
            provider: "test-provider",
            tools: Vec::new(),
            messages: vec![
                ChatMessage::new(ChatRole::System, "be brief"),
                ChatMessage::new(ChatRole::User, "hello"),
            ],
            max_output: 128,
            protocol: ProviderProtocol::ChatCompletions,
            thinking: None,
            thinking_map: None,
            continuation: None,
            allow_empty: false,
        }
    }

    /// A mapping a test binds to a request, kept for the request's lifetime.
    fn mapping(levels: &[(ThinkingLevel, Option<ThinkingApi>)]) -> &'static Thinking {
        let thinking = Thinking {
            levels: levels
                .iter()
                .map(|(level, api)| ThinkingOption {
                    level: *level,
                    api: api.clone(),
                })
                .collect(),
        };
        Box::leak(Box::new(thinking))
    }

    type Recorded = Arc<std::sync::Mutex<Vec<serde_json::Value>>>;

    fn recorder() -> Recorded {
        Arc::new(std::sync::Mutex::new(Vec::new()))
    }

    fn record(recorded: &Recorded, body: &[u8]) {
        recorded
            .lock()
            .unwrap()
            .push(serde_json::from_slice(body).unwrap());
    }

    fn bodies(recorded: &Recorded) -> Vec<serde_json::Value> {
        recorded.lock().unwrap().clone()
    }

    fn sse(events: &[serde_json::Value]) -> String {
        let mut body = String::new();
        for event in events {
            body.push_str("data: ");
            body.push_str(&event.to_string());
            body.push_str("\n\n");
        }
        body
    }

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

    fn wire(protocol: ProviderProtocol) -> String {
        serde_json::to_value(protocol)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn event_stream(body: impl Into<String>) -> Response {
        Response::builder()
            .header(CONTENT_TYPE, "text/event-stream")
            .body(Body::from(body.into()))
            .unwrap()
    }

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
        request.tools = vec![super::ChatTool {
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
    async fn a_stream_that_ends_early_is_retried_and_never_released() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
                        ))
                        .unwrap()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let error = client.chat(request(&base, "sk-test")).await;

        assert!(matches!(error, Err(ModelError::StreamEnded { .. })));
        assert_eq!(attempts.load(Ordering::SeqCst), 5);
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
    async fn a_retry_keeps_the_usage_of_every_attempt() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    let attempt = seen.fetch_add(1, Ordering::SeqCst);
                    let body = if attempt == 0 {
                        concat!(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
                            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":40,\"completion_tokens\":12}}\n\n",
                        )
                    } else {
                        concat!(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"complete\"}}]}\n\n",
                            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":2}}\n\n",
                            "data: [DONE]\n\n",
                        )
                    };
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(body))
                        .unwrap()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let reply = client.chat(request(&base, "sk-test")).await.unwrap();

        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(reply.text, "complete");
        assert_eq!(reply.usage.uncached_input, 48);
        assert_eq!(reply.usage.output, 14);
        task.abort();
    }

    #[tokio::test]
    async fn maps_an_unauthorized_reply() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async { (StatusCode::UNAUTHORIZED, "no") }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let error = client.chat(request(&base, "sk-test")).await.unwrap_err();

        assert!(matches!(error, ModelError::Unauthorized));
        assert_eq!(error.code(), neha::error::ErrorCode::Unauthorized);
        task.abort();
    }

    #[tokio::test]
    async fn a_transient_failure_is_retried_once() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"retried\"}}]}\n\n",
            "data: [DONE]\n\n",
        );
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                        return (StatusCode::INTERNAL_SERVER_ERROR, "later").into_response();
                    }
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(sse))
                        .unwrap()
                        .into_response()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let reply = client.chat(request(&base, "sk-test")).await.unwrap();

        assert_eq!(reply.text, "retried");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[tokio::test]
    async fn an_empty_reply_is_retried() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"second\"}}]}\n\n",
            "data: [DONE]\n\n",
        );
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    let attempt = seen.fetch_add(1, Ordering::SeqCst);
                    let body = if attempt == 0 {
                        "data: [DONE]\n\n"
                    } else {
                        sse
                    };
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(body))
                        .unwrap()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let reply = client.chat(request(&base, "sk-test")).await.unwrap();

        assert_eq!(reply.text, "second");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[tokio::test]
    async fn a_five_hundred_with_retry_after_is_retried_immediately() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"recovered\"}}]}\n\n",
            "data: [DONE]\n\n",
        );
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            [(axum::http::header::RETRY_AFTER, "0")],
                            "later",
                        )
                            .into_response();
                    }
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(sse))
                        .unwrap()
                        .into_response()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let reply = client.chat(request(&base, "sk-test")).await.unwrap();

        assert_eq!(reply.text, "recovered");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[tokio::test]
    async fn a_rate_limit_stops_after_five_attempts() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(axum::http::header::RETRY_AFTER, "0")],
                        "slow down",
                    )
                        .into_response()
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let error = client.chat(request(&base, "sk-test")).await.unwrap_err();

        assert!(matches!(
            error,
            ModelError::RateLimited {
                retry_after: Some(_)
            }
        ));
        assert_eq!(error.code(), neha::error::ErrorCode::RateLimited);
        assert_eq!(attempts.load(Ordering::SeqCst), 5);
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
    async fn openai_responses_streams_text_and_tool_calls_with_reasoning() {
        use axum::body::Bytes;
        use axum::extract::OriginalUri;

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
        use axum::body::Bytes;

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

    #[test]
    fn only_an_input_too_long_error_compacts() {
        let too_large = |body: &str| {
            matches!(
                map_status(reqwest::StatusCode::BAD_REQUEST, None, body),
                ModelError::ContextTooLarge
            )
        };
        // An explicit too-long status or code is the context limit.
        assert!(matches!(
            map_status(reqwest::StatusCode::PAYLOAD_TOO_LARGE, None, ""),
            ModelError::ContextTooLarge
        ));
        assert!(too_large(r#"{"error":{"code":"context_length_exceeded"}}"#));
        assert!(too_large(
            r#"{"error":{"message":"the prompt is too long"}}"#
        ));
        assert!(too_large(
            r#"{"error":{"message":"input is too long for this model"}}"#
        ));
        assert!(too_large(
            r#"{"error":{"message":"maximum context length is 128000 tokens"}}"#
        ));
        // A rejected parameter that merely mentions the context is a request
        // error: it must not compact the conversation.
        assert!(!too_large(
            r#"{"error":{"message":"unsupported context parameter"}}"#
        ));
        assert!(matches!(
            map_status(
                reqwest::StatusCode::BAD_REQUEST,
                None,
                r#"{"error":{"message":"unsupported context parameter"}}"#
            ),
            ModelError::Request(_)
        ));
        assert!(!says_input_too_long(
            &json!({"error": {"message": "the request is fine"}})
        ));
        // Unrelated data that mentions the phrase is not an error field.
        assert!(!says_input_too_long(&json!({
            "error": {"code": "invalid_api_key", "message": "invalid API key"},
            "metadata": {"test_case": "context_length_exceeded"},
        })));
        assert!(says_input_too_long(&json!({
            "error": {"code": "context_length_exceeded"},
        })));
    }

    /// One SSE reply for a scripted Provider.
    fn sse_reply(app: Router, protocol: ProviderProtocol, body: String) -> Router {
        let route = match protocol {
            ProviderProtocol::ChatCompletions => "/v1/chat/completions",
            ProviderProtocol::OpenAiResponses => "/v1/responses",
            ProviderProtocol::AnthropicMessages => "/v1/messages",
        };
        let body = Arc::new(body);
        app.route(
            route,
            post(move || {
                let body = Arc::clone(&body);
                async move { event_stream((*body).clone()) }
            }),
        )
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
    async fn a_level_or_value_the_model_cannot_serve_fails_before_the_call() {
        use axum::body::Bytes;

        let client = ModelClient::fast_retry().unwrap();

        // The mapping does not offer the level. These are local refusals: the
        // Space never sends a request, and the failure does not blame the
        // Provider for it.
        let mut missing = request("http://127.0.0.1:1/v1", "sk-test");
        missing.thinking = Some(ThinkingLevel::High);
        missing.thinking_map = Some(mapping(&[(
            ThinkingLevel::Low,
            Some(ThinkingApi::Text("low".to_owned())),
        )]));
        let error = client.chat(missing).await.unwrap_err();
        assert!(matches!(error, ModelError::Thinking(_)));
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
        assert!(
            !error.to_string().contains("Provider rejected"),
            "a local refusal does not say the Provider rejected it: {error}"
        );

        // The value is a budget, which Chat Completions cannot send.
        let mut tokens = request("http://127.0.0.1:1/v1", "sk-test");
        tokens.thinking = Some(ThinkingLevel::High);
        tokens.thinking_map = Some(mapping(&[(
            ThinkingLevel::High,
            Some(ThinkingApi::Tokens(2048)),
        )]));
        assert!(matches!(
            client.chat(tokens).await.unwrap_err(),
            ModelError::Thinking(_)
        ));

        // The value is text, which Anthropic Messages cannot send.
        let mut text = request("http://127.0.0.1:1/v1", "sk-test");
        text.protocol = ProviderProtocol::AnthropicMessages;
        text.thinking = Some(ThinkingLevel::High);
        text.thinking_map = Some(mapping(&[(
            ThinkingLevel::High,
            Some(ThinkingApi::Text("high".to_owned())),
        )]));
        assert!(matches!(
            client.chat(text).await.unwrap_err(),
            ModelError::Thinking(_)
        ));

        // `off` is a level too: a mapping that does not offer it refuses the
        // step before any Provider call.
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
        let mut off = request(&base, "sk-test");
        off.thinking = Some(ThinkingLevel::Off);
        off.thinking_map = Some(mapping(&[(
            ThinkingLevel::High,
            Some(ThinkingApi::Text("high".to_owned())),
        )]));
        let error = client.chat(off).await.unwrap_err();
        assert!(matches!(error, ModelError::Thinking(_)));
        assert!(
            error.to_string().contains("Off"),
            "the refusal names the level: {error}"
        );
        assert!(
            bodies(&recorded).is_empty(),
            "no Provider request is made for a refused level"
        );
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

    /// The picture one tool result carries in the golden request tests.
    fn tool_image() -> ChatImage {
        ChatImage {
            media_type: "image/jpeg".to_owned(),
            bytes: vec![0xff, 0xd8, 0xff, 0xd9],
        }
    }

    /// The tool result every golden request sends: its text and one picture.
    fn screenshot_result(image: ChatImage) -> ChatMessage {
        ChatMessage::tool_result_with_image("call_1", "screenshot 1280x800 (4 bytes)", image)
    }

    /// The assistant turn the golden requests answer with their tool call.
    fn screenshot_call() -> ChatMessage {
        ChatMessage::assistant_calls(
            None,
            vec![ChatToolCall {
                id: "call_1".to_owned(),
                name: "screenshot".to_owned(),
                arguments: "{}".to_owned(),
            }],
        )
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

    #[tokio::test]
    async fn responses_sends_a_tool_results_picture_as_input_image() {
        use axum::body::Bytes;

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
