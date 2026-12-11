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
    provider_scope: ProviderScope,
    protocol: ProviderProtocol,
    thinking: Option<Thinking>,
    /// Whether this Model accepts image input. The adapter is the last boundary
    /// before a Provider request, so it owns the capability check for live and
    /// replayed tool pictures alike.
    reads_images: bool,
    budget: Option<&'a (dyn Fn() -> Result<(), String> + Send + Sync + 'a)>,
    meter: Option<Arc<dyn UsageMeter>>,
    /// The stable cache-affinity key this Conversation sends.
    cache_key: Option<String>,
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
            provider_scope: ProviderScope::Space,
            protocol,
            thinking,
            // Preserve the adapter's original pass-through behavior for callers
            // that do not state a capability. Run construction opts in to the
            // resolved Model capability explicitly.
            reads_images: true,
            budget: None,
            meter: None,
            cache_key: None,
        }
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
                provider_scope: self.provider_scope,
                messages,
                tools,
                max_output: request.max_output,
                protocol: self.protocol,
                thinking: request.thinking,
                thinking_map: self.thinking.as_ref(),
                continuation: request.continuation,
                allow_empty: request.allow_empty,
                cache_key: self.cache_key.clone(),
                disable_tools: request.disable_tools,
            };
            let meter_ref = self.meter.as_deref();
            let outcome = self
                .client
                .chat_with_controls(request, self.budget, meter_ref)
                .await;
            let reply = match outcome {
                Ok(reply) => reply,
                Err(error) => {
                    let failure_usage = error.usage().unwrap_or_default();
                    let raw_detail = error.to_string();
                    let key_secrets = if self.api_key.is_empty() {
                        crate::vault::SecretSet::empty()
                    } else {
                        crate::vault::SecretSet::single(self.api_key)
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
            disable_tools: false,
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
            kind: crate::model::TransportKind::Dns,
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
    async fn empty_retries_bill_each_attempt_individually_without_tier_overbilling_and_recheck_quota()
     {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use neha::id::Id;
        use neha::usage::{ModelPricing, ProviderScope, TierPricing, UsageCallKind};

        use crate::billing::{QuotaReservations, RunUsageMeter, StoredQuotaPolicy};

        // Pricing: $1/1M input (<=200K), $10/1M input (>200K tier), $0 output.
        // Two 150K-token attempts MUST bill $0.15 + $0.15 = $0.30 (two ledger rows),
        // NEVER summed to 300K at the >200K tier ($3.00).
        let pricing = ModelPricing {
            input: 1_000_000,
            output: 0,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            context_over_200k: Some(Box::new(TierPricing {
                input: 10_000_000,
                output: 0,
                cache_read: None,
                cache_write: None,
            })),
        };

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen = Arc::clone(&seen);
                async move {
                    let attempt = seen.fetch_add(1, Ordering::SeqCst);
                    let body = if attempt == 0 {
                        // Empty reply that still consumed 150K prompt tokens!
                        concat!(
                            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":150000,\"completion_tokens\":0}}\n\n",
                            "data: [DONE]\n\n",
                        )
                    } else {
                        concat!(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"recovered\"}}]}\n\n",
                            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":150000,\"completion_tokens\":0}}\n\n",
                            "data: [DONE]\n\n",
                        )
                    };
                    event_stream(body)
                }
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let dir = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(dir.path()).unwrap();
        let store = Arc::new(crate::store::Store::open(&home).await.unwrap());
        let clock: Arc<dyn crate::clock::Clock> = Arc::new(crate::clock::SystemClock);
        let reservations = Arc::new(QuotaReservations::default());
        let user_id = Id::new();

        let meter = Arc::new(
            RunUsageMeter::new(
                Arc::clone(&store),
                Arc::clone(&clock),
                None,
                None,
                user_id,
                Id::new(),
                "Bot".to_owned(),
                Id::new(),
                UsageCallKind::Chat,
                ProviderScope::Space,
                Id::new(),
                "Provider".to_owned(),
                Id::new(),
                "tiered-model".to_owned(),
                Some(pricing.clone()),
            )
            .with_reservations(Arc::clone(&reservations)),
        );
        let model = SpaceModel::new(
            &client,
            &base,
            "sk-test",
            "tiered-model",
            "test-provider",
            ProviderProtocol::ChatCompletions,
            None,
        )
        .with_usage_meter(meter);

        let reply = neha_loop::Model::complete(&model, request()).await.unwrap();
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(reply.content.as_deref(), Some("recovered"));
        assert_eq!(
            reply.usage.uncached_input, 300_000,
            "returned ModelReply.usage preserves cumulative step tokens"
        );

        let rows = store
            .usage_records(Some(user_id), None, false)
            .await
            .unwrap();
        assert_eq!(rows.len(), 2, "each upstream attempt writes its own row");
        assert!(
            rows.iter().all(|row| row.cost_micro_usd == 150_000),
            "each 150K attempt must bill at <=200K tier ($0.15), not >200K tier: {rows:?}"
        );
        task.abort();

        // Now verify quota is RE-CHECKED before a retry: Member has $0.10 limit;
        // attempt 0 returns Empty consuming $0.15, so attempt 1 MUST be refused
        // with ErrorCode::Quota BEFORE hitting the upstream provider again.
        let retry_hits = Arc::new(AtomicUsize::new(0));
        let seen2 = Arc::clone(&retry_hits);
        let app2 = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let seen2 = Arc::clone(&seen2);
                async move {
                    seen2.fetch_add(1, Ordering::SeqCst);
                    event_stream(concat!(
                        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":150000,\"completion_tokens\":0}}\n\n",
                        "data: [DONE]\n\n",
                    ))
                }
            }),
        );
        let (base2, task2) = provider(app2).await;
        let capped_user = Id::new();
        store
            .set_quota_policy(&StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(100_000), // $0.10
                ..StoredQuotaPolicy::default()
            })
            .await
            .unwrap();
        let meter2 = Arc::new(
            RunUsageMeter::new(
                Arc::clone(&store),
                clock,
                None,
                None,
                capped_user,
                Id::new(),
                "Bot".to_owned(),
                Id::new(),
                UsageCallKind::Chat,
                ProviderScope::Space,
                Id::new(),
                "Provider".to_owned(),
                Id::new(),
                "tiered-model".to_owned(),
                Some(pricing),
            )
            .with_reservations(reservations),
        );
        let model2 = SpaceModel::new(
            &client,
            &base2,
            "sk-test",
            "tiered-model",
            "test-provider",
            ProviderProtocol::ChatCompletions,
            None,
        )
        .with_usage_meter(meter2);

        let failure = neha_loop::Model::complete(&model2, request())
            .await
            .unwrap_err();
        assert_eq!(failure.code, neha::error::ErrorCode::Quota);
        assert!(failure.budget_exceeded);
        assert_eq!(
            retry_hits.load(Ordering::SeqCst),
            1,
            "retry attempt must be blocked by quota re-check before calling upstream"
        );
        let capped_rows = store
            .usage_records(Some(capped_user), None, false)
            .await
            .unwrap();
        assert_eq!(capped_rows.len(), 1);
        assert_eq!(capped_rows[0].cost_micro_usd, 150_000);
        task2.abort();
    }

    #[tokio::test]
    async fn responses_incomplete_unknown_reason_and_empty_preserve_usage_and_cost() {
        use neha::id::Id;
        use neha::usage::{ModelPricing, ProviderScope, UsageCallKind};

        use crate::billing::RunUsageMeter;

        let app = Router::new().route(
            "/v1/responses",
            post(|| async {
                event_stream(concat!(
                    "data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"vendor_custom_stop\"},\"usage\":{\"input_tokens\":1000,\"output_tokens\":200,\"cost\":0.0123}}}\n\n",
                    "data: [DONE]\n\n",
                ))
            }),
        );
        let (base, task) = provider(app).await;
        let client = ModelClient::fast_retry().unwrap();

        let dir = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(dir.path()).unwrap();
        let store = Arc::new(crate::store::Store::open(&home).await.unwrap());
        let user_id = Id::new();
        let meter = Arc::new(RunUsageMeter::new(
            Arc::clone(&store),
            Arc::new(crate::clock::SystemClock),
            None,
            None,
            user_id,
            Id::new(),
            "Bot".to_owned(),
            Id::new(),
            UsageCallKind::Chat,
            ProviderScope::Space,
            Id::new(),
            "Provider".to_owned(),
            Id::new(),
            "resp-model".to_owned(),
            Some(ModelPricing {
                input: 1_000_000,
                output: 1_000_000,
                ..ModelPricing::free()
            }),
        ));
        let model = SpaceModel::new(
            &client,
            &base,
            "sk-test",
            "resp-model",
            "test-provider",
            ProviderProtocol::OpenAiResponses,
            None,
        )
        .with_usage_meter(meter);

        let failure = neha_loop::Model::complete(&model, request())
            .await
            .unwrap_err();
        assert_eq!(failure.usage.uncached_input, 1_000);
        assert_eq!(failure.usage.output, 200);
        let rows = store
            .usage_records(Some(user_id), None, false)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].cost_micro_usd, 12_300);
        assert_eq!(rows[0].pricing_status, neha::usage::PricingStatus::Reported);
        task.abort();
    }

    #[tokio::test]
    async fn space_provider_http_400_scrubs_echoed_api_key_in_plain_and_encoded_forms() {
        use axum::http::StatusCode;
        use base64::Engine as _;

        let api_key = "sk-space/key+echo-99";
        let b64 = base64::engine::general_purpose::STANDARD.encode(format!("user:{api_key}"));
        let pct = crate::vault::percent_encoded(api_key).to_ascii_lowercase();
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

        let failure = neha_loop::Model::complete(&model, request())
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

        impl crate::billing::UsageMeter for StubDeploymentMeter {
            fn scope(&self) -> ProviderScope {
                ProviderScope::Deployment
            }

            fn begin_attempt(
                &self,
                _estimate: crate::billing::CallEstimate,
            ) -> crate::billing::BoxMeterFuture<
                '_,
                Result<Option<crate::billing::ReservationGuard>, String>,
            > {
                Box::pin(async { Ok(None) })
            }

            fn record_attempt(
                &self,
                _attempt: u32,
                _usage: Usage,
                _reported_cost_micro_usd: Option<u64>,
            ) -> crate::billing::BoxMeterFuture<'_, ()> {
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

        let failure = neha_loop::Model::complete(&model, request())
            .await
            .expect_err("HTTP 400 fails the Model call");
        assert_eq!(
            failure.detail,
            crate::billing::DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE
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
}
