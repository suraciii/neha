//! Control Plane Deployment hosted Providers, Models, Space credit pools, and
//! the `DelegatedModels` implementation used by delegated Spaces.

use std::collections::{BTreeMap, HashMap, HashSet};

use neha::id::Id;
use neha::surface::{
    ModelFieldSources, ModelSource, ProviderDiscoveryMode, ProviderProtocol, SpaceCreditSummary,
    UsagePeriod,
};
use neha::time::Timestamp;
use neha::usage::{ModelPricing, ProviderScope, Usage};
use serde::{Deserialize, Serialize};

use crate::billing::{build_credit_summary, period_start_micros};
use crate::model::discover_models;
use crate::net::destination_is_allowed;
use crate::server::{
    BoxFuture, DelegatedModels, DeploymentModelCatalog, DeploymentModelRuntime,
    DeploymentUsageDebit,
};
use crate::state::{ModelView, ProviderView, legacy_thinking_levels};

use super::store::{
    HostDeploymentConfig, HostError, HostModelRecord, HostProviderRecord, HostSpaceCreditGrant,
    HostSpaceCreditRecord,
};
use super::{HostAccount, Hosting, HostingError};

const FALLBACK_CONTEXT_LIMIT: u32 = 128_000;
const FALLBACK_MAX_OUTPUT: u32 = 8_192;

/// Associated data binding one sealed Deployment Provider API key to its Provider ID.
fn provider_key_aad(provider_id: Id) -> Vec<u8> {
    let mut aad = b"neha/host-provider-key/v1\0".to_vec();
    aad.extend_from_slice(provider_id.to_string().as_bytes());
    aad
}

/// Request payload for adding a Deployment hosted Provider.
#[derive(Clone, Debug, Deserialize)]
pub struct AdminAddProviderRequest {
    /// Human-readable Provider label.
    #[serde(default)]
    pub name: Option<String>,
    /// Catalog vendor id (e.g. `openai`, `anthropic`), if using the catalog.
    #[serde(default)]
    pub vendor: Option<String>,
    /// Protocol (`chat_completions`, `openai_responses`, `anthropic_messages`).
    #[serde(default)]
    pub protocol: Option<ProviderProtocol>,
    /// Endpoint base URL (required for custom providers; optional override for catalog).
    #[serde(default)]
    pub base_url: Option<String>,
    /// Upstream API key (sealed at rest in Control Plane DB, never returned).
    pub api_key: String,
    /// Discover Models from the endpoint instead of declaring them manually.
    #[serde(default)]
    pub discover: bool,
    /// Explicitly declared Models for custom endpoints.
    #[serde(default)]
    pub models: Vec<AdminModelDeclaration>,
    /// Model names to publish immediately (only allowed for Models with pricing).
    #[serde(default)]
    pub publish_models: Vec<String>,
}

/// One Model declared when adding a custom Deployment Provider.
#[derive(Clone, Debug, Deserialize)]
pub struct AdminModelDeclaration {
    pub name: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub context_limit: Option<u32>,
    #[serde(default)]
    pub max_output: Option<u32>,
    #[serde(default)]
    pub reads_images: Option<bool>,
    #[serde(default)]
    pub tools: Option<bool>,
    #[serde(default)]
    pub pricing: Option<ModelPricing>,
    #[serde(default)]
    pub published: Option<bool>,
}

/// Request payload for updating one Deployment hosted Model.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct AdminUpdateModelRequest {
    #[serde(default)]
    pub display_name: Option<Option<String>>,
    #[serde(default)]
    pub pricing: Option<Option<ModelPricing>>,
    #[serde(default)]
    pub published: Option<bool>,
    #[serde(default)]
    pub is_default: Option<bool>,
    #[serde(default)]
    pub tools: Option<bool>,
    #[serde(default)]
    pub reads_images: Option<bool>,
    #[serde(default)]
    pub context_limit: Option<u32>,
    #[serde(default)]
    pub max_output: Option<u32>,
}

/// Request payload for updating global Deployment billing policy.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct AdminBillingConfigPatch {
    #[serde(default)]
    pub managed_models_paused: Option<bool>,
    #[serde(default)]
    pub default_initial_credit_micro_usd: Option<u64>,
    #[serde(default)]
    pub default_model_id: Option<Option<Id>>,
}

/// Public Operator-facing view of a Deployment Provider (never exposes API keys).
#[derive(Clone, Debug, Serialize)]
pub struct AdminProviderView {
    pub id: Id,
    pub name: String,
    pub protocol: String,
    pub base_url: String,
    pub vendor: Option<String>,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub model_count: usize,
    pub published_count: usize,
}

/// Public Operator-facing view of a Deployment Model.
#[derive(Clone, Debug, Serialize)]
pub struct AdminModelView {
    pub id: Id,
    pub provider_id: Id,
    pub provider_name: String,
    pub name: String,
    pub display_name: Option<String>,
    pub context_limit: u32,
    pub max_output: u32,
    pub reads_images: bool,
    pub tools: bool,
    pub pricing: Option<ModelPricing>,
    pub published: bool,
    pub is_default: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Operator-facing view of one Space's credit balance.
#[derive(Clone, Debug, Serialize)]
pub struct AdminSpaceCreditRow {
    pub space_id: Id,
    pub space_name: String,
    pub space_address: String,
    pub space_status: String,
    pub owner_email: String,
    pub granted_micro_usd: u64,
    pub spent_micro_usd: u64,
    pub remaining_micro_usd: u64,
    pub suspended: bool,
    pub updated_at: i64,
}

/// Overview returned by `GET /api/host/admin/credits`.
#[derive(Clone, Debug, Serialize)]
pub struct AdminCreditsOverview {
    pub config: HostDeploymentConfig,
    pub total_granted_micro_usd: u64,
    pub total_spent_micro_usd: u64,
    pub active_remaining_exposure_micro_usd: u64,
    pub deleted_frozen_remaining_micro_usd: u64,
    pub spaces: Vec<AdminSpaceCreditRow>,
}

/// Detail returned by `GET /api/host/admin/credits/{space_id}`.
#[derive(Clone, Debug, Serialize)]
pub struct AdminSpaceCreditDetail {
    pub space: AdminSpaceCreditRow,
    pub grants: Vec<HostSpaceCreditGrant>,
}

/// Operator-facing Deployment hosted Model usage summary.
#[derive(Clone, Debug, Serialize)]
pub struct AdminUsageSummary {
    pub period: UsagePeriod,
    pub total_cost_micro_usd: u64,
    pub cache_savings_micro_usd: u64,
    pub active_remaining_exposure_micro_usd: u64,
    pub usage: Usage,
    pub calls: u64,
    pub daily: Vec<AdminDailyUsage>,
    pub by_space: Vec<AdminSpaceUsageRow>,
    pub by_model: Vec<AdminModelUsageRow>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AdminDailyUsage {
    pub day: String,
    pub cost_micro_usd: u64,
    pub tokens: u64,
    pub calls: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct AdminSpaceUsageRow {
    pub space_id: Id,
    pub space_name: String,
    pub space_address: String,
    pub calls: u64,
    pub usage: Usage,
    pub cost_micro_usd: u64,
    pub remaining_micro_usd: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct AdminModelUsageRow {
    pub provider_id: Id,
    pub provider_name: String,
    pub model_name: String,
    pub calls: u64,
    pub usage: Usage,
    pub cost_micro_usd: u64,
    pub cache_savings_micro_usd: u64,
}

fn host_provider_to_view(provider: &HostProviderRecord) -> ProviderView {
    ProviderView {
        id: provider.id,
        protocol: provider.protocol.clone(),
        base_url: provider.base_url.clone(),
        vendor: provider
            .vendor
            .clone()
            .or_else(|| Some(provider.name.clone())),
        metadata_vendor: None,
        discovery_mode: Some(ProviderDiscoveryMode::Named),
        owner: None,
        scope: ProviderScope::Deployment,
    }
}

fn host_model_to_view(model: &HostModelRecord, is_default: bool) -> ModelView {
    let thinks = model
        .thinking
        .as_ref()
        .is_some_and(neha::surface::Thinking::is_thinking);
    ModelView {
        id: model.id,
        provider: model.provider_id,
        name: model.name.clone(),
        context_limit: model.context_limit,
        max_output: model.max_output,
        reads_images: model.reads_images,
        thinks,
        tools: model.tools,
        thinking: model.thinking.clone(),
        thinking_levels: legacy_thinking_levels(model.thinking.as_ref()),
        source: Some(ModelSource::Fallback),
        overrides: None,
        display_name: model.display_name.clone(),
        status: None,
        release_date: None,
        metadata_unavailable: Some(false),
        field_sources: Some(ModelFieldSources {
            context_limit: "operator".to_owned(),
            max_output: "operator".to_owned(),
            reads_images: "operator".to_owned(),
            tools: "operator".to_owned(),
            thinking: "operator".to_owned(),
            pricing: Some("operator".to_owned()),
        }),
        pricing: model.pricing.clone(),
        scope: ProviderScope::Deployment,
        is_default,
    }
}

/// Summary of one catalog vendor available when connecting a Deployment Provider.
#[derive(Clone, Debug, Serialize)]
pub struct AdminCatalogVendor {
    pub id: String,
    pub name: String,
    pub protocol: Option<ProviderProtocol>,
    pub base_url: Option<String>,
    pub model_count: usize,
    pub priced_model_count: usize,
}

impl Hosting {
    fn validate_deployment_provider_url(&self, base_url: &str) -> Result<(), HostingError> {
        let parsed = reqwest::Url::parse(base_url).map_err(|_| {
            HostingError::Message(format!(
                "invalid Deployment Provider base_url {base_url:?}; provide an http or https URL"
            ))
        })?;
        let Some(host) = parsed.host_str() else {
            return Err(HostingError::Message(format!(
                "invalid Deployment Provider base_url {base_url:?}; provide an http or https URL"
            )));
        };
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(HostingError::Message(format!(
                "invalid Deployment Provider base_url {base_url:?}; provide an http or https URL"
            )));
        }
        if !self.policy.security.allow_private_endpoints && !destination_is_allowed(host, false) {
            return Err(HostingError::Message(
                "Deployment Provider base_url cannot target private or loopback network addresses"
                    .to_owned(),
            ));
        }
        Ok(())
    }

    /// Lists supported catalog vendors for connecting Deployment Providers (Operator only).
    pub async fn admin_list_catalog_vendors(
        &self,
        operator: &HostAccount,
    ) -> Result<Vec<AdminCatalogVendor>, HostingError> {
        Self::require_operator(operator, "only an Operator manages Deployment Providers")?;
        let catalog = self
            .catalog
            .catalog()
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        let mut vendors: Vec<AdminCatalogVendor> = catalog
            .providers()
            .filter(|entry| entry.protocol().is_some())
            .map(|entry| AdminCatalogVendor {
                id: entry.id.clone(),
                name: entry.name.clone(),
                protocol: entry.protocol(),
                base_url: entry.base_url(),
                model_count: entry.models.len(),
                priced_model_count: entry
                    .models
                    .values()
                    .filter(|m| m.pricing.is_some())
                    .count(),
            })
            .collect();
        vendors.sort_by_key(|a| a.name.to_lowercase());
        Ok(vendors)
    }

    fn seal_provider_key(&self, provider_id: Id, api_key: &str) -> Result<Vec<u8>, HostingError> {
        let aad = provider_key_aad(provider_id);
        crate::crypto::seal(&self.key, api_key.as_bytes(), &aad).map_err(|_| {
            HostingError::Message("cannot seal the Deployment Provider API key".to_owned())
        })
    }

    fn open_provider_key(&self, provider_id: Id, sealed: &[u8]) -> Result<String, HostingError> {
        let aad = provider_key_aad(provider_id);
        let bytes = crate::crypto::open(&self.key, sealed, &aad).map_err(|_| {
            HostingError::Message("cannot open the Deployment Provider API key".to_owned())
        })?;
        String::from_utf8(bytes).map_err(|_| {
            HostingError::Message("the Deployment Provider API key is not UTF-8".to_owned())
        })
    }

    /// Lists all Deployment hosted Providers (Operator only).
    pub async fn admin_list_deployment_providers(
        &self,
        operator: &HostAccount,
    ) -> Result<(HostDeploymentConfig, Vec<AdminProviderView>), HostingError> {
        Self::require_operator(operator, "only an Operator manages Deployment Providers")?;
        let config = self.store.deployment_config().await?;
        let providers = self.store.list_host_providers().await?;
        let models = self.store.list_host_models(None).await?;
        let mut total_by_provider: HashMap<Id, usize> = HashMap::new();
        let mut published_by_provider: HashMap<Id, usize> = HashMap::new();
        for model in &models {
            *total_by_provider.entry(model.provider_id).or_default() += 1;
            if model.published {
                *published_by_provider.entry(model.provider_id).or_default() += 1;
            }
        }
        let views = providers
            .into_iter()
            .map(|p| AdminProviderView {
                model_count: total_by_provider.get(&p.id).copied().unwrap_or(0),
                published_count: published_by_provider.get(&p.id).copied().unwrap_or(0),
                id: p.id,
                name: p.name,
                protocol: p.protocol,
                base_url: p.base_url,
                vendor: p.vendor,
                enabled: p.enabled,
                created_at: p.created_at,
                updated_at: p.updated_at,
            })
            .collect();
        Ok((config, views))
    }

    /// Connects a new Deployment hosted Provider and its Models (Operator only).
    pub async fn admin_add_deployment_provider(
        &self,
        operator: &HostAccount,
        request: AdminAddProviderRequest,
    ) -> Result<(AdminProviderView, Vec<AdminModelView>), HostingError> {
        Self::require_operator(operator, "only an Operator manages Deployment Providers")?;
        self.reject_single_origin_mutation()?;
        if request.api_key.trim().is_empty() {
            return Err(HostingError::Message(
                "a Deployment Provider API key cannot be empty".to_owned(),
            ));
        }

        let now = Timestamp::now().as_microseconds();
        let provider_id = Id::new();
        let publish_set: HashSet<&str> =
            request.publish_models.iter().map(String::as_str).collect();

        let (name, protocol, base_url, vendor, models) = if let Some(vendor_id) =
            request.vendor.as_deref().filter(|v| !v.trim().is_empty())
        {
            let catalog = self
                .catalog
                .catalog()
                .await
                .map_err(|error| HostingError::Message(error.to_string()))?;
            let entry = catalog.provider(vendor_id).ok_or_else(|| {
                HostingError::Message(format!("the catalog has no vendor {vendor_id:?}"))
            })?;
            let protocol = request
                .protocol
                .or_else(|| entry.protocol())
                .ok_or_else(|| {
                    HostingError::Message(format!(
                        "the catalog vendor {vendor_id:?} speaks no protocol Neha implements"
                    ))
                })?;
            let base_url = request
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .map(str::to_owned)
                .or_else(|| entry.base_url())
                .ok_or_else(|| {
                    HostingError::Message(format!(
                        "the catalog vendor {vendor_id:?} names no usable base URL; pass base_url"
                    ))
                })?;
            self.validate_deployment_provider_url(&base_url)?;
            let name = request
                .name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| entry.name.clone());
            let mut models = Vec::new();
            for item in entry.models.values() {
                let want_publish = publish_set.contains(item.id.as_str());
                if want_publish && item.pricing.is_none() {
                    return Err(HostingError::Message(format!(
                        "Model {:?} has no catalog pricing and cannot be published until pricing is set",
                        item.id
                    )));
                }
                models.push(HostModelRecord {
                    id: Id::new(),
                    provider_id,
                    name: item.id.clone(),
                    display_name: (item.name != item.id).then(|| item.name.clone()),
                    context_limit: if item.context_limit_stated {
                        item.context_limit
                    } else {
                        FALLBACK_CONTEXT_LIMIT
                    },
                    max_output: if item.max_output_stated {
                        item.max_output
                    } else {
                        FALLBACK_MAX_OUTPUT
                    },
                    reads_images: item.reads_images,
                    tools: item.tool_call,
                    thinking: item.thinking_for(protocol),
                    pricing: item.pricing.clone(),
                    published: want_publish && item.pricing.is_some(),
                    created_at: now,
                    updated_at: now,
                });
            }
            if models.is_empty() {
                return Err(HostingError::Message(format!(
                    "the catalog vendor {vendor_id:?} names no Models"
                )));
            }
            (name, protocol, base_url, Some(vendor_id.to_owned()), models)
        } else {
            let protocol = request.protocol.ok_or_else(|| {
                HostingError::Message(
                    "a custom Deployment Provider requires protocol (chat_completions, openai_responses, or anthropic_messages)".to_owned(),
                )
            })?;
            let base_url = request
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .ok_or_else(|| {
                    HostingError::Message(
                        "a custom Deployment Provider requires base_url".to_owned(),
                    )
                })?
                .to_owned();
            self.validate_deployment_provider_url(&base_url)?;
            let name = request
                .name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| base_url.clone());

            let models = if request.discover {
                let discovered =
                    discover_models(&base_url, &request.api_key, protocol, self.policy.security)
                        .await
                        .map_err(|error| HostingError::Message(error.to_string()))?;
                if discovered.is_empty() {
                    return Err(HostingError::Message(
                        "the endpoint discovered no Models".to_owned(),
                    ));
                }
                discovered
                    .into_iter()
                    .map(|item| HostModelRecord {
                        id: Id::new(),
                        provider_id,
                        name: item.name,
                        display_name: item.display_name,
                        context_limit: item.context_limit.unwrap_or(FALLBACK_CONTEXT_LIMIT),
                        max_output: item.max_output.unwrap_or(FALLBACK_MAX_OUTPUT),
                        reads_images: false,
                        tools: true,
                        thinking: None,
                        pricing: None,
                        published: false,
                        created_at: now,
                        updated_at: now,
                    })
                    .collect()
            } else {
                if request.models.is_empty() {
                    return Err(HostingError::Message(
                        "a custom Deployment Provider requires at least one Model or discover=true"
                            .to_owned(),
                    ));
                }
                let mut seen = HashSet::new();
                let mut rows = Vec::with_capacity(request.models.len());
                for decl in request.models {
                    let model_name = decl.name.trim().to_owned();
                    if model_name.is_empty() {
                        return Err(HostingError::Message("a Model needs a name".to_owned()));
                    }
                    if !seen.insert(model_name.clone()) {
                        return Err(HostingError::Message(format!(
                            "Model {model_name:?} is declared twice"
                        )));
                    }
                    let want_publish = decl
                        .published
                        .unwrap_or_else(|| publish_set.contains(model_name.as_str()));
                    if want_publish && decl.pricing.is_none() {
                        return Err(HostingError::Message(format!(
                            "Model {model_name:?} needs pricing before it can be published (use $0 for free models)"
                        )));
                    }
                    rows.push(HostModelRecord {
                        id: Id::new(),
                        provider_id,
                        name: model_name,
                        display_name: decl.display_name,
                        context_limit: decl.context_limit.unwrap_or(FALLBACK_CONTEXT_LIMIT),
                        max_output: decl.max_output.unwrap_or(FALLBACK_MAX_OUTPUT),
                        reads_images: decl.reads_images.unwrap_or(false),
                        tools: decl.tools.unwrap_or(true),
                        thinking: None,
                        pricing: decl.pricing,
                        published: want_publish,
                        created_at: now,
                        updated_at: now,
                    });
                }
                rows
            };
            (name, protocol, base_url, None, models)
        };

        for wanted in &publish_set {
            if !models.iter().any(|model| model.name == *wanted) {
                return Err(HostingError::Message(format!(
                    "publish_models names unknown Model {wanted:?}"
                )));
            }
        }

        let protocol_str = serde_json::to_value(protocol)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .ok_or_else(|| HostingError::Message("invalid protocol".to_owned()))?;
        let sealed_api_key = self.seal_provider_key(provider_id, &request.api_key)?;
        let provider = HostProviderRecord {
            id: provider_id,
            name: name.clone(),
            protocol: protocol_str,
            base_url,
            vendor,
            sealed_api_key,
            enabled: true,
            created_at: now,
            updated_at: now,
        };
        self.store
            .insert_host_provider_with_models(&provider, &models)
            .await?;

        // If no recommended Deployment default Model exists yet and we just
        // published a tool-capable Model, adopt the first published one.
        let mut config = self.store.deployment_config().await?;
        if config.default_model_id.is_none()
            && let Some(first_published) = models.iter().find(|m| m.published && m.tools)
        {
            config.default_model_id = Some(first_published.id);
            config.updated_at = now;
            self.store.set_deployment_config(&config).await?;
        }

        let published_count = models.iter().filter(|m| m.published).count();
        let provider_view = AdminProviderView {
            id: provider.id,
            name: provider.name.clone(),
            protocol: provider.protocol,
            base_url: provider.base_url,
            vendor: provider.vendor,
            enabled: provider.enabled,
            created_at: provider.created_at,
            updated_at: provider.updated_at,
            model_count: models.len(),
            published_count,
        };
        let model_views = models
            .into_iter()
            .map(|m| AdminModelView {
                is_default: config.default_model_id == Some(m.id),
                provider_name: name.clone(),
                id: m.id,
                provider_id: m.provider_id,
                name: m.name,
                display_name: m.display_name,
                context_limit: m.context_limit,
                max_output: m.max_output,
                reads_images: m.reads_images,
                tools: m.tools,
                pricing: m.pricing,
                published: m.published,
                created_at: m.created_at,
                updated_at: m.updated_at,
            })
            .collect();
        Ok((provider_view, model_views))
    }

    /// Deletes one Deployment Provider and its Models (Operator only).
    pub async fn admin_delete_deployment_provider(
        &self,
        operator: &HostAccount,
        provider_id: Id,
    ) -> Result<bool, HostingError> {
        Self::require_operator(operator, "only an Operator manages Deployment Providers")?;
        self.reject_single_origin_mutation()?;
        Ok(self.store.delete_host_provider(provider_id).await?)
    }

    /// Lists all Deployment Models across all Deployment Providers (Operator only).
    pub async fn admin_list_deployment_models(
        &self,
        operator: &HostAccount,
    ) -> Result<(HostDeploymentConfig, Vec<AdminModelView>), HostingError> {
        Self::require_operator(operator, "only an Operator manages Deployment Models")?;
        let config = self.store.deployment_config().await?;
        let providers: HashMap<Id, String> = self
            .store
            .list_host_providers()
            .await?
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect();
        let models = self.store.list_host_models(None).await?;
        let views = models
            .into_iter()
            .map(|m| AdminModelView {
                is_default: config.default_model_id == Some(m.id),
                provider_name: providers
                    .get(&m.provider_id)
                    .cloned()
                    .unwrap_or_else(|| "Deployment".to_owned()),
                id: m.id,
                provider_id: m.provider_id,
                name: m.name,
                display_name: m.display_name,
                context_limit: m.context_limit,
                max_output: m.max_output,
                reads_images: m.reads_images,
                tools: m.tools,
                pricing: m.pricing,
                published: m.published,
                created_at: m.created_at,
                updated_at: m.updated_at,
            })
            .collect();
        Ok((config, views))
    }

    /// Updates pricing, publish state, or recommended default status of one Deployment Model.
    pub async fn admin_update_deployment_model(
        &self,
        operator: &HostAccount,
        model_id: Id,
        patch: AdminUpdateModelRequest,
    ) -> Result<AdminModelView, HostingError> {
        Self::require_operator(operator, "only an Operator manages Deployment Models")?;
        self.reject_single_origin_mutation()?;
        let mut model = self
            .store
            .host_model(model_id)
            .await?
            .ok_or(HostingError::NotFound("no such Deployment Model"))?;
        let now = Timestamp::now().as_microseconds();
        if let Some(display_name) = patch.display_name {
            model.display_name = display_name;
        }
        if let Some(pricing) = patch.pricing {
            model.pricing = pricing;
        }
        if let Some(tools) = patch.tools {
            model.tools = tools;
        }
        if let Some(reads_images) = patch.reads_images {
            model.reads_images = reads_images;
        }
        if let Some(context_limit) = patch.context_limit {
            if context_limit == 0 {
                return Err(HostingError::Message(
                    "context_limit must be positive".to_owned(),
                ));
            }
            model.context_limit = context_limit;
        }
        if let Some(max_output) = patch.max_output {
            if max_output == 0 {
                return Err(HostingError::Message(
                    "max_output must be positive".to_owned(),
                ));
            }
            model.max_output = max_output;
        }
        if let Some(published) = patch.published {
            model.published = published;
        }
        if model.published && model.pricing.is_none() {
            return Err(HostingError::Message(
                "a Deployment hosted Model needs pricing before it can be published (use $0 for free models)".to_owned(),
            ));
        }

        // Validate all default-Model invariants BEFORE persisting any changes to
        // `host_models` so a rejected PATCH leaves nothing half-written.
        let mut config = self.store.deployment_config().await?;
        let mut config_changed = false;
        if let Some(is_default) = patch.is_default {
            if is_default {
                if !model.published {
                    return Err(HostingError::Message(
                        "publish the Model before setting it as the Deployment default".to_owned(),
                    ));
                }
                if !model.tools {
                    return Err(HostingError::Message(
                        "the Deployment default Model must support tool calls".to_owned(),
                    ));
                }
                config.default_model_id = Some(model.id);
                config_changed = true;
            } else if config.default_model_id == Some(model.id) {
                config.default_model_id = None;
                config_changed = true;
            }
        }
        if config.default_model_id == Some(model.id) {
            if !model.published {
                config.default_model_id = None;
                config_changed = true;
            } else if !model.tools {
                return Err(HostingError::Message(
                    "the Deployment default Model must support tool calls".to_owned(),
                ));
            }
        }

        model.updated_at = now;
        self.store.update_host_model(&model).await?;
        if config_changed {
            config.updated_at = now;
            self.store.set_deployment_config(&config).await?;
        }

        let provider_name = self
            .store
            .host_provider(model.provider_id)
            .await?
            .map_or_else(|| "Deployment".to_owned(), |p| p.name);
        Ok(AdminModelView {
            is_default: config.default_model_id == Some(model.id),
            provider_name,
            id: model.id,
            provider_id: model.provider_id,
            name: model.name,
            display_name: model.display_name,
            context_limit: model.context_limit,
            max_output: model.max_output,
            reads_images: model.reads_images,
            tools: model.tools,
            pricing: model.pricing,
            published: model.published,
            created_at: model.created_at,
            updated_at: model.updated_at,
        })
    }

    /// Updates global Deployment billing configuration (pause kill switch, initial credit, default model).
    pub async fn admin_update_billing_config(
        &self,
        operator: &HostAccount,
        patch: AdminBillingConfigPatch,
    ) -> Result<HostDeploymentConfig, HostingError> {
        Self::require_operator(operator, "only an Operator manages Deployment billing")?;
        self.reject_single_origin_mutation()?;
        let mut config = self.store.deployment_config().await?;
        if let Some(paused) = patch.managed_models_paused {
            config.managed_models_paused = paused;
        }
        if let Some(initial) = patch.default_initial_credit_micro_usd {
            config.default_initial_credit_micro_usd = initial;
        }
        if let Some(default_model_id) = patch.default_model_id {
            if let Some(id) = default_model_id {
                let model = self
                    .store
                    .host_model(id)
                    .await?
                    .ok_or(HostingError::NotFound("no such Deployment Model"))?;
                if !model.published || !model.tools {
                    return Err(HostingError::Message(
                        "the Deployment default Model must be published and support tool calls"
                            .to_owned(),
                    ));
                }
            }
            config.default_model_id = default_model_id;
        }
        config.updated_at = Timestamp::now().as_microseconds();
        self.store.set_deployment_config(&config).await?;
        Ok(config)
    }

    /// Lists all Spaces and their Deployment credit balances with committed exposure totals.
    pub async fn admin_list_space_credits(
        &self,
        operator: &HostAccount,
    ) -> Result<AdminCreditsOverview, HostingError> {
        Self::require_operator(operator, "only an Operator views Space credits")?;
        let config = self.store.deployment_config().await?;
        let spaces = self.store.all_space_rows().await?;
        let accounts: HashMap<Id, String> = self
            .store
            .all_accounts()
            .await?
            .into_iter()
            .map(|a| {
                let label = a.email.or(a.username).unwrap_or(a.display_name);
                (a.id, label)
            })
            .collect();
        let credits: HashMap<Id, HostSpaceCreditRecord> = self
            .store
            .list_space_credits()
            .await?
            .into_iter()
            .map(|c| (c.space_id, c))
            .collect();

        let mut total_granted = 0u64;
        let mut total_spent = 0u64;
        let mut active_remaining = 0u64;
        let mut deleted_frozen = 0u64;
        let mut rows = Vec::with_capacity(spaces.len());

        for space in spaces {
            let credit = credits
                .get(&space.id)
                .cloned()
                .unwrap_or_else(|| HostSpaceCreditRecord {
                    space_id: space.id,
                    ..HostSpaceCreditRecord::default()
                });
            let remaining = credit
                .granted_micro_usd
                .saturating_sub(credit.spent_micro_usd);
            total_granted = total_granted.saturating_add(credit.granted_micro_usd);
            total_spent = total_spent.saturating_add(credit.spent_micro_usd);
            if space.deleted_at.is_some() || space.status == "deleted" {
                deleted_frozen = deleted_frozen.saturating_add(remaining);
            } else {
                active_remaining = active_remaining.saturating_add(remaining);
            }
            rows.push(AdminSpaceCreditRow {
                space_id: space.id,
                space_name: space.name,
                space_address: space.address,
                space_status: space.status,
                owner_email: accounts
                    .get(&space.owner_account_id)
                    .cloned()
                    .unwrap_or_default(),
                granted_micro_usd: credit.granted_micro_usd,
                spent_micro_usd: credit.spent_micro_usd,
                remaining_micro_usd: remaining,
                suspended: credit.suspended,
                updated_at: credit.updated_at,
            });
        }
        rows.sort_by(|a, b| {
            b.remaining_micro_usd
                .cmp(&a.remaining_micro_usd)
                .then_with(|| a.space_name.cmp(&b.space_name))
        });

        Ok(AdminCreditsOverview {
            config,
            total_granted_micro_usd: total_granted,
            total_spent_micro_usd: total_spent,
            active_remaining_exposure_micro_usd: active_remaining,
            deleted_frozen_remaining_micro_usd: deleted_frozen,
            spaces: rows,
        })
    }

    /// Returns one Space's credit balance and immutable grant/revoke audit ledger.
    pub async fn admin_space_credit_detail(
        &self,
        operator: &HostAccount,
        space_id: Id,
    ) -> Result<AdminSpaceCreditDetail, HostingError> {
        Self::require_operator(operator, "only an Operator views Space credits")?;
        let space = self
            .store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        let owner_email = self
            .store
            .account(space.owner_account_id)
            .await?
            .and_then(|a| a.email.or(a.username))
            .unwrap_or_default();
        let credit =
            self.store
                .space_credit(space_id)
                .await?
                .unwrap_or_else(|| HostSpaceCreditRecord {
                    space_id,
                    ..HostSpaceCreditRecord::default()
                });
        let remaining = credit
            .granted_micro_usd
            .saturating_sub(credit.spent_micro_usd);
        let grants = self.store.list_space_credit_grants(space_id).await?;
        Ok(AdminSpaceCreditDetail {
            space: AdminSpaceCreditRow {
                space_id: space.id,
                space_name: space.name,
                space_address: space.address,
                space_status: space.status,
                owner_email,
                granted_micro_usd: credit.granted_micro_usd,
                spent_micro_usd: credit.spent_micro_usd,
                remaining_micro_usd: remaining,
                suspended: credit.suspended,
                updated_at: credit.updated_at,
            },
            grants,
        })
    }

    /// Grants positive Deployment credit to one Space (Operator only).
    pub async fn admin_grant_space_credit(
        &self,
        operator: &HostAccount,
        space_id: Id,
        amount_micro_usd: u64,
        note: Option<&str>,
    ) -> Result<HostSpaceCreditRecord, HostingError> {
        Self::require_operator(operator, "only an Operator grants Space credits")?;
        self.reject_single_origin_mutation()?;
        let space = self
            .store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.deleted_at.is_some() || space.status == "deleted" {
            return Err(HostingError::Message(
                "cannot grant credit to a deleted Space; restore it first".to_owned(),
            ));
        }
        let note = note.map(str::trim).filter(|n| !n.is_empty());
        Ok(self
            .store
            .grant_space_credit(space_id, amount_micro_usd, note, operator.id)
            .await?)
    }

    /// Revokes remaining Deployment credit from one Space (Operator only).
    pub async fn admin_revoke_space_credit(
        &self,
        operator: &HostAccount,
        space_id: Id,
        amount_micro_usd: u64,
        note: Option<&str>,
    ) -> Result<HostSpaceCreditRecord, HostingError> {
        Self::require_operator(operator, "only an Operator revokes Space credits")?;
        self.reject_single_origin_mutation()?;
        self.store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        let note = note.map(str::trim).filter(|n| !n.is_empty());
        Ok(self
            .store
            .revoke_space_credit(space_id, amount_micro_usd, note, operator.id)
            .await?)
    }

    /// Suspends or resumes one Space's access to Deployment hosted Models (Operator only).
    pub async fn admin_set_space_credit_suspended(
        &self,
        operator: &HostAccount,
        space_id: Id,
        suspended: bool,
    ) -> Result<HostSpaceCreditRecord, HostingError> {
        Self::require_operator(operator, "only an Operator suspends Space credits")?;
        self.reject_single_origin_mutation()?;
        self.store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        Ok(self
            .store
            .set_space_credit_suspended(space_id, suspended)
            .await?)
    }

    /// Returns Deployment hosted Model usage analytics across Spaces (Operator only).
    /// Contains only Deployment Model metrics — never Space/Personal spend or chat content.
    pub async fn admin_deployment_usage(
        &self,
        operator: &HostAccount,
        period: UsagePeriod,
        space_filter: Option<Id>,
    ) -> Result<AdminUsageSummary, HostingError> {
        Self::require_operator(operator, "only an Operator views Deployment usage")?;
        let now = Timestamp::now();
        let since = period_start_micros(period, now);
        let rows = self
            .store
            .list_deployment_usage(since, space_filter)
            .await?;
        let spaces: HashMap<Id, (String, String, bool)> = self
            .store
            .all_space_rows()
            .await?
            .into_iter()
            .map(|s| {
                let deleted = s.deleted_at.is_some() || s.status == "deleted";
                (s.id, (s.name, s.address, deleted))
            })
            .collect();
        let credits: HashMap<Id, HostSpaceCreditRecord> = self
            .store
            .list_space_credits()
            .await?
            .into_iter()
            .map(|c| (c.space_id, c))
            .collect();
        let providers: HashMap<Id, String> = self
            .store
            .list_host_providers()
            .await?
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect();

        let active_remaining_exposure_micro_usd: u64 = credits
            .values()
            .filter(|c| {
                spaces
                    .get(&c.space_id)
                    .is_some_and(|(_, _, deleted)| !deleted)
            })
            .map(|c| c.granted_micro_usd.saturating_sub(c.spent_micro_usd))
            .fold(0u64, u64::saturating_add);

        let mut total_cost = 0u64;
        let mut cache_savings = 0u64;
        let mut total_usage = Usage::default();
        let mut calls = 0u64;
        let mut daily_map: BTreeMap<String, AdminDailyUsage> = BTreeMap::new();
        let mut space_map: HashMap<Id, (u64, Usage, u64)> = HashMap::new();
        let mut model_map: HashMap<(Id, String), (u64, Usage, u64, u64)> = HashMap::new();

        for row in rows {
            calls = calls.saturating_add(1);
            total_cost = total_cost.saturating_add(row.cost_micro_usd);
            cache_savings = cache_savings.saturating_add(row.cache_savings_micro_usd);
            total_usage += row.usage;

            let day = daily_map
                .entry(row.day_key.clone())
                .or_insert_with(|| AdminDailyUsage {
                    day: row.day_key,
                    cost_micro_usd: 0,
                    tokens: 0,
                    calls: 0,
                });
            day.cost_micro_usd = day.cost_micro_usd.saturating_add(row.cost_micro_usd);
            day.tokens = day.tokens.saturating_add(row.usage.budgeted());
            day.calls = day.calls.saturating_add(1);

            let space_entry = space_map
                .entry(row.space_id)
                .or_insert_with(|| (0, Usage::default(), 0));
            space_entry.0 = space_entry.0.saturating_add(1);
            space_entry.1 += row.usage;
            space_entry.2 = space_entry.2.saturating_add(row.cost_micro_usd);

            let model_entry = model_map
                .entry((row.provider_id, row.model_name))
                .or_insert_with(|| (0, Usage::default(), 0, 0));
            model_entry.0 = model_entry.0.saturating_add(1);
            model_entry.1 += row.usage;
            model_entry.2 = model_entry.2.saturating_add(row.cost_micro_usd);
            model_entry.3 = model_entry.3.saturating_add(row.cache_savings_micro_usd);
        }

        let mut by_space: Vec<AdminSpaceUsageRow> = space_map
            .into_iter()
            .map(|(space_id, (calls, usage, cost))| {
                let (space_name, space_address) = spaces
                    .get(&space_id)
                    .map(|(n, a, _)| (n.clone(), a.clone()))
                    .unwrap_or_else(|| ("Deleted Space".to_owned(), String::new()));
                let remaining = credits
                    .get(&space_id)
                    .map_or(0, |c| c.granted_micro_usd.saturating_sub(c.spent_micro_usd));
                AdminSpaceUsageRow {
                    space_id,
                    space_name,
                    space_address,
                    calls,
                    usage,
                    cost_micro_usd: cost,
                    remaining_micro_usd: remaining,
                }
            })
            .collect();
        by_space.sort_by_key(|a| std::cmp::Reverse(a.cost_micro_usd));

        let mut by_model: Vec<AdminModelUsageRow> = model_map
            .into_iter()
            .map(
                |((provider_id, model_name), (calls, usage, cost, savings))| AdminModelUsageRow {
                    provider_id,
                    provider_name: providers
                        .get(&provider_id)
                        .cloned()
                        .unwrap_or_else(|| "Deployment".to_owned()),
                    model_name,
                    calls,
                    usage,
                    cost_micro_usd: cost,
                    cache_savings_micro_usd: savings,
                },
            )
            .collect();
        by_model.sort_by_key(|a| std::cmp::Reverse(a.cost_micro_usd));

        Ok(AdminUsageSummary {
            period,
            total_cost_micro_usd: total_cost,
            cache_savings_micro_usd: cache_savings,
            active_remaining_exposure_micro_usd,
            usage: total_usage,
            calls,
            daily: daily_map.into_values().collect(),
            by_space,
            by_model,
        })
    }
}

impl DelegatedModels for Hosting {
    fn catalog(&self, space_id: Id) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
        Box::pin(async move {
            let config = self
                .store
                .deployment_config()
                .await
                .map_err(|error| error.to_string())?;
            let credit = self
                .store
                .space_credit(space_id)
                .await
                .map_err(|error| error.to_string())?;
            let ever_funded = credit
                .as_ref()
                .is_some_and(|c| c.granted_micro_usd > 0 || c.suspended);
            let funded = !config.managed_models_paused
                && credit
                    .as_ref()
                    .is_some_and(|c| !c.suspended && c.granted_micro_usd > c.spent_micro_usd);
            let providers = self
                .store
                .list_host_providers()
                .await
                .map_err(|error| error.to_string())?;
            let enabled_providers: HashMap<Id, HostProviderRecord> = providers
                .into_iter()
                .filter(|provider| provider.enabled)
                .map(|provider| (provider.id, provider))
                .collect();
            if enabled_providers.is_empty() {
                return Ok(DeploymentModelCatalog::default());
            }
            let models = self
                .store
                .list_host_models(None)
                .await
                .map_err(|error| error.to_string())?;
            let published: Vec<HostModelRecord> = models
                .into_iter()
                .filter(|model| {
                    model.published
                        && model.pricing.is_some()
                        && enabled_providers.contains_key(&model.provider_id)
                })
                .collect();
            if published.is_empty() {
                return Ok(DeploymentModelCatalog::default());
            }
            let default_model_id = config
                .default_model_id
                .filter(|id| published.iter().any(|model| model.id == *id && model.tools))
                .or_else(|| {
                    published
                        .iter()
                        .find(|model| model.tools)
                        .map(|model| model.id)
                });
            let active_provider_ids: HashSet<Id> =
                published.iter().map(|model| model.provider_id).collect();
            let mut provider_views: Vec<ProviderView> = enabled_providers
                .values()
                .filter(|provider| active_provider_ids.contains(&provider.id))
                .map(host_provider_to_view)
                .collect();
            provider_views.sort_by_key(|a| a.id);
            let model_views: Vec<ModelView> = published
                .iter()
                .map(|model| host_model_to_view(model, default_model_id == Some(model.id)))
                .collect();
            Ok(DeploymentModelCatalog {
                providers: provider_views,
                models: model_views,
                default_model_id,
                funded,
                ever_funded,
            })
        })
    }

    fn resolve_runtime(
        &self,
        _space_id: Id,
        model_id: Id,
    ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>> {
        Box::pin(async move {
            let Some(model) = self
                .store
                .host_model(model_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if !model.published || model.pricing.is_none() {
                return Ok(None);
            }
            let Some(provider) = self
                .store
                .host_provider(model.provider_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if !provider.enabled {
                return Ok(None);
            }
            let api_key = self
                .open_provider_key(provider.id, &provider.sealed_api_key)
                .map_err(|error| error.to_string())?;
            Ok(Some(DeploymentModelRuntime {
                provider: host_provider_to_view(&provider),
                model: host_model_to_view(&model, false),
                api_key,
            }))
        })
    }

    fn space_credit(
        &self,
        space_id: Id,
    ) -> BoxFuture<'_, Result<Option<SpaceCreditSummary>, String>> {
        Box::pin(async move {
            let config = self
                .store
                .deployment_config()
                .await
                .map_err(|error| error.to_string())?;
            let credit = self
                .store
                .space_credit(space_id)
                .await
                .map_err(|error| error.to_string())?;
            if credit.is_none() && !config.managed_models_paused {
                let has_published = self
                    .store
                    .list_host_models(None)
                    .await
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .any(|model| model.published && model.pricing.is_some());
                if !has_published {
                    return Ok(None);
                }
            }
            let record = credit.unwrap_or(HostSpaceCreditRecord {
                space_id,
                ..HostSpaceCreditRecord::default()
            });
            Ok(Some(build_credit_summary(
                record.granted_micro_usd,
                record.spent_micro_usd,
                record.suspended,
                config.managed_models_paused,
            )))
        })
    }

    fn record_debit(&self, debit: DeploymentUsageDebit) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.store
                .record_deployment_usage(&debit)
                .await
                .map(|_| ())
                .map_err(|error| match error {
                    HostError::Database(e) => e.to_string(),
                    other => other.to_string(),
                })
        })
    }
}
