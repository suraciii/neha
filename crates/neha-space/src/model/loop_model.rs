//! The built-in loop's Model seam.
//!
//! This module translates the loop's provider-neutral vocabulary to the shared
//! Model vocabulary and owns no protocol or retry rules.

use std::sync::Arc;

use neha::usage::ProviderScope;

use crate::billing::{DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE, UsageMeter};

use super::{
    ChatImage, ChatMessage, ChatRequest, ChatRole, ChatTool, ChatToolCall, ModelClient, ModelError,
    ProviderProtocol, Thinking,
};

/// The actionable text a non-vision Model reads instead of a tool picture.
const NON_VISION_PICTURE_NOTE: &str =
    "[this Model does not read images; use shell tools to inspect it]";

/// The loop's Model seam, backed by this adapter.
pub struct SpaceModel<'a> {
    client: &'a ModelClient,
    base_url: &'a str,
    api_key: &'a str,
    model: &'a str,
    provider: &'a str,
    protocol: ProviderProtocol,
    thinking: Option<Thinking>,
    /// Whether this Model accepts image input. The adapter is the last boundary
    /// before a Provider request, so it owns the capability check for live and
    /// replayed tool pictures alike.
    reads_images: bool,
    budget: Option<&'a (dyn Fn() -> Result<(), String> + Send + Sync + 'a)>,
    meter: Option<Arc<dyn UsageMeter>>,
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
            // Preserve the adapter's original pass-through behavior for callers
            // that do not state a capability. Run construction opts in to the
            // resolved Model capability explicitly.
            reads_images: true,
            budget: None,
            meter: None,
        }
    }

    /// States whether this Model accepts image input.
    #[must_use]
    pub fn with_reads_images(mut self, reads_images: bool) -> Self {
        self.reads_images = reads_images;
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

    /// Attaches an authoritative UsageMeter for per-step quota checks and billing.
    #[must_use]
    pub fn with_usage_meter(mut self, meter: Arc<dyn UsageMeter>) -> Self {
        self.meter = Some(meter);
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
        | ModelError::Thinking(_) => true,
        ModelError::Retried { source, .. } => is_safe_deployment_model_error(source),
        ModelError::Unauthorized
        | ModelError::RateLimited { .. }
        | ModelError::Server { .. }
        | ModelError::Transport
        | ModelError::StreamEnded { .. }
        | ModelError::ProviderStream { .. }
        | ModelError::Empty
        | ModelError::Protocol
        | ModelError::Provider(_)
        | ModelError::Request(_) => false,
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
                    let (content, image) = match (message.content, message.picture) {
                        (content, Some(picture)) if self.reads_images => (
                            content,
                            Some(ChatImage {
                                media_type: picture.media_type.to_owned(),
                                bytes: picture.bytes,
                            }),
                        ),
                        (content, Some(_)) => {
                            let content = match content {
                                Some(text) if !text.is_empty() => {
                                    format!("{text}\n{NON_VISION_PICTURE_NOTE}")
                                }
                                _ => NON_VISION_PICTURE_NOTE.to_owned(),
                            };
                            (Some(content), None)
                        }
                        (content, None) => (content, None),
                    };
                    ChatMessage {
                        role,
                        content,
                        tool_calls: calls,
                        tool_call_id: message.tool_call_id,
                        image,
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
                messages,
                tools,
                max_output: request.max_output,
                protocol: self.protocol,
                thinking: request.thinking,
                thinking_map: self.thinking.as_ref(),
                continuation: request.continuation,
                allow_empty: request.allow_empty,
            };
            if let Some(meter) = &self.meter
                && let Err(detail) = meter.check_allowed().await
            {
                return Err(neha_loop::ModelFailure {
                    code: neha::error::ErrorCode::Quota,
                    detail,
                    usage: neha::usage::Usage::default(),
                    context_too_large: false,
                    budget_exceeded: true,
                });
            }
            let outcome = if let Some(guard) = self.budget {
                self.client.chat_with_guard(request, guard).await
            } else {
                self.client.chat(request).await
            };
            let reply = match outcome {
                Ok(reply) => {
                    if let Some(meter) = &self.meter {
                        meter
                            .record_call(reply.usage, reply.reported_cost_micro_usd)
                            .await;
                    }
                    reply
                }
                Err(error) => {
                    let failure_usage = error.usage().unwrap_or_default();
                    if let Some(meter) = &self.meter
                        && !failure_usage.is_empty()
                    {
                        meter.record_call(failure_usage, None).await;
                    }
                    let raw_detail = error.to_string();
                    let is_deployment = self
                        .meter
                        .as_ref()
                        .is_some_and(|meter| meter.scope() == ProviderScope::Deployment);
                    let (code, detail) = if is_deployment && !is_safe_deployment_model_error(&error)
                    {
                        tracing::warn!(
                            target: "neha::billing",
                            event = "billing.deployment_upstream_error",
                            upstream_code = error.code().as_str(),
                            upstream_detail = %raw_detail,
                            "sanitized upstream Deployment hosted Model error"
                        );
                        (
                            neha::error::ErrorCode::Unavailable,
                            DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE.to_owned(),
                        )
                    } else {
                        (error.code(), raw_detail)
                    };
                    return Err(neha_loop::ModelFailure {
                        code,
                        detail,
                        usage: failure_usage,
                        context_too_large: error.context_too_large(),
                        budget_exceeded: error.is_budget_exceeded(),
                    });
                }
            };

            Ok(neha_loop::ModelReply {
                content: if reply.text.is_empty() {
                    None
                } else {
                    Some(reply.text)
                },
                reasoning: reply.reasoning,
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::body::Bytes;
    use axum::routing::post;
    use neha_computer::Picture;
    use neha_loop::model::{Message, ModelRequest, ToolCall};

    use super::SpaceModel;
    use crate::model::tests::{bodies, event_stream, provider, record, recorder};
    use crate::model::{ModelClient, ProviderProtocol};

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
                        bytes: vec![0xff, 0xd8, 0xff, 0xd9],
                        width: 2,
                        height: 2,
                        display_width: 2,
                        display_height: 2,
                    }),
                ),
            ],
            tools: Vec::new(),
            max_output: 128,
            thinking: None,
            continuation: None,
            allow_empty: false,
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
            neha_loop::Model::complete(&model, request()).await.unwrap();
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
                "image: photo.png (PNG, 2x2, 80 bytes)\n[this Model does not read images; use shell tools to inspect it]",
                "live={}",
                !replayed
            );
        }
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

        let reply = neha_loop::Model::complete(&model, request()).await.unwrap();

        assert_eq!(reply.content.as_deref(), Some("ok"));
        let reasoning = reply.reasoning.expect("reasoning is mapped");
        assert_eq!(reasoning.text.as_deref(), Some("thinking"));
        assert!(!reasoning.redacted);
        task.abort();
    }

    #[test]
    fn deployment_scope_sanitizes_typed_upstream_errors_by_allowlist() {
        use super::is_safe_deployment_model_error;
        use crate::model::ModelError;

        assert!(is_safe_deployment_model_error(&ModelError::ContextTooLarge));
        assert!(is_safe_deployment_model_error(&ModelError::BudgetExceeded(
            "run step budget".to_owned()
        )));
        assert!(is_safe_deployment_model_error(&ModelError::Thinking(
            "unsupported thinking".to_owned()
        )));

        assert!(!is_safe_deployment_model_error(&ModelError::Unauthorized));
        assert!(!is_safe_deployment_model_error(&ModelError::Provider(
            "Insufficient Balance".to_owned()
        )));
        assert!(!is_safe_deployment_model_error(&ModelError::Request(
            "invalid x-api-key: sk-secret".to_owned()
        )));
        assert!(!is_safe_deployment_model_error(&ModelError::RateLimited {
            retry_after: None
        }));
        assert!(!is_safe_deployment_model_error(&ModelError::Transport));
        assert!(!is_safe_deployment_model_error(
            &ModelError::ProviderStream {
                message: "org-123 suspended".to_owned(),
                retryable: false,
                usage: neha::usage::Usage::default(),
            }
        ));
    }
}
