//! The built-in loop's Model seam.
//!
//! This module translates the loop's provider-neutral vocabulary to the shared
//! Model vocabulary and owns no protocol or retry rules.

use std::sync::Arc;

use neha::usage::ProviderScope;

use neha::billing::{DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE, UsageMeter};
use neha::model::RunFailureCode;

use super::{
    ChatImage, ChatMessage, ChatRequest, ChatRole, ChatTool, ChatToolCall, ModelClient, ModelError,
    ProviderProtocol, TextDeltaSink, Thinking,
};

/// The loop's Model seam, backed by this adapter.
pub struct SpaceModel<'a> {
    client: &'a ModelClient,
    base_url: &'a str,
    api_key: &'a str,
    model: &'a str,
    provider: &'a str,
    /// The Provider's vendor id, used for vendor-native web-search capabilities.
    vendor: Option<&'a str>,
    provider_scope: ProviderScope,
    protocol: ProviderProtocol,
    thinking: Option<Thinking>,
    /// Whether this Model accepts image input. The adapter is the last boundary
    /// before a Provider request, so it owns the capability check for live and
    /// replayed tool pictures alike.
    reads_images: bool,
    budget: Option<&'a (dyn Fn() -> Result<(), String> + Send + Sync + 'a)>,
    abort: Option<&'a (dyn Fn() -> Result<(), String> + Send + Sync + 'a)>,
    /// The caller's cancellation signal behind `abort`, when it has one.
    abort_watch: Option<tokio::sync::watch::Receiver<bool>>,
    meter: Option<Arc<dyn UsageMeter>>,
    /// The stable cache-affinity key this Conversation sends.
    cache_key: Option<String>,
    /// The sink that hears this call's text while it streams, if the caller
    /// speaks the reply aloud.
    text_delta: Option<TextDeltaSink>,
    /// Tells the caller a retry starts the reply over.
    text_restart: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Called for each Provider attempt that answered HTTP 429.
    rate_limit: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Called once per Provider attempt when the first streaming content
    /// delta (text, thinking, or tool call) arrives.
    first_stream_delta: Option<Arc<dyn Fn() + Send + Sync>>,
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
            vendor: None,
            provider_scope: ProviderScope::Space,
            protocol,
            thinking,
            // Preserve the adapter's original pass-through behavior for callers
            // that do not state a capability. Run construction opts in to the
            // resolved Model capability explicitly.
            reads_images: true,
            budget: None,
            abort: None,
            abort_watch: None,
            meter: None,
            cache_key: None,
            text_delta: None,
            text_restart: None,
            rate_limit: None,
            first_stream_delta: None,
        }
    }

    /// Registers the sink that receives each non-empty text increment of this
    /// call's reply as the Provider streams it.
    ///
    /// Only a caller that speaks the reply aloud while it arrives registers a
    /// sink; a text Chat passes `None` or nothing, and its reply stays whole.
    #[must_use]
    pub fn with_text_delta(mut self, sink: Option<TextDeltaSink>) -> Self {
        self.text_delta = sink;
        self
    }

    /// Registers the callback that hears, before a retry, that the reply
    /// starts over because the failed attempt had already streamed text.
    #[must_use]
    pub fn with_text_restart(mut self, restart: Option<Arc<dyn Fn() + Send + Sync>>) -> Self {
        self.text_restart = restart;
        self
    }

    /// Reports each Provider attempt that answered HTTP 429.
    #[must_use]
    pub fn with_rate_limit_sink(mut self, sink: Option<Arc<dyn Fn() + Send + Sync>>) -> Self {
        self.rate_limit = sink;
        self
    }

    /// Reports the first streaming content delta of each Provider attempt.
    #[must_use]
    pub fn with_first_stream_delta_sink(
        mut self,
        sink: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        self.first_stream_delta = sink;
        self
    }

    /// States whether this Model accepts image input.
    #[must_use]
    pub fn with_reads_images(mut self, reads_images: bool) -> Self {
        self.reads_images = reads_images;
        self
    }

    /// States whether this Provider is Deployment-, Space-, or Personal-scoped.
    #[must_use]
    pub fn with_provider_scope(mut self, scope: ProviderScope) -> Self {
        self.provider_scope = scope;
        self
    }

    /// Names the Provider vendor for vendor-native web-search capability checks.
    #[must_use]
    pub fn with_vendor(mut self, vendor: Option<&'a str>) -> Self {
        self.vendor = vendor;
        self
    }

    /// Checks the Run budget before every Provider attempt, including retries.
    #[must_use]
    pub fn with_budget_guard(
        mut self,
        guard: &'a (dyn Fn() -> Result<(), String> + Send + Sync + 'a),
    ) -> Self {
        self.budget = Some(guard);
        self
    }

    /// Aborts a streaming Provider attempt when this guard refuses.
    #[must_use]
    pub fn with_abort_guard(
        mut self,
        guard: &'a (dyn Fn() -> Result<(), String> + Send + Sync + 'a),
    ) -> Self {
        self.abort = Some(guard);
        self
    }

    /// Supplies the cancellation signal behind the abort guard.
    ///
    /// The abort guard stays authoritative for the outcome; the signal only
    /// wakes an in-flight attempt as soon as the caller cancels instead of
    /// waiting for the guard poll.
    #[must_use]
    pub fn with_abort_watch(mut self, watch: tokio::sync::watch::Receiver<bool>) -> Self {
        self.abort_watch = Some(watch);
        self
    }

    /// Attaches an authoritative UsageMeter for per-step quota checks and billing.
    #[must_use]
    pub fn with_usage_meter(mut self, meter: Arc<dyn UsageMeter>) -> Self {
        self.meter = Some(meter);
        self
    }

    /// Sends one stable cache-affinity key across this Conversation's calls.
    ///
    /// The key names no User text; the Run derives it from the Bot, the Chat,
    /// and the Thread, so every step and every later Run in the same place
    /// keeps the Provider-side cache routed the same way.
    #[must_use]
    pub fn with_cache_key(mut self, cache_key: Option<String>) -> Self {
        self.cache_key = cache_key;
        self
    }
}

/// Allowlist of typed `ModelError` variants that are safe to surface verbatim
/// to Space Users when a Deployment hosted Model fails. Every other variant
/// (upstream auth, billing, rate limit, provider body, transport, stream) is
/// replaced with `DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE` so raw Operator keys,
/// org IDs, or billing balances can never leak.
fn is_safe_deployment_model_error(error: &ModelError) -> bool {
    match error {
        ModelError::ContextTooLarge
        | ModelError::Truncated { .. }
        | ModelError::Filtered { .. }
        | ModelError::BudgetExceeded(_)
        | ModelError::QuotaExceeded(_)
        | ModelError::Thinking(_) => true,
        ModelError::Retried { source, .. } => is_safe_deployment_model_error(source),
        ModelError::Unauthorized { .. }
        | ModelError::RateLimited { .. }
        | ModelError::Server { .. }
        | ModelError::Transport { .. }
        | ModelError::StreamEnded { .. }
        | ModelError::ProviderStream { .. }
        | ModelError::Empty { .. }
        | ModelError::Protocol { .. }
        | ModelError::Provider(_)
        | ModelError::Request { .. } => false,
    }
}

/// Names the stable failure class a client can localize for one Model error.
fn run_failure_code(error: &ModelError) -> Option<RunFailureCode> {
    match error {
        ModelError::Retried { source, .. } => run_failure_code(source),
        ModelError::Truncated { .. } => Some(RunFailureCode::Truncated),
        ModelError::Filtered { .. } => Some(RunFailureCode::Filtered),
        ModelError::StreamEnded { .. } => Some(RunFailureCode::StreamEnded),
        ModelError::Empty { .. } => Some(RunFailureCode::EmptyReply),
        ModelError::ContextTooLarge => Some(RunFailureCode::ContextTooLong),
        ModelError::RateLimited { .. } => Some(RunFailureCode::RateLimited),
        ModelError::Unauthorized { .. } => Some(RunFailureCode::AuthFailed),
        ModelError::Server { .. }
        | ModelError::Transport { .. }
        | ModelError::ProviderStream { .. }
        | ModelError::Protocol { .. }
        | ModelError::Provider(_) => Some(RunFailureCode::ProviderUnavailable),
        ModelError::Request { .. } => Some(RunFailureCode::RequestRejected),
        ModelError::BudgetExceeded(_) => Some(RunFailureCode::BudgetExceeded),
        ModelError::QuotaExceeded(_) => Some(RunFailureCode::QuotaExceeded),
        ModelError::Thinking(_) => None,
    }
}

/// Returns the plain text a truncated reply generated, if it generated any.
fn truncated_text(error: &ModelError) -> Option<String> {
    match error {
        ModelError::Truncated { partial_text, .. } => partial_text.clone(),
        ModelError::Retried { source, .. } => truncated_text(source),
        _ => None,
    }
}

/// Returns whether a truncated reply cut off a tool call.
fn truncated_tool_call(error: &ModelError) -> bool {
    match error {
        ModelError::Truncated {
            truncated_tool_call,
            ..
        } => *truncated_tool_call,
        ModelError::Retried { source, .. } => truncated_tool_call(source),
        _ => false,
    }
}

/// Returns the name of the tool whose call a truncated reply cut off, when the
/// protocol received it before the output limit.
fn truncated_tool_name(error: &ModelError) -> Option<String> {
    match error {
        ModelError::Truncated {
            truncated_tool_name,
            ..
        } => truncated_tool_name.clone(),
        ModelError::Retried { source, .. } => truncated_tool_name(source),
        _ => None,
    }
}

/// Returns the plain-text reasoning a truncated reply had produced, if the
/// Provider reported any, with the caller's API key stripped the same way a
/// failure detail is cleaned. A text that still names the key is dropped.
fn truncated_reasoning(error: &ModelError, secrets: &neha::redact::SecretSet) -> Option<Box<str>> {
    let reasoning = match error {
        ModelError::Truncated {
            partial_reasoning, ..
        } => partial_reasoning.clone(),
        ModelError::Retried { source, .. } => return truncated_reasoning(source, secrets),
        _ => None,
    }?;
    let scrubbed = secrets.scrub_text(&reasoning);
    (!secrets.contains_unredacted_in_text(&scrubbed)).then(|| scrubbed.into_boxed_str())
}

impl neha::model::Model for SpaceModel<'_> {
    // The trait promises a `Send` future; `async fn` would not state that.
    #[allow(clippy::manual_async_fn)]
    fn complete(
        &self,
        request: neha::model::ModelRequest,
    ) -> impl std::future::Future<
        Output = Result<neha::model::ModelReply, neha::model::ModelFailure>,
    > + Send {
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
                        neha::model::Role::System => ChatRole::System,
                        neha::model::Role::User => ChatRole::User,
                        neha::model::Role::Assistant => ChatRole::Assistant,
                        neha::model::Role::Tool => ChatRole::Tool,
                    };
                    let (content, images) = if message.pictures.is_empty() {
                        (message.content, Vec::new())
                    } else if self.reads_images {
                        (
                            message.content,
                            message
                                .pictures
                                .into_iter()
                                .map(|picture| ChatImage {
                                    media_type: picture.media_type.to_owned(),
                                    bytes: picture.bytes,
                                })
                                .collect(),
                        )
                    } else {
                        // Every dropped picture earns the same single note: a
                        // turn with six pictures does not repeat it six times.
                        let content =
                            Some(neha::model::non_vision_content(message.content.as_deref()));
                        (content, Vec::new())
                    };
                    ChatMessage {
                        role,
                        content,
                        tool_calls: calls,
                        tool_call_id: message.tool_call_id,
                        images,
                        continuation: message.continuation,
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
            let request = ChatRequest {
                base_url: self.base_url,
                api_key: self.api_key,
                model: self.model,
                provider: self.provider,
                vendor: self.vendor,
                provider_scope: self.provider_scope,
                messages,
                tools,
                max_output: request.max_output,
                protocol: self.protocol,
                thinking: request.thinking,
                thinking_map: self.thinking.as_ref(),
                explicit_reasoning_effort: None,
                continuation: request.continuation,
                allow_empty: request.allow_empty,
                cache_key: self.cache_key.clone(),
                disable_tools: request.disable_tools,
                native_web_search: request.native_web_search,
                static_system_bytes: request.static_system_bytes,
                on_text_delta: self.text_delta.clone(),
                on_text_restart: self.text_restart.clone(),
                on_rate_limit: self.rate_limit.clone(),
                on_first_stream_delta: self.first_stream_delta.clone(),
            };
            let meter_ref = self.meter.as_deref();
            let outcome = self
                .client
                .chat_with_controls_and_abort_watch(
                    request,
                    self.budget,
                    self.abort,
                    self.abort_watch.clone(),
                    meter_ref,
                )
                .await;
            let reply = match outcome {
                Ok(reply) => reply,
                Err(error) => {
                    let failure_usage = error.usage().unwrap_or_default();
                    let raw_detail = error.to_string();
                    let key_secrets = if self.api_key.is_empty() {
                        neha::redact::SecretSet::empty()
                    } else {
                        neha::redact::SecretSet::single(self.api_key)
                    };
                    let scrubbed_detail = {
                        let scrubbed = key_secrets.scrub_text(&raw_detail);
                        if key_secrets.contains_unredacted_in_text(&scrubbed) {
                            "the Model provider returned an error".to_owned()
                        } else {
                            scrubbed
                        }
                    };
                    let is_deployment = self.provider_scope == ProviderScope::Deployment
                        || self
                            .meter
                            .as_ref()
                            .is_some_and(|meter| meter.scope() == ProviderScope::Deployment);
                    let (code, detail) = if is_deployment && !is_safe_deployment_model_error(&error)
                    {
                        let safe_log = neha::diagnostics::scrub_error(&scrubbed_detail);
                        tracing::warn!(
                            target: "neha::billing",
                            event = "billing.deployment_upstream_error",
                            upstream_code = error.code().as_str(),
                            upstream_detail = %safe_log,
                            "sanitized upstream Deployment hosted Model error"
                        );
                        (
                            neha::error::ErrorCode::Unavailable,
                            DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE.to_owned(),
                        )
                    } else {
                        (error.code(), scrubbed_detail)
                    };
                    // A sanitized Deployment failure names no upstream class:
                    // the User can only retry or ask the Operator, whatever
                    // the hidden upstream cause was.
                    let error_code = if is_deployment && !is_safe_deployment_model_error(&error) {
                        Some(RunFailureCode::ProviderUnavailable)
                    } else {
                        run_failure_code(&error)
                    };
                    return Err(neha::model::ModelFailure {
                        code,
                        detail,
                        partial_text: truncated_text(&error),
                        error_code,
                        usage: Box::new(failure_usage),
                        context_too_large: error.context_too_large(),
                        budget_exceeded: error.is_budget_exceeded(),
                        truncated_tool_call: truncated_tool_call(&error),
                        truncated_tool_name: truncated_tool_name(&error),
                        partial_reasoning: truncated_reasoning(&error, &key_secrets),
                    });
                }
            };

            Ok(neha::model::ModelReply {
                content: if reply.text.is_empty() {
                    None
                } else {
                    Some(reply.text)
                },
                reasoning: reply.reasoning,
                tool_calls: reply
                    .tool_calls
                    .into_iter()
                    .map(|call| neha::model::ToolCall {
                        id: call.id,
                        name: call.name,
                        arguments: call.arguments,
                    })
                    .collect(),
                usage: reply.usage,
                continuation: reply.continuation,
                web_activities: reply.web_activities,
            })
        }
    }

    fn reset_text_stream(&self) {
        if let Some(restart) = &self.text_restart {
            restart();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::body::Bytes;
    use axum::routing::post;
    use neha::computer::Picture;
    use neha::model::{Message, ModelRequest, ToolCall};

    use super::SpaceModel;
    use crate::tests::{bodies, event_stream, provider, record, recorder};
    use crate::{ModelClient, ProviderProtocol};

    fn request() -> ModelRequest {
        ModelRequest {
            messages: vec![
                Message::assistant_with_calls(
                    None,
                    vec![ToolCall {
                        id: "call-1".to_owned(),
                        name: "read_file".to_owned(),
                        arguments: r#"{"path":"photo.png"}"#.to_owned(),
                    }],
                ),
                Message::tool_result_with_picture(
                    "call-1",
                    "image: photo.png (PNG, 2x2, 80 bytes)",
                    Some(Picture {
                        media_type: "image/jpeg",
                        bytes: vec![0xff, 0xd8, 0xff, 0xd9].into(),
                        width: 2,
                        height: 2,
                        display_width: 2,
                        display_height: 2,
                    }),
                ),
            ],
            tools: Vec::new(),
            max_output: Some(128),
            thinking: None,
            continuation: None,
            allow_empty: false,
            disable_tools: false,
            native_web_search: None,
            static_system_bytes: None,
        }
    }

    #[tokio::test]
    async fn a_non_vision_model_gets_text_and_a_vision_model_gets_the_picture() {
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

        // The third request is the same tool result replayed from a record.
        // Live and replay both cross this adapter, so both get the same
        // capability decision and the same actionable text.
        for reads_images in [true, false, false] {
            let model = SpaceModel::new(
                &client,
                &base,
                "sk-test",
                "test-model",
                "test-provider",
                ProviderProtocol::ChatCompletions,
                None,
            )
            .with_reads_images(reads_images);
            neha::model::Model::complete(&model, request())
                .await
                .unwrap();
        }

        let requests = bodies(&recorded);
        assert_eq!(requests.len(), 3);
        let vision = requests[0].to_string();
        assert!(vision.contains("image_url"), "{vision}");
        assert_eq!(
            requests[0]["messages"][1]["content"],
            "image: photo.png (PNG, 2x2, 80 bytes)"
        );
        for replayed in [false, true] {
            let request = &requests[if replayed { 2 } else { 1 }];
            let text_only = request.to_string();
            assert!(!text_only.contains("image_url"), "{text_only}");
            assert_eq!(request["messages"].as_array().unwrap().len(), 2);
            assert_eq!(
                request["messages"][1]["content"],
                "image: photo.png (PNG, 2x2, 80 bytes)\n[this Model does not read images]",
                "live={}",
                !replayed
            );
        }
        task.abort();
    }

    #[tokio::test]
    async fn a_non_vision_model_drops_every_picture_and_notes_once() {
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
        let picture = || Picture {
            media_type: "image/jpeg",
            bytes: vec![0xff, 0xd8, 0xff, 0xd9].into(),
            width: 2,
            height: 2,
            display_width: 2,
            display_height: 2,
        };
        let request = ModelRequest {
            messages: vec![
                Message::user("see these").with_pictures(vec![picture(), picture(), picture()]),
                Message::assistant_with_calls(
                    None,
                    vec![ToolCall {
                        id: "call-1".to_owned(),
                        name: "screenshot".to_owned(),
                        arguments: "{}".to_owned(),
                    }],
                ),
                Message::tool_result_with_picture("call-1", "two shots", Some(picture()))
                    .with_pictures(vec![picture(), picture()]),
            ],
            tools: Vec::new(),
            max_output: Some(128),
            thinking: None,
            continuation: None,
            allow_empty: false,
            disable_tools: false,
            native_web_search: None,
            static_system_bytes: None,
        };

        for reads_images in [true, false] {
            let model = SpaceModel::new(
                &client,
                &base,
                "sk-test",
                "test-model",
                "test-provider",
                ProviderProtocol::ChatCompletions,
                None,
            )
            .with_reads_images(reads_images);
            neha::model::Model::complete(&model, request.clone())
                .await
                .unwrap();
        }

        let requests = bodies(&recorded);
        let vision = requests[0].to_string();
        assert_eq!(
            requests[0]["messages"][0]["content"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
        assert_eq!(requests[0]["messages"].as_array().unwrap().len(), 4);
        assert!(vision.contains("image_url"), "{vision}");

        let text_only = requests[1].to_string();
        assert!(!text_only.contains("image_url"), "{text_only}");
        assert_eq!(
            requests[1]["messages"][0]["content"], "see these\n[this Model does not read images]",
            "a turn with several pictures gets one note"
        );
        assert_eq!(
            requests[1]["messages"][2]["content"],
            "two shots\n[this Model does not read images]"
        );
        task.abort();
    }

    #[tokio::test]
    async fn complete_maps_reasoning_into_the_loop_reply() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                event_stream(concat!(
                    "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking\",\"content\":\"ok\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ))
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let model = SpaceModel::new(
            &client,
            &base,
            "sk-test",
            "test-model",
            "test-provider",
            ProviderProtocol::ChatCompletions,
            None,
        );

        let reply = neha::model::Model::complete(&model, request())
            .await
            .unwrap();

        assert_eq!(reply.content.as_deref(), Some("ok"));
        let reasoning = reply.reasoning.expect("reasoning is mapped");
        assert_eq!(reasoning.text.as_deref(), Some("thinking"));
        assert!(!reasoning.redacted);
        task.abort();
    }

    #[test]
    fn deployment_scope_sanitizes_typed_upstream_errors_by_allowlist() {
        use super::is_safe_deployment_model_error;
        use crate::ModelError;

        assert!(is_safe_deployment_model_error(&ModelError::ContextTooLarge));
        assert!(is_safe_deployment_model_error(&ModelError::BudgetExceeded(
            "run step budget".to_owned()
        )));
        assert!(is_safe_deployment_model_error(&ModelError::Thinking(
            "unsupported thinking".to_owned()
        )));

        assert!(is_safe_deployment_model_error(&ModelError::QuotaExceeded(
            "monthly limit reached".to_owned()
        )));
        assert!(!is_safe_deployment_model_error(&ModelError::Unauthorized {
            status: 401,
            detail: "invalid API key".to_owned()
        }));
        assert!(!is_safe_deployment_model_error(&ModelError::Provider(
            "Insufficient Balance".to_owned()
        )));
        assert!(!is_safe_deployment_model_error(&ModelError::Request {
            status: 400,
            detail: "invalid x-api-key".to_owned(),
            body: "invalid x-api-key: sk-secret".to_owned(),
        }));
        assert!(!is_safe_deployment_model_error(&ModelError::RateLimited {
            retry_after: None,
            status: 429,
            detail: "slow down".to_owned()
        }));
        assert!(!is_safe_deployment_model_error(&ModelError::Transport {
            kind: crate::TransportKind::Dns,
            detail: "dns error".to_owned()
        }));
        assert!(!is_safe_deployment_model_error(
            &ModelError::ProviderStream {
                message: "org-123 suspended".to_owned(),
                retryable: false,
                usage: neha::usage::Usage::default(),
                reported_cost_micro_usd: None,
            }
        ));
    }

    #[tokio::test]
    async fn space_provider_http_400_scrubs_echoed_api_key_in_plain_and_encoded_forms() {
        use axum::http::StatusCode;
        use base64::Engine as _;

        let api_key = "sk-space/key+echo-99";
        let b64 = base64::engine::general_purpose::STANDARD.encode(format!("user:{api_key}"));
        let pct = neha::redact::percent_encoded(api_key).to_ascii_lowercase();
        let body =
            format!("{{\"error\":{{\"message\":\"bad key {api_key} b64={b64} pct={pct}\"}}}}");
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let body = body.clone();
                async move { (StatusCode::BAD_REQUEST, body) }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let model = SpaceModel::new(
            &client,
            &base,
            api_key,
            "test-model",
            "test-provider",
            ProviderProtocol::ChatCompletions,
            None,
        );

        let failure = neha::model::Model::complete(&model, request())
            .await
            .expect_err("HTTP 400 fails the Model call");
        assert!(!failure.detail.contains(api_key), "{}", failure.detail);
        assert!(!failure.detail.contains(&b64), "{}", failure.detail);
        assert!(!failure.detail.contains(&pct), "{}", failure.detail);
        assert!(failure.detail.contains("[redacted]"), "{}", failure.detail);
        task.abort();
    }

    #[tokio::test]
    async fn deployment_provider_warn_log_scrubs_upstream_detail() {
        use std::sync::Mutex;

        use axum::http::StatusCode;
        use neha::usage::{ProviderScope, Usage};
        use tracing::field::{Field, Visit};
        use tracing_subscriber::layer::SubscriberExt as _;

        struct StubDeploymentMeter;

        impl neha::billing::UsageMeter for StubDeploymentMeter {
            fn scope(&self) -> ProviderScope {
                ProviderScope::Deployment
            }

            fn begin_attempt(
                &self,
                _estimate: neha::billing::CallEstimate,
            ) -> neha::billing::BoxMeterFuture<
                '_,
                Result<Option<neha::billing::ReservationGuard>, String>,
            > {
                Box::pin(async { Ok(None) })
            }

            fn record_attempt(
                &self,
                _attempt: u32,
                _usage: Usage,
                _reported_cost_micro_usd: Option<u64>,
            ) -> neha::billing::BoxMeterFuture<'_, ()> {
                Box::pin(async {})
            }
        }

        struct CaptureLayer(Arc<Mutex<Vec<String>>>);

        struct FieldVisitor(Vec<String>);
        impl Visit for FieldVisitor {
            fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
                if field.name() == "upstream_detail" {
                    self.0.push(format!("{value:?}"));
                }
            }

            fn record_str(&mut self, field: &Field, value: &str) {
                if field.name() == "upstream_detail" {
                    self.0.push(value.to_owned());
                }
            }
        }

        impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for CaptureLayer {
            fn on_event(
                &self,
                event: &tracing::Event<'_>,
                _ctx: tracing_subscriber::layer::Context<'_, S>,
            ) {
                let mut visitor = FieldVisitor(Vec::new());
                event.record(&mut visitor);
                if !visitor.0.is_empty() {
                    self.0.lock().unwrap().extend(visitor.0);
                }
            }
        }

        let api_key = "sk-deploy-operator-secret-42";
        let body = format!(
            "{{\"error\":{{\"message\":\"rejected {api_key} at https://user:secretpass@api.example.com/v1?token=rawtok\"}}}}"
        );
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let body = body.clone();
                async move { (StatusCode::BAD_REQUEST, body) }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let model = SpaceModel::new(
            &client,
            &base,
            api_key,
            "test-model",
            "test-provider",
            ProviderProtocol::ChatCompletions,
            None,
        )
        .with_usage_meter(Arc::new(StubDeploymentMeter));

        let captured = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::registry().with(CaptureLayer(Arc::clone(&captured)));
        let _guard = tracing::subscriber::set_default(subscriber);

        let failure = neha::model::Model::complete(&model, request())
            .await
            .expect_err("HTTP 400 fails the Model call");
        assert_eq!(
            failure.detail,
            neha::billing::DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE
        );

        let logs = captured.lock().unwrap();
        assert_eq!(
            logs.len(),
            1,
            "expected one upstream_detail warning: {logs:?}"
        );
        let detail = &logs[0];
        assert!(!detail.contains(api_key), "{detail}");
        assert!(!detail.contains("secretpass"), "{detail}");
        assert!(!detail.contains("rawtok"), "{detail}");
        assert!(detail.contains("[redacted]"), "{detail}");
        task.abort();
    }

    #[test]
    fn a_model_failure_names_the_stable_run_failure_code() {
        use super::run_failure_code;
        use crate::{ModelError, TransportKind};
        use neha::model::RunFailureCode;
        use neha::usage::Usage;

        let usage = Usage::default();
        let cases: Vec<(ModelError, Option<RunFailureCode>)> = vec![
            (
                ModelError::Truncated {
                    usage: Box::new(usage),
                    reported_cost_micro_usd: None,
                    partial_text: Some("partial".to_owned()),
                    partial_reasoning: None,
                    truncated_tool_call: false,
                    truncated_tool_name: None,
                },
                Some(RunFailureCode::Truncated),
            ),
            (
                ModelError::Filtered {
                    usage,
                    reported_cost_micro_usd: None,
                },
                Some(RunFailureCode::Filtered),
            ),
            (
                ModelError::StreamEnded {
                    usage,
                    reported_cost_micro_usd: None,
                },
                Some(RunFailureCode::StreamEnded),
            ),
            (
                ModelError::Empty {
                    usage,
                    reported_cost_micro_usd: None,
                },
                Some(RunFailureCode::EmptyReply),
            ),
            (
                ModelError::ContextTooLarge,
                Some(RunFailureCode::ContextTooLong),
            ),
            (
                ModelError::RateLimited {
                    retry_after: None,
                    status: 429,
                    detail: "slow down".to_owned(),
                },
                Some(RunFailureCode::RateLimited),
            ),
            (
                ModelError::Unauthorized {
                    status: 401,
                    detail: "bad key".to_owned(),
                },
                Some(RunFailureCode::AuthFailed),
            ),
            (
                ModelError::Server {
                    retry_after: None,
                    status: 503,
                    detail: "down".to_owned(),
                },
                Some(RunFailureCode::ProviderUnavailable),
            ),
            (
                ModelError::Transport {
                    kind: TransportKind::Dns,
                    detail: "no dns".to_owned(),
                },
                Some(RunFailureCode::ProviderUnavailable),
            ),
            (
                ModelError::ProviderStream {
                    message: "boom".to_owned(),
                    retryable: true,
                    usage,
                    reported_cost_micro_usd: None,
                },
                Some(RunFailureCode::ProviderUnavailable),
            ),
            (
                ModelError::Retried {
                    usage,
                    source: Box::new(ModelError::ContextTooLarge),
                },
                Some(RunFailureCode::ContextTooLong),
            ),
            (
                ModelError::Protocol {
                    usage,
                    reported_cost_micro_usd: None,
                },
                Some(RunFailureCode::ProviderUnavailable),
            ),
            (
                ModelError::Provider("bad reply".to_owned()),
                Some(RunFailureCode::ProviderUnavailable),
            ),
            (
                ModelError::Request {
                    status: 400,
                    detail: "bad request".to_owned(),
                    body: "{}".to_owned(),
                },
                Some(RunFailureCode::RequestRejected),
            ),
            (ModelError::Thinking("unsupported".to_owned()), None),
            (
                ModelError::BudgetExceeded("run budget".to_owned()),
                Some(RunFailureCode::BudgetExceeded),
            ),
            (
                ModelError::QuotaExceeded("monthly quota".to_owned()),
                Some(RunFailureCode::QuotaExceeded),
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(run_failure_code(&error), expected, "{error:?}");
        }
    }

    #[tokio::test]
    async fn a_truncated_reply_carries_its_text_and_stable_code() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                event_stream(concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Partial answer\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
                    "data: [DONE]\n\n",
                ))
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let model = SpaceModel::new(
            &client,
            &base,
            "sk-test",
            "test-model",
            "test-provider",
            ProviderProtocol::ChatCompletions,
            None,
        );

        let failure = neha::model::Model::complete(&model, request())
            .await
            .expect_err("a cut reply fails the call");

        assert_eq!(failure.partial_text.as_deref(), Some("Partial answer"));
        assert_eq!(
            failure.error_code,
            Some(neha::model::RunFailureCode::Truncated)
        );
        assert!(
            failure.detail.contains("output limit"),
            "{}",
            failure.detail
        );
        task.abort();
    }

    #[test]
    fn loop_model_retried_preserves_truncated_tool_name() {
        use super::truncated_tool_name;
        use crate::ModelError;
        use neha::usage::Usage;

        let truncated = ModelError::Truncated {
            usage: Box::new(Usage::default()),
            reported_cost_micro_usd: None,
            partial_text: None,
            partial_reasoning: None,
            truncated_tool_call: true,
            truncated_tool_name: Some("present_widget".to_owned()),
        };
        let retried = ModelError::Retried {
            usage: Usage::default(),
            source: Box::new(ModelError::Retried {
                usage: Usage::default(),
                source: Box::new(truncated),
            }),
        };
        assert_eq!(
            truncated_tool_name(&retried).as_deref(),
            Some("present_widget")
        );
        assert_eq!(truncated_tool_name(&ModelError::ContextTooLarge), None);
    }

    #[test]
    fn truncated_reasoning_unwraps_retries_and_strips_the_key() {
        use super::truncated_reasoning;
        use crate::ModelError;
        use neha::redact::SecretSet;
        use neha::usage::Usage;

        let truncated = |partial_reasoning: Option<&str>| ModelError::Truncated {
            usage: Box::new(Usage::default()),
            reported_cost_micro_usd: None,
            partial_text: None,
            partial_reasoning: partial_reasoning.map(str::to_owned),
            truncated_tool_call: false,
            truncated_tool_name: None,
        };
        let retried = |source: ModelError| ModelError::Retried {
            usage: Usage::default(),
            source: Box::new(source),
        };
        let secrets = SecretSet::single("sk-secret-123");
        let cases = [
            (truncated(Some("thinking")), Some("thinking")),
            (
                retried(retried(truncated(Some("deep thinking")))),
                Some("deep thinking"),
            ),
            (truncated(None), None),
            (
                truncated(Some("the key is sk-secret-123 here")),
                Some("the key is [redacted] here"),
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(
                truncated_reasoning(&error, &secrets).as_deref(),
                expected,
                "{error:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_truncation_after_a_retry_carries_its_reasoning_but_never_in_the_detail() {
        use crate::test_support::{ScriptedModelServer, ScriptedReply, sse_data_done};

        // The first attempt reports usage before its stream ends, so the
        // client wraps the second attempt's cut reply in `Retried`.
        let server = ScriptedModelServer::start(vec![
            ScriptedReply::stream_ended_usage("cut short", 10, 2),
            ScriptedReply::sse(sse_data_done(&[
                serde_json::json!({"choices": [{"delta": {"reasoning_content": "Still "}}]}),
                serde_json::json!({"choices": [{"delta": {"reasoning": "thinking"}}]}),
                serde_json::json!({"choices": [{"delta": {}, "finish_reason": "length"}]}),
            ])),
        ])
        .await;
        let client = ModelClient::fast_retry().unwrap();
        let model = SpaceModel::new(
            &client,
            server.base_url(),
            "sk-test",
            "test-model",
            "test-provider",
            ProviderProtocol::ChatCompletions,
            None,
        );

        let failure = neha::model::Model::complete(&model, request())
            .await
            .expect_err("a cut reply after a retry fails the call");

        assert_eq!(failure.partial_reasoning.as_deref(), Some("Still thinking"));
        assert_eq!(failure.partial_text, None);
        assert_eq!(
            failure.error_code,
            Some(neha::model::RunFailureCode::Truncated)
        );
        assert!(
            !failure.detail.contains("Still thinking"),
            "the reasoning never reaches the detail: {}",
            failure.detail
        );
    }
}

#[cfg(test)]
mod text_delta_tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::routing::post;
    use neha::model::{Message, ModelRequest};

    use super::SpaceModel;
    use crate::tests::{event_stream, provider};
    use crate::{ModelClient, ProviderProtocol};

    #[tokio::test]
    async fn a_registered_sink_hears_the_reply_text_through_the_seam() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                event_stream(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n\
                     data: {\"choices\":[{\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}\n\n",
                )
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&heard);
        let model = SpaceModel::new(
            &client,
            &base,
            "sk-test",
            "test-model",
            "test-provider",
            ProviderProtocol::ChatCompletions,
            None,
        )
        .with_text_delta(Some(Arc::new(move |delta| {
            sink.lock().unwrap().push(delta.to_owned())
        })))
        .with_text_restart(Some(Arc::new(|| {})));

        let reply = neha::model::Model::complete(
            &model,
            ModelRequest {
                messages: vec![Message::user("hello")],
                tools: Vec::new(),
                max_output: Some(128),
                thinking: None,
                continuation: None,
                allow_empty: false,
                disable_tools: false,
                native_web_search: None,
                static_system_bytes: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(reply.content.as_deref(), Some("Hello"));
        assert_eq!(*heard.lock().unwrap(), ["Hel", "lo"]);
        task.abort();
    }
}
