//! The Space-facing `DelegatedModels` adapter over the Control Plane.
//!
//! The Control Plane answers the catalog, the resolved Model, the Space credit
//! balance, and the usage-ledger write in its own records; this adapter turns
//! those records into the in-process wire views a Space Run consumes. The
//! direction is Runtime → Control Plane, as every other hosting adapter is.

use neha::id::Id;
use neha::surface::{AccountCreditSummary, WebSearchConfigView};
use neha::usage::ComputePolicy;

use super::seam::{DeploymentCatalog, ResolvedDeploymentModel};
use super::*;
use neha_record::billing::{DeploymentWebSearchRuntime, DeploymentWebSearchSupply};
use neha_record::state::{ModelView, ProviderView, legacy_thinking_levels, recorded_protocol};
use neha_space::server::{
    BoxFuture, ComputeUsageDebit, DelegatedModels, DeploymentModelCatalog, DeploymentModelRuntime,
    DeploymentUsageDebit,
};

impl DeploymentRuntime {
    fn catalog_views(&self, catalog: DeploymentCatalog) -> DeploymentModelCatalog {
        let protocols: HashMap<_, _> = catalog
            .providers
            .iter()
            .filter_map(|source| {
                recorded_protocol(&source.protocol).map(|protocol| (source.id, protocol))
            })
            .collect();
        DeploymentModelCatalog {
            providers: catalog
                .providers
                .iter()
                .map(host_provider_to_view)
                .collect(),
            models: catalog
                .models
                .iter()
                .map(|model| {
                    host_model_to_view(
                        model,
                        catalog.default_model_id == Some(model.id),
                        protocols.get(&model.provider_id).copied(),
                    )
                })
                .collect(),
            default_model_id: catalog.default_model_id,
            funded: catalog.funded,
            ever_funded: catalog.ever_funded,
            web_search: catalog.web_search,
        }
    }

    fn resolved_view(resolved: ResolvedDeploymentModel) -> DeploymentModelRuntime {
        DeploymentModelRuntime {
            provider: host_provider_to_view(&resolved.provider),
            model: host_model_to_view(
                &resolved.model,
                false,
                recorded_protocol(&resolved.provider.protocol),
            ),
            api_key: resolved.api_key,
        }
    }

    fn web_search_runtime(
        resolved: super::seam::ResolvedDeploymentWebSearch,
    ) -> DeploymentWebSearchRuntime {
        DeploymentWebSearchRuntime {
            provider_id: Id::from_deterministic(0, &[b"deployment-web-search"]),
            provider: resolved.provider,
            provider_name: resolved.provider_name,
            base_url: resolved.base_url,
            api_key: resolved.api_key,
            price_per_1k_micro_usd: resolved.price_per_1k_micro_usd,
        }
    }
}

impl DelegatedModels for DeploymentRuntime {
    fn catalog(
        &self,
        space_id: Id,
        subject: Option<String>,
    ) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
        Box::pin(async move {
            let catalog = self
                .cp
                .delegated_catalog(space_id, subject.as_deref())
                .await?;
            Ok(self.catalog_views(catalog))
        })
    }

    fn resolve_runtime(
        &self,
        _space_id: Id,
        model_id: Id,
    ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>> {
        Box::pin(async move {
            let resolved = self.cp.delegated_resolve_runtime(model_id).await?;
            Ok(resolved.map(Self::resolved_view))
        })
    }

    fn web_search_config(&self) -> BoxFuture<'_, Result<WebSearchConfigView, String>> {
        Box::pin(async move { self.cp.delegated_web_search_config().await })
    }

    fn resolve_web_search_runtime(
        &self,
        space_id: Id,
        subject: Option<String>,
    ) -> BoxFuture<'_, Result<Option<DeploymentWebSearchRuntime>, String>> {
        Box::pin(async move {
            let resolved = self
                .cp
                .delegated_web_search_runtime(space_id, subject.as_deref())
                .await?;
            Ok(resolved.map(Self::web_search_runtime))
        })
    }

    fn web_search_supply(
        &self,
        space_id: Id,
        subject: Option<String>,
    ) -> BoxFuture<'_, Result<Option<DeploymentWebSearchSupply>, String>> {
        Box::pin(async move {
            self.cp
                .delegated_web_search_supply(space_id, subject.as_deref())
                .await
        })
    }

    fn account_credit(
        &self,
        space_id: Id,
        subject: Option<String>,
    ) -> BoxFuture<'_, Result<Option<AccountCreditSummary>, String>> {
        Box::pin(async move {
            self.cp
                .delegated_account_credit(space_id, subject.as_deref())
                .await
        })
    }

    fn record_debit(&self, debit: DeploymentUsageDebit) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move { self.cp.delegated_record_debit(&debit).await })
    }

    fn compute_policy(&self, space_id: Id) -> BoxFuture<'_, Result<ComputePolicy, String>> {
        Box::pin(self.cp.delegated_compute_policy(space_id))
    }

    fn record_compute_debit(
        &self,
        debit: ComputeUsageDebit,
    ) -> BoxFuture<'_, Result<AccountCreditSummary, String>> {
        Box::pin(async move { self.cp.delegated_record_compute_debit(&debit).await })
    }

    fn check_or_reserve_credit(
        &self,
        space_id: Id,
        subject: Option<String>,
        budget: neha::billing::DeploymentBudget,
        reserve_micro_usd: Option<u64>,
    ) -> BoxFuture<
        '_,
        Option<
            Result<
                Option<neha_record::billing::ReservationGuard>,
                neha_record::billing::QuotaRefusal,
            >,
        >,
    > {
        Box::pin(async move {
            Some(
                self.cp
                    .delegated_check_or_reserve_credit(
                        space_id,
                        subject.as_deref(),
                        budget,
                        reserve_micro_usd,
                    )
                    .await,
            )
        })
    }
}

impl neha_space::server::HostedComputePricing for DeploymentRuntime {
    fn compute_policy(
        &self,
        space_id: Id,
    ) -> neha_space::server::BoxFuture<'_, Result<ComputePolicy, String>> {
        Box::pin(self.cp.delegated_compute_policy(space_id))
    }
}

fn host_provider_to_view(provider: &HostProviderRecord) -> ProviderView {
    ProviderView {
        id: provider.id,
        protocol: provider.protocol.clone(),
        base_url: provider.base_url.clone(),
        vendor: provider.vendor.clone(),
        metadata_vendor: None,
        discovery_mode: Some(neha::surface::ProviderDiscoveryMode::Named),
        owner: None,
        scope: neha::usage::ProviderScope::Deployment,
        name: Some(provider.name.clone()),
        enabled: (!provider.enabled).then_some(false),
    }
}

fn host_model_to_view(
    model: &HostModelRecord,
    is_default: bool,
    protocol: Option<neha::surface::ProviderProtocol>,
) -> ModelView {
    let thinks = model
        .thinking
        .as_ref()
        .is_some_and(neha::surface::Thinking::is_thinking);
    let speech = neha_record::state::speech_role_of(&model.name, protocol);
    let realtime = neha_record::state::realtime_dialog_of(&model.name, protocol);
    ModelView {
        id: model.id,
        provider: model.provider_id,
        name: model.name.clone(),
        context_limit: model.context_limit,
        max_output: model.max_output,
        reads_images: model.reads_images,
        thinks,
        tools: model.tools && realtime.is_none() && speech.is_none(),
        thinking: model.thinking.clone(),
        thinking_levels: legacy_thinking_levels(model.thinking.as_ref()),
        source: Some(neha::surface::ModelSource::Fallback),
        overrides: None,
        display_name: model.display_name.clone(),
        status: None,
        release_date: None,
        speech,
        realtime,
        metadata_unavailable: Some(false),
        field_sources: Some(neha::surface::ModelFieldSources {
            context_limit: "operator".to_owned(),
            max_output: "operator".to_owned(),
            reads_images: "operator".to_owned(),
            tools: "operator".to_owned(),
            thinking: "operator".to_owned(),
            pricing: Some("operator".to_owned()),
            speech: Some(neha::surface::SpeechFieldSource {
                role: speech,
                source: "name".to_owned(),
            }),
        }),
        pricing: model.pricing.clone(),
        scope: neha::usage::ProviderScope::Deployment,
        is_default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::surface::ProviderProtocol;
    use neha::usage::ModelPricing;

    #[test]
    fn deployment_search_uses_the_deterministic_ledger_provider() {
        let runtime = DeploymentRuntime::web_search_runtime(
            super::super::seam::ResolvedDeploymentWebSearch {
                provider: neha::surface::WebSearchProviderKind::DeepSeek,
                base_url: "https://api.deepseek.com/v1".to_owned(),
                api_key: "sk-test".to_owned(),
                provider_name: "DeepSeek Search".to_owned(),
                price_per_1k_micro_usd: Some(750_000),
            },
        );
        assert_eq!(
            runtime.provider_id,
            Id::from_deterministic(0, &[b"deployment-web-search"])
        );
        assert_eq!(runtime.provider_name, "DeepSeek Search");
        assert_eq!(
            runtime.provider,
            neha::surface::WebSearchProviderKind::DeepSeek
        );
        assert_eq!(runtime.base_url, "https://api.deepseek.com/v1");
        assert_eq!(runtime.price_per_1k_micro_usd, Some(750_000));
    }

    #[test]
    fn delegated_voice_models_lose_tools_in_the_projected_view() {
        let provider = Id::new();
        for name in [
            "whisper-1",
            "tts-1",
            "gpt-realtime",
            "qwen3.5-omni-flash-realtime",
        ] {
            let record = HostModelRecord {
                id: Id::new(),
                provider_id: provider,
                name: name.to_owned(),
                display_name: None,
                context_limit: 128_000,
                max_output: 8_192,
                reads_images: false,
                tools: true,
                thinking: None,
                pricing: Some(ModelPricing::free()),
                published: true,
                created_at: 1,
                updated_at: 1,
            };
            let view = host_model_to_view(&record, false, Some(ProviderProtocol::ChatCompletions));
            assert!(
                !view.tools,
                "{name} must not expose chat tools in the delegated view"
            );
            assert!(view.is_voice_only(), "{name} is voice-only");
        }
        let chat = HostModelRecord {
            id: Id::new(),
            provider_id: provider,
            name: "custom-chat".to_owned(),
            display_name: None,
            context_limit: 128_000,
            max_output: 8_192,
            reads_images: false,
            tools: true,
            thinking: None,
            pricing: Some(ModelPricing::free()),
            published: true,
            created_at: 1,
            updated_at: 1,
        };
        let view = host_model_to_view(&chat, false, Some(ProviderProtocol::ChatCompletions));
        assert!(view.tools, "a chat Model keeps its tools");
        assert!(!view.is_voice_only());
    }

    #[test]
    fn deployment_search_preserves_the_backend_and_allows_an_empty_searxng_key() {
        let runtime = DeploymentRuntime::web_search_runtime(
            super::super::seam::ResolvedDeploymentWebSearch {
                provider: neha::surface::WebSearchProviderKind::Searxng,
                base_url: "http://127.0.0.1:8080".to_owned(),
                api_key: String::new(),
                provider_name: "SearXNG".to_owned(),
                price_per_1k_micro_usd: Some(0),
            },
        );
        assert_eq!(
            runtime.provider,
            neha::surface::WebSearchProviderKind::Searxng
        );
        assert_eq!(runtime.base_url, "http://127.0.0.1:8080");
        assert!(runtime.api_key.is_empty());
        assert_eq!(runtime.price_per_1k_micro_usd, Some(0));
        assert!(format!("{runtime:?}").contains("api_key: \"<redacted>\""));
    }

    fn provider(name: &str, vendor: Option<&str>) -> HostProviderRecord {
        HostProviderRecord {
            id: Id::new(),
            name: name.to_owned(),
            protocol: "chat_completions".to_owned(),
            base_url: "https://api.example.com/v1".to_owned(),
            vendor: vendor.map(str::to_owned),
            sealed_api_key: Vec::new(),
            enabled: true,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn a_hosted_provider_keeps_its_name_out_of_its_vendor() {
        let view = host_provider_to_view(&provider("Acme Gateway", None));
        assert_eq!(view.name.as_deref(), Some("Acme Gateway"));
        assert_eq!(view.vendor, None, "a custom Provider names no vendor");
        assert_eq!(view.enabled, None, "an enabled Provider states no pause");

        let view = host_provider_to_view(&provider("OpenAI", Some("openai")));
        assert_eq!(view.name.as_deref(), Some("OpenAI"));
        assert_eq!(view.vendor.as_deref(), Some("openai"));
    }
}
