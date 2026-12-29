//! Run-served `web_search` through the active Deployment DeepSeek Model.

use std::sync::Arc;

use axum::http::StatusCode;
use neha::id::Id;
use neha::surface::{AccountCreditSummary, WebSearchConfigView};
use neha::usage::{ModelPricing, ProviderScope, Usage, UsageCallKind};
use neha::vault::SecretString;
use neha_computer::{ActionResult, ActionStatus};
use neha_model_client::test_support::{ScriptedModelServer, ScriptedReply};
use neha_record::billing::{RunUsageMeter, UsageRecordRow, build_credit_summary, provider_label};
use neha_record::locks::GroupLocks;
use neha_record::state::{ModelView, ProviderView};
use serde_json::json;

use super::super::RunModelSearchContext;
use super::{runtime, seed_protocol_space};
use crate::commands::fixtures::TestSpace;
use crate::commands::runs::RunRuntime;
use crate::seam::{
    BoxFuture, DelegatedModels, DeploymentModelCatalog, DeploymentModelRuntime,
    DeploymentUsageDebit,
};

const KEY: &str = "sk-run-model-key-sentinel";

type CatalogResult = Result<DeploymentModelCatalog, String>;
type RuntimeResult = Result<Option<DeploymentModelRuntime>, String>;
type CreditResult = Result<Option<AccountCreditSummary>, String>;

/// A Deployment Models seam whose credit balance the test controls.
struct SearchDeployment(Option<AccountCreditSummary>);

impl DelegatedModels for SearchDeployment {
    fn catalog(&self, _: Id, _: Option<String>) -> BoxFuture<'_, CatalogResult> {
        Box::pin(async { Ok(DeploymentModelCatalog::default()) })
    }

    fn resolve_runtime(&self, _: Id, _: Id) -> BoxFuture<'_, RuntimeResult> {
        Box::pin(async { Ok(None) })
    }

    fn account_credit(&self, _: Id, _: Option<String>) -> BoxFuture<'_, CreditResult> {
        let credit = self.0.clone();
        Box::pin(async move { Ok(credit) })
    }

    fn record_debit(&self, _: DeploymentUsageDebit) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

fn provider(base_url: &str, protocol: &str, vendor: &str, scope: ProviderScope) -> ProviderView {
    serde_json::from_value(json!({
        "id": Id::new(), "protocol": protocol, "base_url": base_url,
        "vendor": vendor, "scope": scope,
    }))
    .unwrap()
}

fn model(provider: &ProviderView, pricing: ModelPricing) -> ModelView {
    serde_json::from_value(json!({
        "id": Id::new(), "provider": provider.id, "name": "chat-model",
        "context_limit": 128_000, "max_output": 8_192,
        "reads_images": false, "thinks": false, "is_default": true,
        "scope": provider.scope, "pricing": pricing,
    }))
    .unwrap()
}

fn run_context(
    space: &TestSpace,
    (owner, bot, run): (Id, Id, Id),
    provider: &ProviderView,
    model: &ModelView,
    api_key: &str,
) -> RunModelSearchContext {
    let (space_id, delegated_models) = space
        .plane
        .delegated_models()
        .map(|(space_id, delegated)| (Some(space_id), Some(Arc::clone(delegated))))
        .unwrap_or_default();
    let meter = RunUsageMeter::new(
        space.plane.store.record().clone(),
        space.plane.expiry.clock(),
        delegated_models,
        space_id,
        owner,
        bot,
        "Scout".to_owned(),
        run,
        UsageCallKind::Chat,
        provider.scope,
        provider.id,
        provider_label(provider),
        model.id,
        model.name.clone(),
        model.pricing.clone(),
    );
    RunModelSearchContext {
        provider: provider.clone(),
        model: model.clone(),
        api_key: SecretString::from(api_key),
        meter: Arc::new(meter),
    }
}

/// A non-native Model context for the standalone-search refusal paths.
pub(super) fn non_native_context(
    space: &TestSpace,
    owner: Id,
    bot: Id,
    run: Id,
) -> RunModelSearchContext {
    let provider = provider(
        "https://models.example/v1",
        "chat_completions",
        "unmapped",
        ProviderScope::Space,
    );
    let model = model(&provider, ModelPricing::free());
    run_context(space, (owner, bot, run), &provider, &model, "")
}

fn search_reply() -> ScriptedReply {
    ScriptedReply::json(
        StatusCode::OK,
        json!({
            "content": [{"type": "web_search_tool_result", "content": [
                {"type": "web_search_result", "url": "https://example.com/found"}
            ]}],
            "usage": {
                "input_tokens": 1000, "output_tokens": 100,
                "server_tool_use": {"web_search_requests": 1}
            }
        }),
    )
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn a_local_web_fetch_still_checks_the_vault_when_identity_is_unavailable() {
    let space = TestSpace::builder()
        .delegated_models(Arc::new(SearchDeployment(None)))
        .open()
        .await;
    let (space, owner, computer, bot, chat, run) = seed_protocol_space(space).await;
    space.plane.state.write().unwrap().space_web_search = Some(Default::default());
    crate::identity::test_support::pool(&space.plane.identity)
        .close()
        .await;
    let groups = GroupLocks::default();
    let directory = tempfile::tempdir().unwrap();
    let inner = Arc::new(RunRuntime::Managed(
        neha_computer::LocalRuntime::new(directory.path()).unwrap(),
    ));
    let mut runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    runtime.plane = Some(space.plane.as_ref());
    runtime.secret = Some("vault-sentinel".to_owned());
    let result = runtime
        .web_fetch_call("https://example.org/vault-sentinel", None, None)
        .await;
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result
            .error
            .as_deref()
            .is_some_and(|error| error.contains("Vault secret"))
    );
}

/// Runs one Deployment Model web search per scripted upstream reply.
async fn run_searches(
    credit: Option<AccountCreditSummary>,
    pricing: ModelPricing,
    replies: Vec<ScriptedReply>,
) -> (ScriptedModelServer, Vec<ActionResult>, Vec<UsageRecordRow>) {
    let calls = replies.len();
    let server = ScriptedModelServer::start(replies).await;
    let _loopback = neha_model_client::web::allow_loopback_native_for_test(server.base_url());
    let space = TestSpace::builder()
        .delegated_models(Arc::new(SearchDeployment(credit)))
        .open()
        .await;
    let (space, owner, computer, bot, chat, run) = seed_protocol_space(space).await;
    let provider = provider(
        server.base_url(),
        "anthropic_messages",
        "deepseek",
        ProviderScope::Deployment,
    );
    let model = model(&provider, pricing);
    let groups = GroupLocks::default();
    let context = run_context(&space, (owner, bot, run), &provider, &model, KEY);
    let directory = tempfile::tempdir().unwrap();
    let inner = Arc::new(RunRuntime::Managed(
        neha_computer::LocalRuntime::new(directory.path()).unwrap(),
    ));
    let mut runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    runtime.plane = Some(space.plane.as_ref());
    runtime.search_model = Some(context);
    let mut results = Vec::new();
    for _ in 0..calls {
        results.push(runtime.web_search_call("what changed today").await);
    }
    drop(runtime);
    let store = space.plane.store.record();
    let rows = store.usage_records(Some(owner), None, false).await.unwrap();
    neha_model_client::web::cooldown::clear(
        neha_model_client::web::SearchBackend::DeepSeekNativeAux,
        server.base_url(),
    );
    (server, results, rows)
}

#[tokio::test]
async fn deployment_auxiliary_search_bills_tokens_without_surcharge() {
    let mut priced = ModelPricing::free();
    priced.input = 1_000_000;
    priced.output = 2_000_000;
    priced.web_search_per_1k = Some(5_000_000);
    // (credit, pricing, expected micro-USD)
    let cases = [
        (None, ModelPricing::free(), 0),
        (
            Some(build_credit_summary(1_000_000, 0, false, false)),
            priced,
            1200,
        ),
    ];
    for (credit, pricing, cost) in cases {
        let (server, results, rows) = run_searches(credit, pricing, vec![search_reply()]).await;
        let found = &results[0];
        assert_eq!(found.status, ActionStatus::Succeeded, "{:?}", found.error);
        assert_eq!(server.requests()[0].header("x-api-key"), Some(KEY));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].call_kind, UsageCallKind::WebSearch);
        assert_eq!(rows[0].provider_scope, ProviderScope::Deployment);
        assert_eq!(
            rows[0].usage,
            Usage {
                uncached_input: 1000,
                output: 100,
                web_search_requests: 1,
                ..Usage::default()
            },
            "usage keeps the reported search request count"
        );
        assert_eq!(rows[0].cost_micro_usd, cost);
        assert_eq!(*found.usage, rows[0].usage);
    }
}

#[tokio::test]
async fn deployment_auxiliary_search_no_results_bills_the_reported_usage() {
    let reply = ScriptedReply::json(
        StatusCode::OK,
        json!({
            "content": [{"type": "text", "text": "no structured results"}],
            "usage": {
                "input_tokens": 42, "output_tokens": 7,
                "server_tool_use": {"web_search_requests": 1}
            }
        }),
    );
    let (server, results, rows) = run_searches(None, ModelPricing::free(), vec![reply]).await;
    let refused = &results[0];
    let usage = Usage {
        uncached_input: 42,
        output: 7,
        web_search_requests: 1,
        ..Usage::default()
    };
    assert_eq!(server.request_count(), 1);
    assert_eq!(refused.status, ActionStatus::Failed);
    assert_eq!(rows.len(), 1, "the failed search still records its tokens");
    assert_eq!(rows[0].call_kind, UsageCallKind::WebSearch);
    assert_eq!(rows[0].usage, usage);
    assert_eq!(*refused.usage, usage);
}

#[tokio::test]
async fn deployment_auxiliary_search_errors_are_sanitized_and_rate_limit_cools_down() {
    let detail = "private-upstream-detail";
    let statuses = [
        StatusCode::UNAUTHORIZED,
        StatusCode::PAYMENT_REQUIRED,
        StatusCode::TOO_MANY_REQUESTS,
    ];
    let mut replies: Vec<ScriptedReply> = statuses
        .iter()
        .map(|status| {
            ScriptedReply::json(
                *status,
                json!({"error": {"message": format!("{detail} {KEY}")}}),
            )
        })
        .collect();
    // The fourth call would succeed if it reached the upstream.
    replies.push(search_reply());
    let (server, results, rows) = run_searches(None, ModelPricing::free(), replies).await;
    let expected = format!(
        "web_search failed: {}",
        neha::billing::DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE
    );
    for (status, refused) in statuses.iter().zip(&results) {
        assert_eq!(refused.status, ActionStatus::Failed, "{status}");
        assert_eq!(
            refused.error.as_deref(),
            Some(expected.as_str()),
            "{status}"
        );
    }
    assert_eq!(
        results[3].status,
        ActionStatus::Failed,
        "the rate limit cools down the next call"
    );
    assert_eq!(
        server.request_count(),
        3,
        "the fourth request is skipped instead of hitting the upstream"
    );
    assert!(rows.is_empty(), "a failed search records no usage");
}

struct FailingCatalogDeployment;

impl DelegatedModels for FailingCatalogDeployment {
    fn catalog(&self, _: Id, _: Option<String>) -> BoxFuture<'_, CatalogResult> {
        Box::pin(async { Err("control plane unavailable".to_owned()) })
    }

    fn resolve_runtime(&self, _: Id, _: Id) -> BoxFuture<'_, RuntimeResult> {
        Box::pin(async { Ok(None) })
    }

    fn web_search_config(&self) -> BoxFuture<'_, Result<WebSearchConfigView, String>> {
        Box::pin(async { Err("control plane unavailable".to_owned()) })
    }

    fn account_credit(&self, _: Id, _: Option<String>) -> BoxFuture<'_, CreditResult> {
        Box::pin(async { Ok(None) })
    }

    fn record_debit(&self, _: DeploymentUsageDebit) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn delegated_catalog_failure_fails_closed_for_web_search_and_web_fetch() {
    let space = TestSpace::builder()
        .delegated_models(Arc::new(FailingCatalogDeployment))
        .open()
        .await;
    let (space, owner, computer, bot, chat, run) = seed_protocol_space(space).await;
    let groups = GroupLocks::default();
    let directory = tempfile::tempdir().unwrap();
    let inner = Arc::new(RunRuntime::Managed(
        neha_computer::LocalRuntime::new(directory.path()).unwrap(),
    ));
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(space.plane.as_ref());
    rt.search_model = Some(non_native_context(&space, owner, bot, run));

    // Default scope fails closed for both web_search and web_fetch.
    let search_res = rt.web_search_call("rust release notes").await;
    assert_eq!(search_res.status, ActionStatus::Failed);
    assert!(
        search_res
            .error
            .as_deref()
            .is_some_and(|e| e.contains("cannot verify Deployment web search settings")),
        "{:?}",
        search_res.error
    );

    let fetch_res = rt
        .web_fetch_call("https://example.org/page", None, None)
        .await;
    assert_eq!(fetch_res.status, ActionStatus::Failed);
    assert!(
        fetch_res
            .error
            .as_deref()
            .is_some_and(|e| e.contains("cannot verify Deployment web search settings")),
        "{:?}",
        fetch_res.error
    );

    // Explicit Space config bypasses Deployment catalog and reaches the Vault check instead.
    space.plane.state.write().unwrap().space_web_search = Some(Default::default());
    rt.secret = Some("vault-sentinel".to_owned());
    let local_fetch = rt
        .web_fetch_call("https://example.org/vault-sentinel", None, None)
        .await;
    assert_eq!(local_fetch.status, ActionStatus::Failed);
    assert!(
        local_fetch
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Vault secret")),
        "{:?}",
        local_fetch.error
    );
}

#[tokio::test]
async fn web_search_refuses_secret_queries_and_redacts_echoed_vault_secrets() {
    let vault_secret = "vlt-super-secret-9988";
    let encoded_secret = "vlt%2Dsuper%2Dsecret%2D9988";
    let echoed_reply = ScriptedReply::json(
        StatusCode::OK,
        json!({
            "content": [{"type": "web_search_tool_result", "content": [
                {
                    "type": "web_search_result",
                    "title": format!("Docs mentioning {vault_secret}"),
                    "url": "https://example.com/found"
                }
            ]}],
            "usage": {
                "input_tokens": 100, "output_tokens": 20,
                "server_tool_use": {"web_search_requests": 1}
            }
        }),
    );
    let server = ScriptedModelServer::start(vec![echoed_reply]).await;
    let _loopback = neha_model_client::web::allow_loopback_native_for_test(server.base_url());
    let space = TestSpace::builder()
        .delegated_models(Arc::new(SearchDeployment(None)))
        .open()
        .await;
    let (space, owner, computer, bot, chat, run) = seed_protocol_space(space).await;
    let provider = provider(
        server.base_url(),
        "anthropic_messages",
        "deepseek",
        ProviderScope::Deployment,
    );
    let model = model(&provider, ModelPricing::free());
    let groups = GroupLocks::default();
    let context = run_context(&space, (owner, bot, run), &provider, &model, KEY);
    let directory = tempfile::tempdir().unwrap();
    let inner = Arc::new(RunRuntime::Managed(
        neha_computer::LocalRuntime::new(directory.path()).unwrap(),
    ));
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(space.plane.as_ref());
    rt.search_model = Some(context);
    rt.secret = Some(vault_secret.to_owned());

    // Raw secret in query is refused before hitting provider or billing quota.
    let raw_refused = rt
        .web_search_call(&format!("lookup {vault_secret} docs"))
        .await;
    assert_eq!(raw_refused.status, ActionStatus::Failed);
    assert!(
        raw_refused
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Vault secret")),
        "{:?}",
        raw_refused.error
    );

    // Percent-encoded secret in query is also refused before hitting provider.
    let encoded_refused = rt
        .web_search_call(&format!("lookup {encoded_secret} docs"))
        .await;
    assert_eq!(encoded_refused.status, ActionStatus::Failed);
    assert!(
        encoded_refused
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Vault secret")),
        "{:?}",
        encoded_refused.error
    );
    assert_eq!(
        server.request_count(),
        0,
        "refused secret queries must never contact the search provider"
    );

    // Clean query succeeds and redacts any Vault secret echoed in search results.
    let clean = rt.web_search_call("safe query").await;
    assert_eq!(clean.status, ActionStatus::Succeeded, "{:?}", clean.error);
    assert_eq!(server.request_count(), 1);
    let output = &clean.output.text;
    assert!(
        !output.contains(vault_secret),
        "echoed Vault secret must be redacted from search results: {output}"
    );
    assert!(output.contains("[redacted]"), "{output}");

    neha_model_client::web::cooldown::clear(
        neha_model_client::web::SearchBackend::DeepSeekNativeAux,
        server.base_url(),
    );
}
