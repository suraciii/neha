//! Store-backed integration tests for the loop's Model seam.
//!
//! The pure protocol, streaming, and billing-stub cases live beside the Model
//! client adapter in `neha-model-client`; these cases exercise the real
//! `RunUsageMeter` and SQLite ledger owned by the Space.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::response::Response;
use axum::routing::post;
use neha::computer::Picture;
use neha_loop::model::{Message, ModelRequest, ToolCall};

use neha::surface::ProviderProtocol;
use neha_model_client::{ModelClient, SpaceModel};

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

async fn provider(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), task)
}

fn event_stream(body: impl Into<String>) -> Response {
    Response::builder()
        .header(CONTENT_TYPE, "text/event-stream")
        .body(Body::from(body.into()))
        .unwrap()
}

#[tokio::test]
async fn empty_retries_bill_each_attempt_individually_without_tier_overbilling_and_recheck_quota() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use neha::id::Id;
    use neha::usage::{ModelPricing, ProviderScope, TierPricing, UsageCallKind};

    use neha_record::billing::{QuotaReservations, RunUsageMeter, StoredQuotaPolicy};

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
        audio_input_per_minute: None,
        tts_per_million_chars: None,

        web_search_per_1k: None,
        realtime: None,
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
    let store = Arc::new(neha_record_sql::store::Store::open(&home).await.unwrap());
    let clock: Arc<dyn neha_record::clock::Clock> = Arc::new(crate::clock::SystemClock);
    let reservations = Arc::new(QuotaReservations::default());
    let user_id = Id::new();

    let meter = Arc::new(
        RunUsageMeter::new(
            store.backend(),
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
            store.backend(),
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

    use neha_record::billing::RunUsageMeter;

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
    let store = Arc::new(neha_record_sql::store::Store::open(&home).await.unwrap());
    let user_id = Id::new();
    let meter = Arc::new(RunUsageMeter::new(
        store.backend(),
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
