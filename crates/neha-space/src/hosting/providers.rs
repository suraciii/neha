//! Control Plane Deployment hosted Providers, API key sealing, Model
//! discovery/publishing, and Space-facing Model resolution (DP6).

use std::collections::{HashMap, HashSet};

use neha::id::Id;
use neha::surface::{ModelFieldSources, ModelSource, ProviderDiscoveryMode, ProviderProtocol};
use neha::time::Timestamp;
use neha::usage::{ModelPricing, ProviderScope};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::model::{discover_models, discover_models_with_timeout};
use crate::net::destination_is_allowed;
use crate::server::{DeploymentModelCatalog, DeploymentModelRuntime};
use crate::state::{ModelView, ProviderView, legacy_thinking_levels};

use super::store::{
    HostDefaultModelUpdate, HostDeploymentConfig, HostModelRecord, HostProviderRecord,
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
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminAddProviderRequest {
    /// Human-readable Provider label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Catalog vendor id (e.g. `openai`, `anthropic`), if using the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// Protocol (`chat_completions`, `openai_responses`, `anthropic_messages`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderProtocol>,
    /// Endpoint base URL (required for custom providers; optional override for catalog).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Upstream API key (sealed at rest in Control Plane DB, never returned).
    pub api_key: String,
    /// Discover Models from the endpoint instead of declaring them manually.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discover: Option<bool>,
    /// Explicitly declared Models for custom endpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<AdminModelDeclaration>>,
    /// Discovered Model names to keep, when `discover` is set. An absent list
    /// keeps every Model the endpoint lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_models: Option<Vec<String>>,
    /// Model names to publish immediately (only allowed for Models with pricing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_models: Option<Vec<String>>,
}

/// Request payload for previewing the Models an endpoint lists.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminPreviewProviderRequest {
    /// Endpoint base URL (required for custom providers; optional override for catalog).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Protocol (`chat_completions`, `openai_responses`, `anthropic_messages`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderProtocol>,
    /// Upstream API key used only to list Models; never stored or returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Catalog vendor id to resolve the protocol and base URL from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
}

/// One Model declared when adding a custom Deployment Provider.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminModelDeclaration {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reads_images: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<ModelPricing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<bool>,
}

/// Request payload for updating one Deployment hosted Model.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminUpdateModelRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub display_name: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pricing: Option<Option<ModelPricing>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_default: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reads_images: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u32>,
}

/// Public Operator-facing view of a Deployment Provider (never exposes API keys).
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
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
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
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

/// One Model an endpoint listed in a read-only preview (never persisted).
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminPreviewModelView {
    pub name: String,
    pub display_name: Option<String>,
    pub context_limit: Option<u32>,
    pub max_output: Option<u32>,
    pub reads_images: bool,
    pub tools: bool,
    pub pricing: Option<ModelPricing>,
}

/// Summary of one catalog vendor available when connecting a Deployment Provider.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminCatalogVendor {
    pub id: String,
    pub name: String,
    pub protocol: Option<ProviderProtocol>,
    pub base_url: Option<String>,
    pub model_count: usize,
    pub priced_model_count: usize,
}

fn host_provider_to_view(provider: &HostProviderRecord) -> ProviderView {
    ProviderView {
        id: provider.id,
        protocol: provider.protocol.clone(),
        base_url: provider.base_url.clone(),
        vendor: provider.vendor.clone(),
        metadata_vendor: None,
        discovery_mode: Some(ProviderDiscoveryMode::Named),
        owner: None,
        scope: ProviderScope::Deployment,
        name: Some(provider.name.clone()),
        enabled: (!provider.enabled).then_some(false),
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
        self.require_fresh_operator(operator, "only an Operator manages Deployment Providers")
            .await?;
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
        self.require_fresh_operator(operator, "only an Operator manages Deployment Providers")
            .await?;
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
        mut request: AdminAddProviderRequest,
    ) -> Result<(AdminProviderView, Vec<AdminModelView>), HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment Providers")
            .await?;
        self.reject_single_origin_mutation()?;
        if request.api_key.trim().is_empty() {
            return Err(HostingError::Message(
                "a Deployment Provider API key cannot be empty".to_owned(),
            ));
        }
        let selected_models = request.selected_models.take();
        let discover = request.discover.unwrap_or(false);
        let models = request.models.take().unwrap_or_default();
        let publish_models = request.publish_models.take().unwrap_or_default();
        if selected_models.is_some() && (!discover || request.vendor.is_some()) {
            return Err(HostingError::Message(
                "selected_models only apply to a discovered custom Deployment Provider".to_owned(),
            ));
        }

        let now = Timestamp::now().as_microseconds();
        let provider_id = Id::new();
        let publish_set: HashSet<&str> = publish_models.iter().map(String::as_str).collect();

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

            let models = if discover {
                let mut discovered =
                    discover_models(&base_url, &request.api_key, protocol, self.policy.security)
                        .await
                        .map_err(|error| HostingError::Message(error.to_string()))?;
                if let Some(selected) = selected_models.as_deref() {
                    if selected.is_empty() {
                        return Err(HostingError::Message(
                            "selected_models must name at least one Model".to_owned(),
                        ));
                    }
                    let missing: Vec<&str> = selected
                        .iter()
                        .map(String::as_str)
                        .filter(|name| !discovered.iter().any(|model| model.name == *name))
                        .collect();
                    if !missing.is_empty() {
                        return Err(HostingError::Message(format!(
                            "the endpoint does not list {}",
                            missing.join(", ")
                        )));
                    }
                    let keep: HashSet<&str> = selected.iter().map(String::as_str).collect();
                    discovered.retain(|model| keep.contains(model.name.as_str()));
                }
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
                if models.is_empty() {
                    return Err(HostingError::Message(
                        "a custom Deployment Provider requires at least one Model or discover=true"
                            .to_owned(),
                    ));
                }
                let mut seen = HashSet::new();
                let mut rows = Vec::with_capacity(models.len());
                for decl in models {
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
        // If no recommended Deployment default Model exists yet and we just
        // published a tool-capable Model, adopt the first published one in the
        // same Host DB transaction.
        let adopt_default_model = models.iter().find(|m| m.published && m.tools).map(|m| m.id);
        let default_model_id = self
            .store
            .insert_host_provider_with_models(&provider, &models, adopt_default_model)
            .await?;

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
                is_default: default_model_id == Some(m.id),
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

    /// Lists the Models an endpoint reports without writing anything (Operator only).
    pub async fn admin_preview_deployment_models(
        &self,
        operator: &HostAccount,
        request: AdminPreviewProviderRequest,
    ) -> Result<Vec<AdminPreviewModelView>, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment Providers")
            .await?;
        let vendor = request
            .vendor
            .as_deref()
            .map(str::trim)
            .filter(|vendor| !vendor.is_empty());
        let (protocol, base_url) = if let Some(vendor_id) = vendor {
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
            (protocol, base_url)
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
            (protocol, base_url)
        };
        self.validate_deployment_provider_url(&base_url)?;
        let api_key = request.api_key.unwrap_or_default();
        let discovered = discover_models_with_timeout(
            &base_url,
            api_key.trim(),
            protocol,
            self.policy.security,
            std::time::Duration::from_secs(10),
        )
        .await
        .map_err(|error| HostingError::Message(error.to_string()))?;
        if !api_key.trim().is_empty()
            && discovered.iter().any(|model| {
                model.name.contains(api_key.trim())
                    || model
                        .display_name
                        .as_deref()
                        .is_some_and(|name| name.contains(api_key.trim()))
            })
        {
            return Err(HostingError::Message(
                "the endpoint echoed the credential in its Model list; check it before trusting the address"
                    .to_owned(),
            ));
        }
        Ok(discovered
            .into_iter()
            .take(500)
            .map(|model| AdminPreviewModelView {
                name: model.name,
                display_name: model.display_name,
                context_limit: model.context_limit,
                max_output: model.max_output,
                // Discovery discloses names and capacities only; a later add
                // applies these same connection defaults.
                reads_images: false,
                tools: true,
                pricing: None,
            })
            .collect())
    }

    /// Deletes one Deployment Provider and its Models (Operator only).
    pub async fn admin_delete_deployment_provider(
        &self,
        operator: &HostAccount,
        provider_id: Id,
    ) -> Result<bool, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment Providers")
            .await?;
        self.reject_single_origin_mutation()?;
        Ok(self.store.delete_host_provider(provider_id).await?)
    }

    /// Lists all Deployment Models across all Deployment Providers (Operator only).
    pub async fn admin_list_deployment_models(
        &self,
        operator: &HostAccount,
    ) -> Result<(HostDeploymentConfig, Vec<AdminModelView>), HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment Models")
            .await?;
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
        self.require_fresh_operator(operator, "only an Operator manages Deployment Models")
            .await?;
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
        // `host_models` so a rejected PATCH leaves nothing half-written, then
        // update both `host_models` and `host_deployment_config` in one transaction.
        let mut config = self.store.deployment_config().await?;
        let mut default_update = HostDefaultModelUpdate::Keep;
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
                default_update = HostDefaultModelUpdate::Set(model.id);
            } else {
                if config.default_model_id == Some(model.id) {
                    config.default_model_id = None;
                }
                default_update = HostDefaultModelUpdate::ClearIf(model.id);
            }
        }
        if !model.published {
            if config.default_model_id == Some(model.id) {
                config.default_model_id = None;
            }
            default_update = HostDefaultModelUpdate::ClearIf(model.id);
        } else if config.default_model_id == Some(model.id) && !model.tools {
            return Err(HostingError::Message(
                "the Deployment default Model must support tool calls".to_owned(),
            ));
        }

        model.updated_at = now;
        self.store.update_host_model(&model, default_update).await?;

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

    /// Builds the Space-facing Deployment Model catalog for one Space.
    pub(super) async fn delegated_catalog(
        &self,
        space_id: Id,
    ) -> Result<DeploymentModelCatalog, String> {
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
    }

    /// Resolves one published Deployment Model and transiently unseals its API
    /// key in memory for an in-process Space runtime call.
    pub(super) async fn delegated_resolve_runtime(
        &self,
        model_id: Id,
    ) -> Result<Option<DeploymentModelRuntime>, String> {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
