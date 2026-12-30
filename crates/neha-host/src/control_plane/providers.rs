//! Control Plane Deployment hosted Providers, API key sealing, Model
//! discovery/publishing, and Space-facing Model resolution (DP6).

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use neha::id::Id;
use neha::surface::{
    ProviderProtocol, StoredWebSearchConfig, WebSearchConfigView, WebSearchMode,
    WebSearchProviderKind,
};
use neha::time::Timestamp;
use neha::usage::{
    DEEPSEEK_SEARCH_PRICE_PER_1K_MICRO_USD, ModelPricing, scale_catalog_pricing_to_credits,
    scale_micro_usd_to_milli_credits,
};

use neha_model_client::{
    DiscoveredModel, DiscoveryError, discover_models, discover_models_with_timeout,
    is_unsupported_listing, suggested_v1_base,
};

use super::routes::AdminProviderRefreshedResponse;
use super::seam::{DeploymentCatalog, ResolvedDeploymentModel, ResolvedDeploymentWebSearch};
use super::store::{
    HostAccountCreditRecord, HostDefaultModelUpdate, HostDeploymentConfig, HostError,
    HostModelRecord, HostProviderRecord,
};
use super::{ControlPlane, HostAccount, HostingError};

const FALLBACK_CONTEXT_LIMIT: u32 = 128_000;
const FALLBACK_MAX_OUTPUT: u32 = 8_192;

/// Associated data binding one sealed Deployment Provider API key to its Provider ID.
fn provider_key_aad(provider_id: Id) -> Vec<u8> {
    let mut aad = b"neha/host-provider-key/v1\0".to_vec();
    aad.extend_from_slice(provider_id.to_string().as_bytes());
    aad
}

/// Whether a Deployment Model name belongs to a speech-to-text,
/// text-to-speech, or native realtime voice family.
///
/// Voice Models never call chat tools, never become a chat default, and never
/// serve as a Bot's Model, regardless of what declaration or legacy row says.
fn deployment_model_is_voice_only(name: &str) -> bool {
    neha::model::speech_role_for_name(name).is_some()
        || neha::model::realtime_dialog_kind_for_name(name).is_some()
}

fn host_model_tools(model: &HostModelRecord) -> bool {
    model.tools && !deployment_model_is_voice_only(&model.name)
}

/// Whether one Deployment Provider is an official DeepSeek endpoint whose key
/// may serve the Deployment's standalone web search.
fn deployment_provider_is_deepseek(provider: &HostProviderRecord) -> bool {
    if provider
        .vendor
        .as_deref()
        .is_none_or(|vendor| !vendor.trim().eq_ignore_ascii_case("deepseek"))
    {
        return false;
    }
    reqwest::Url::parse(&provider.base_url).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("api.deepseek.com")
            && url.username().is_empty()
            && url.password().is_none()
            && url.port_or_known_default() == Some(443)
    })
}

pub use neha_host_api::providers::{
    AdminAddProviderRequest, AdminCatalogVendor, AdminModelDeclaration, AdminModelView,
    AdminPreviewModelView, AdminPreviewProviderRequest, AdminProviderTestResponse,
    AdminProviderView, AdminTestProviderDraftRequest, AdminUpdateModelRequest,
    AdminUpdateProviderRequest, AdminWebSearchKeyRequest, AdminWebSearchTestResponse,
    AdminWebSearchUpdate,
};

const CREDENTIAL_ECHO_MESSAGE: &str =
    "the endpoint echoed the credential in its Model list; check it before trusting the address";

fn discovered_echoes_credential(discovered: &[DiscoveredModel], api_key: &str) -> bool {
    let trimmed = api_key.trim();
    !trimmed.is_empty()
        && discovered.iter().any(|item| {
            item.name.contains(trimmed)
                || item
                    .display_name
                    .as_deref()
                    .is_some_and(|name| name.contains(trimmed))
        })
}

fn reject_credential_echo(
    discovered: &[DiscoveredModel],
    api_key: &str,
) -> Result<(), HostingError> {
    if discovered_echoes_credential(discovered, api_key) {
        return Err(HostingError::Message(CREDENTIAL_ECHO_MESSAGE.to_owned()));
    }
    Ok(())
}

fn same_url_origin(left: &str, right: &str) -> bool {
    let (Ok(a), Ok(b)) = (reqwest::Url::parse(left), reqwest::Url::parse(right)) else {
        return false;
    };
    a.scheme().eq_ignore_ascii_case(b.scheme())
        && a.host_str()
            .zip(b.host_str())
            .is_some_and(|(ha, hb)| ha.eq_ignore_ascii_case(hb))
        && a.port_or_known_default() == b.port_or_known_default()
}

fn probe_model_names(models: &[DiscoveredModel]) -> Vec<String> {
    let mut names = Vec::new();
    let mut bytes = 0usize;
    for model in models {
        bytes = bytes.saturating_add(model.name.len());
        if names.len() >= 500 || bytes > 64 * 1024 {
            break;
        }
        names.push(model.name.clone());
    }
    names
}

fn probe_model_found(models: &[DiscoveredModel], requested: Option<&str>) -> Option<bool> {
    let name = requested.map(str::trim).filter(|name| !name.is_empty())?;
    Some(models.iter().any(|model| model.name == name))
}

fn admin_model_view(
    model: HostModelRecord,
    provider_name: String,
    default_model_id: Option<Id>,
) -> AdminModelView {
    let tools = host_model_tools(&model);
    AdminModelView {
        is_default: default_model_id == Some(model.id),
        provider_name,
        id: model.id,
        provider_id: model.provider_id,
        name: model.name,
        display_name: model.display_name,
        context_limit: model.context_limit,
        max_output: model.max_output,
        reads_images: model.reads_images,
        tools,
        thinking: model.thinking,
        pricing: model.pricing,
        published: model.published,
        created_at: model.created_at,
        updated_at: model.updated_at,
    }
}

fn protocol_to_str(protocol: ProviderProtocol) -> Result<String, HostingError> {
    serde_json::to_value(protocol)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or_else(|| HostingError::Message("invalid protocol".to_owned()))
}

fn protocol_from_str(protocol: &str) -> Result<ProviderProtocol, HostingError> {
    serde_json::from_value(serde_json::Value::String(protocol.to_owned())).map_err(|_| {
        HostingError::Message(format!(
            "unsupported Deployment Provider protocol {protocol:?}"
        ))
    })
}

const WEB_SEARCH_KEY_AAD: &[u8] = b"neha/host-web-search-key/v1\0";
const DEEPSEEK_SEARCH_BASE_URL: &str = "https://api.deepseek.com";
const TAVILY_SEARCH_BASE_URL: &str = "https://api.tavily.com";
const BRAVE_SEARCH_BASE_URL: &str = "https://api.search.brave.com";

fn web_search_provider_name(provider: WebSearchProviderKind) -> &'static str {
    match provider {
        WebSearchProviderKind::Auto => "Automatic",
        WebSearchProviderKind::DeepSeek => "DeepSeek Search",
        WebSearchProviderKind::Tavily => "Tavily",
        WebSearchProviderKind::Brave => "Brave Search",
        WebSearchProviderKind::Searxng => "SearXNG",
    }
}

fn reusable_deepseek_available(providers: &[HostProviderRecord]) -> bool {
    providers
        .iter()
        .any(|provider| provider.enabled && deployment_provider_is_deepseek(provider))
}

fn web_search_view(
    config: &StoredWebSearchConfig,
    has_sealed_key: bool,
    reusable_deepseek: bool,
) -> WebSearchConfigView {
    let has_dedicated_key = has_sealed_key
        && matches!(
            config.provider,
            WebSearchProviderKind::DeepSeek
                | WebSearchProviderKind::Tavily
                | WebSearchProviderKind::Brave
        );
    // Automatic only reuses an enabled official DeepSeek Deployment Provider;
    // SearXNG never uses a key; an explicit DeepSeek backend may reuse one.
    let has_api_key = match config.provider {
        WebSearchProviderKind::Auto => reusable_deepseek,
        WebSearchProviderKind::Searxng => false,
        WebSearchProviderKind::DeepSeek => has_sealed_key || reusable_deepseek,
        WebSearchProviderKind::Tavily | WebSearchProviderKind::Brave => has_sealed_key,
    };
    WebSearchConfigView::from_stored(config, has_api_key).with_dedicated_key(has_dedicated_key)
}

/// The credential an admitted hosted search backend needs when a call runs.
enum WebSearchCredential {
    /// SearXNG needs no key.
    Keyless,
    /// The Deployment's sealed standalone search key.
    SearchKey(Vec<u8>),
    /// One enabled official DeepSeek Deployment Provider's sealed key.
    ProviderKey {
        /// The Provider whose key serves standalone search.
        id: Id,
        /// The Provider's sealed key, opened only when a call runs.
        sealed: Vec<u8>,
    },
}

/// One hosted standalone search backend admitted for a call, before its
/// credential is opened.
struct AdmittedWebSearch {
    provider: WebSearchProviderKind,
    base_url: String,
    provider_name: String,
    price_per_1k_micro_usd: Option<u64>,
    credential: WebSearchCredential,
}

impl AdmittedWebSearch {
    /// Opens the credential this admitted backend needs for one call.
    fn open(self, cp: &ControlPlane) -> Result<ResolvedDeploymentWebSearch, String> {
        let api_key = match self.credential {
            WebSearchCredential::Keyless => String::new(),
            WebSearchCredential::SearchKey(sealed) => cp
                .open_web_search_key(&sealed)
                .map_err(|error| error.to_string())?,
            WebSearchCredential::ProviderKey { id, sealed } => cp
                .open_provider_key(id, &sealed)
                .map_err(|error| error.to_string())?,
        };
        Ok(ResolvedDeploymentWebSearch {
            provider: self.provider,
            base_url: self.base_url,
            api_key,
            provider_name: self.provider_name,
            price_per_1k_micro_usd: self.price_per_1k_micro_usd,
        })
    }
}

/// Validates an Operator-configured Deployment Provider endpoint URL.
///
/// Deployment Providers are Operator-configured infrastructure, so they are
/// exempt from the tenant private-endpoint egress restriction.
fn validate_deployment_provider_url(base_url: &str) -> Result<(), HostingError> {
    let parsed = reqwest::Url::parse(base_url).map_err(|_| {
        HostingError::Message(format!(
            "invalid Deployment Provider base_url {base_url:?}; provide an http or https URL"
        ))
    })?;
    if parsed.host_str().is_none() {
        return Err(HostingError::Message(format!(
            "invalid Deployment Provider base_url {base_url:?}; provide an http or https URL"
        )));
    }
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(HostingError::Message(format!(
            "invalid Deployment Provider base_url {base_url:?}; provide an http or https URL"
        )));
    }
    Ok(())
}

/// Builds a Space-facing Deployment Model catalog from persisted Host records.
///
/// Filters to enabled Providers and published, priced Models, selects the
/// recommended tool-capable default Model, derives web-search capability
/// metadata, and clears every Provider's `sealed_api_key` so credentials never
/// cross the catalog seam.
fn build_delegated_catalog(
    config: &HostDeploymentConfig,
    credit: Option<&HostAccountCreditRecord>,
    providers: Vec<HostProviderRecord>,
    models: Vec<HostModelRecord>,
    sealed_search_key: Option<&[u8]>,
) -> DeploymentCatalog {
    let suspended = credit.is_some_and(|c| c.suspended);
    let ever_funded = credit.is_some_and(|c| c.granted_micro_usd > 0 || c.suspended);
    let has_positive_credit =
        credit.is_some_and(|c| !c.suspended && c.granted_micro_usd > c.spent_micro_usd);
    let enabled_providers: HashMap<Id, HostProviderRecord> = providers
        .into_iter()
        .filter(|provider| provider.enabled)
        .map(|provider| (provider.id, provider))
        .collect();
    let web_search_config = config.web_search.clone().unwrap_or_default();
    let reusable_deepseek = enabled_providers
        .values()
        .any(deployment_provider_is_deepseek);
    let web_search = web_search_view(
        &web_search_config,
        sealed_search_key.is_some_and(|key| !key.is_empty()),
        reusable_deepseek,
    );
    if enabled_providers.is_empty() {
        return DeploymentCatalog {
            web_search,
            ..DeploymentCatalog::default()
        };
    }
    let mut published: Vec<HostModelRecord> = models
        .into_iter()
        .filter(|model| {
            model.published
                && model.pricing.is_some()
                && enabled_providers.contains_key(&model.provider_id)
        })
        .collect();
    for model in &mut published {
        if deployment_model_is_voice_only(&model.name) {
            model.tools = false;
        }
    }
    if published.is_empty() {
        return DeploymentCatalog {
            web_search,
            ..DeploymentCatalog::default()
        };
    }
    let is_free_model =
        |model: &HostModelRecord| model.pricing.as_ref().is_some_and(ModelPricing::is_free);
    let is_free_tool_model =
        |model: &HostModelRecord| host_model_tools(model) && is_free_model(model);
    let default_model_id = if has_positive_credit {
        config
            .default_model_id
            .filter(|id| {
                published
                    .iter()
                    .any(|model| model.id == *id && host_model_tools(model))
            })
            .or_else(|| {
                published
                    .iter()
                    .find(|model| host_model_tools(model))
                    .map(|model| model.id)
            })
    } else {
        config
            .default_model_id
            .filter(|id| {
                published
                    .iter()
                    .any(|model| model.id == *id && is_free_tool_model(model))
            })
            .or_else(|| {
                published
                    .iter()
                    .find(|model| is_free_tool_model(model))
                    .map(|model| model.id)
            })
            .or_else(|| {
                config.default_model_id.filter(|id| {
                    published
                        .iter()
                        .any(|model| model.id == *id && host_model_tools(model))
                })
            })
            .or_else(|| {
                published
                    .iter()
                    .find(|model| host_model_tools(model))
                    .map(|model| model.id)
            })
    };
    let default_is_free = default_model_id
        .and_then(|id| published.iter().find(|model| model.id == id))
        .is_some_and(is_free_model);
    let funded =
        !config.managed_models_paused && !suspended && (has_positive_credit || default_is_free);
    let active_provider_ids: HashSet<Id> =
        published.iter().map(|model| model.provider_id).collect();
    let mut providers: Vec<HostProviderRecord> = enabled_providers
        .values()
        .filter(|provider| active_provider_ids.contains(&provider.id))
        .cloned()
        .collect();
    // The catalog is metadata; only the resolved-Model seam may unseal a key.
    for provider in &mut providers {
        provider.sealed_api_key.clear();
    }
    providers.sort_by_key(|provider| provider.id);
    DeploymentCatalog {
        providers,
        models: published,
        default_model_id,
        funded,
        ever_funded,
        web_search,
    }
}

impl ControlPlane {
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
                doc: entry.doc.clone(),
                default_model: entry.default_model_name(),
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
        self.key.seal(&aad, api_key.as_bytes()).map_err(|_| {
            HostingError::Message("cannot seal the Deployment Provider API key".to_owned())
        })
    }

    fn open_provider_key(&self, provider_id: Id, sealed: &[u8]) -> Result<String, HostingError> {
        let aad = provider_key_aad(provider_id);
        let bytes = self.key.open(&aad, sealed).map_err(|_| {
            HostingError::Message("cannot open the Deployment Provider API key".to_owned())
        })?;
        String::from_utf8(bytes).map_err(|_| {
            HostingError::Message("the Deployment Provider API key is not UTF-8".to_owned())
        })
    }

    fn seal_web_search_key(&self, api_key: &str) -> Result<Vec<u8>, HostingError> {
        self.key
            .seal(WEB_SEARCH_KEY_AAD, api_key.as_bytes())
            .map_err(|_| {
                HostingError::Message("cannot seal the Deployment web-search API key".to_owned())
            })
    }

    /// Opens the sealed Deployment web-search API key bound to its fixed slot.
    fn open_web_search_key(&self, sealed: &[u8]) -> Result<String, HostingError> {
        let bytes = self.key.open(WEB_SEARCH_KEY_AAD, sealed).map_err(|_| {
            HostingError::Message("cannot open the Deployment web-search API key".to_owned())
        })?;
        String::from_utf8(bytes).map_err(|_| {
            HostingError::Message("the Deployment web-search API key is not UTF-8".to_owned())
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
        let api_key = request.api_key.trim().to_owned();
        if api_key.is_empty() {
            return Err(HostingError::Message(
                "a Deployment Provider API key cannot be empty".to_owned(),
            ));
        }
        let selected_models = request.selected_models.take();
        let discover = request.discover.unwrap_or(false);
        let models = request.models.take().unwrap_or_default();
        let publish_models = request.publish_models.take().unwrap_or_default();
        let publish_all_priced = request.publish_all_priced.unwrap_or(false);
        let default_context_limit = request.default_context_limit;
        let default_max_output = request.default_max_output;
        if default_context_limit == Some(0) {
            return Err(HostingError::Message(
                "default_context_limit must be positive".to_owned(),
            ));
        }
        if default_max_output == Some(0) {
            return Err(HostingError::Message(
                "default_max_output must be positive".to_owned(),
            ));
        }
        if selected_models.is_some() && !discover && request.vendor.is_none() {
            return Err(HostingError::Message(
                "selected_models only apply to a catalog or discovered Deployment Provider"
                    .to_owned(),
            ));
        }
        if selected_models
            .as_deref()
            .is_some_and(|selected| selected.is_empty())
        {
            return Err(HostingError::Message(
                "selected_models must name at least one Model".to_owned(),
            ));
        }

        let now = Timestamp::now().as_microseconds();
        let provider_id = Id::new();
        let publish_set: HashSet<&str> = publish_models.iter().map(String::as_str).collect();
        let catalog_scale = self
            .store
            .deployment_config()
            .await?
            .catalog_credits_per_usd;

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
            validate_deployment_provider_url(&base_url)?;
            let name = request
                .name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| entry.name.clone());
            let mut built = Vec::new();
            let live_discovered = if discover {
                match discover_models(
                    &base_url,
                    &api_key,
                    protocol,
                    self.policy.security.trusted_operator(),
                )
                .await
                {
                    Ok(list) => {
                        reject_credential_echo(&list, &api_key)?;
                        Some(list)
                    }
                    Err(error) if is_unsupported_listing(&error) => None,
                    Err(error) => return Err(HostingError::Message(error.to_string())),
                }
            } else {
                None
            };
            if let Some(mut discovered) = live_discovered {
                if let Some(selected) = selected_models.as_deref() {
                    let keep: HashSet<&str> = selected.iter().map(String::as_str).collect();
                    discovered.retain(|model| keep.contains(model.name.as_str()));
                    if discovered.is_empty() {
                        return Err(HostingError::Message(
                            "none of selected_models appeared in the endpoint listing".to_owned(),
                        ));
                    }
                }
                if discovered.is_empty() {
                    return Err(HostingError::Message(
                        "the endpoint discovered no Models".to_owned(),
                    ));
                }
                for item in discovered {
                    let matched = catalog.lookup_model(Some(vendor_id), &item.name, protocol);
                    let pricing = matched
                        .as_ref()
                        .and_then(|m| m.pricing.as_ref())
                        .map(|p| scale_catalog_pricing_to_credits(p, catalog_scale));
                    let explicit_publish = publish_set.contains(item.name.as_str());
                    if explicit_publish && pricing.is_none() {
                        return Err(HostingError::Message(format!(
                            "Model {:?} has no catalog pricing and cannot be published until pricing is set",
                            item.name
                        )));
                    }
                    let published = pricing.is_some() && (explicit_publish || publish_all_priced);
                    let tools = !deployment_model_is_voice_only(&item.name)
                        && matched.as_ref().is_none_or(|m| m.tools);
                    built.push(HostModelRecord {
                        id: Id::new(),
                        provider_id,
                        name: item.name,
                        display_name: item
                            .display_name
                            .or_else(|| matched.as_ref().and_then(|m| m.display_name.clone())),
                        context_limit: item
                            .context_limit
                            .or_else(|| matched.as_ref().and_then(|m| m.context_limit))
                            .unwrap_or(FALLBACK_CONTEXT_LIMIT),
                        max_output: item
                            .max_output
                            .or_else(|| matched.as_ref().and_then(|m| m.max_output))
                            .unwrap_or(FALLBACK_MAX_OUTPUT),
                        reads_images: matched.as_ref().is_some_and(|m| m.reads_images),
                        tools,
                        thinking: matched.and_then(|m| m.thinking),
                        pricing,
                        published,
                        created_at: now,
                        updated_at: now,
                    });
                }
            } else {
                let selected_set: Option<HashSet<&str>> = selected_models
                    .as_deref()
                    .map(|selected| selected.iter().map(String::as_str).collect());
                if let Some(selected) = selected_models.as_deref() {
                    let missing: Vec<&str> = selected
                        .iter()
                        .map(String::as_str)
                        .filter(|name| !entry.models.values().any(|item| item.id == *name))
                        .collect();
                    if !missing.is_empty() {
                        return Err(HostingError::Message(format!(
                            "the catalog vendor {vendor_id:?} does not list {}",
                            missing.join(", ")
                        )));
                    }
                }
                for item in entry.models.values() {
                    if let Some(keep) = &selected_set
                        && !keep.contains(item.id.as_str())
                    {
                        continue;
                    }
                    let explicit_publish = publish_set.contains(item.id.as_str());
                    if explicit_publish && item.pricing.is_none() {
                        return Err(HostingError::Message(format!(
                            "Model {:?} has no catalog pricing and cannot be published until pricing is set",
                            item.id
                        )));
                    }
                    let published =
                        item.pricing.is_some() && (explicit_publish || publish_all_priced);
                    built.push(HostModelRecord {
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
                        tools: !deployment_model_is_voice_only(&item.id) && item.tool_call,
                        thinking: item.thinking_for(protocol),
                        pricing: item
                            .pricing
                            .as_ref()
                            .map(|p| scale_catalog_pricing_to_credits(p, catalog_scale)),
                        published,
                        created_at: now,
                        updated_at: now,
                    });
                }
            }
            if built.is_empty() {
                return Err(HostingError::Message(format!(
                    "the catalog vendor {vendor_id:?} names no Models"
                )));
            }
            (name, protocol, base_url, Some(vendor_id.to_owned()), built)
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
            validate_deployment_provider_url(&base_url)?;
            let name = request
                .name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| base_url.clone());

            let catalog = self.catalog.catalog().await.ok();
            let metadata_vendor = request
                .metadata_vendor
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned);
            if let Some(ref vendor_id) = metadata_vendor
                && catalog
                    .as_deref()
                    .and_then(|cat| cat.provider(vendor_id))
                    .is_none()
            {
                return Err(HostingError::Message(format!(
                    "the catalog has no vendor {vendor_id:?}"
                )));
            }
            let models = if discover {
                let mut discovered = discover_models(
                    &base_url,
                    &api_key,
                    protocol,
                    self.policy.security.trusted_operator(),
                )
                .await
                .map_err(|error| HostingError::Message(error.to_string()))?;
                reject_credential_echo(&discovered, &api_key)?;
                if let Some(selected) = selected_models.as_deref() {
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
                let mut rows = Vec::with_capacity(discovered.len());
                for item in discovered {
                    let matched = catalog.as_deref().and_then(|cat| {
                        cat.lookup_model(metadata_vendor.as_deref(), &item.name, protocol)
                    });
                    let pricing = matched
                        .as_ref()
                        .and_then(|m| m.pricing.as_ref())
                        .map(|p| scale_catalog_pricing_to_credits(p, catalog_scale));
                    let explicit_publish = publish_set.contains(item.name.as_str());
                    if explicit_publish && pricing.is_none() {
                        return Err(HostingError::Message(format!(
                            "Model {:?} needs pricing before it can be published (use $0 for free models)",
                            item.name
                        )));
                    }
                    let published = pricing.is_some() && (explicit_publish || publish_all_priced);
                    let tools = !deployment_model_is_voice_only(&item.name)
                        && matched.as_ref().is_none_or(|m| m.tools);
                    rows.push(HostModelRecord {
                        id: Id::new(),
                        provider_id,
                        name: item.name,
                        display_name: item
                            .display_name
                            .or_else(|| matched.as_ref().and_then(|m| m.display_name.clone())),
                        context_limit: item
                            .context_limit
                            .or(default_context_limit)
                            .or_else(|| matched.as_ref().and_then(|m| m.context_limit))
                            .unwrap_or(FALLBACK_CONTEXT_LIMIT),
                        max_output: item
                            .max_output
                            .or(default_max_output)
                            .or_else(|| matched.as_ref().and_then(|m| m.max_output))
                            .unwrap_or(FALLBACK_MAX_OUTPUT),
                        reads_images: matched.as_ref().is_some_and(|m| m.reads_images),
                        tools,
                        thinking: matched.and_then(|m| m.thinking),
                        pricing,
                        published,
                        created_at: now,
                        updated_at: now,
                    });
                }
                rows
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
                    if decl.context_limit == Some(0) {
                        return Err(HostingError::Message(
                            "context_limit must be greater than 0".to_owned(),
                        ));
                    }
                    if decl.max_output == Some(0) {
                        return Err(HostingError::Message(
                            "max_output must be greater than 0".to_owned(),
                        ));
                    }
                    let matched = catalog.as_deref().and_then(|cat| {
                        cat.lookup_model(metadata_vendor.as_deref(), &model_name, protocol)
                    });
                    let pricing = decl.pricing.or_else(|| {
                        matched
                            .as_ref()
                            .and_then(|m| m.pricing.as_ref())
                            .map(|p| scale_catalog_pricing_to_credits(p, catalog_scale))
                    });
                    let explicit_publish = decl
                        .published
                        .unwrap_or_else(|| publish_set.contains(model_name.as_str()));
                    if explicit_publish && pricing.is_none() {
                        return Err(HostingError::Message(format!(
                            "Model {model_name:?} needs pricing before it can be published (use $0 for free models)"
                        )));
                    }
                    let published = pricing.is_some()
                        && (decl.published.unwrap_or(false)
                            || publish_set.contains(model_name.as_str())
                            || (decl.published.is_none() && publish_all_priced));
                    let tools = if deployment_model_is_voice_only(&model_name) {
                        false
                    } else {
                        decl.tools
                            .or_else(|| matched.as_ref().map(|m| m.tools))
                            .unwrap_or(true)
                    };
                    rows.push(HostModelRecord {
                        id: Id::new(),
                        provider_id,
                        name: model_name,
                        display_name: decl
                            .display_name
                            .or_else(|| matched.as_ref().and_then(|m| m.display_name.clone())),
                        context_limit: decl
                            .context_limit
                            .or(default_context_limit)
                            .or_else(|| matched.as_ref().and_then(|m| m.context_limit))
                            .unwrap_or(FALLBACK_CONTEXT_LIMIT),
                        max_output: decl
                            .max_output
                            .or(default_max_output)
                            .or_else(|| matched.as_ref().and_then(|m| m.max_output))
                            .unwrap_or(FALLBACK_MAX_OUTPUT),
                        reads_images: decl
                            .reads_images
                            .or_else(|| matched.as_ref().map(|m| m.reads_images))
                            .unwrap_or(false),
                        tools,
                        thinking: decl.thinking.or_else(|| matched.and_then(|m| m.thinking)),
                        pricing,
                        published,
                        created_at: now,
                        updated_at: now,
                    });
                }
                rows
            };
            (name, protocol, base_url, metadata_vendor, models)
        };

        for wanted in &publish_set {
            if !models.iter().any(|model| model.name == *wanted) {
                return Err(HostingError::Message(format!(
                    "publish_models names unknown Model {wanted:?}"
                )));
            }
        }

        let protocol_str = protocol_to_str(protocol)?;
        let sealed_api_key = self.seal_provider_key(provider_id, &api_key)?;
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
        let adopt_default_model = models
            .iter()
            .find(|m| m.published && host_model_tools(m))
            .map(|m| m.id);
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
            .map(|m| admin_model_view(m, name.clone(), default_model_id))
            .collect();
        Ok((provider_view, model_views))
    }

    /// Lists the Models an endpoint or catalog vendor reports without writing anything (Operator only).
    pub async fn admin_preview_deployment_models(
        &self,
        operator: &HostAccount,
        request: AdminPreviewProviderRequest,
    ) -> Result<super::routes::AdminPreviewModelsResponse, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment Providers")
            .await?;
        let vendor = request
            .vendor
            .as_deref()
            .map(str::trim)
            .filter(|vendor| !vendor.is_empty());
        let metadata_vendor = request
            .metadata_vendor
            .as_deref()
            .map(str::trim)
            .filter(|vendor| !vendor.is_empty());
        let catalog = self.catalog.catalog().await.ok();
        let catalog_scale = self
            .store
            .deployment_config()
            .await?
            .catalog_credits_per_usd;
        let (protocol, base_url, effective_vendor, catalog_default) = if let Some(vendor_id) =
            vendor
        {
            let catalog = catalog.as_ref().ok_or_else(|| {
                HostingError::Message("the built-in Model catalog is unavailable".to_owned())
            })?;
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
            if request.discover == Some(false) {
                let models = entry
                    .models
                    .values()
                    .map(|item| AdminPreviewModelView {
                        name: item.id.clone(),
                        display_name: (item.name != item.id).then(|| item.name.clone()),
                        context_limit: item.context_limit_stated.then_some(item.context_limit),
                        max_output: item.max_output_stated.then_some(item.max_output),
                        reads_images: item.reads_images,
                        tools: !deployment_model_is_voice_only(&item.id) && item.tool_call,
                        thinking: item.thinking_for(protocol),
                        pricing: item
                            .pricing
                            .as_ref()
                            .map(|p| scale_catalog_pricing_to_credits(p, catalog_scale)),
                    })
                    .collect();
                return Ok(super::routes::AdminPreviewModelsResponse {
                    models,
                    protocol: Some(protocol),
                    base_url: Some(base_url),
                    metadata_vendor: Some(vendor_id.to_owned()),
                    default_model: entry.default_model_name(),
                    suggested_base_url: None,
                    discovery_mode: Some("catalog".to_owned()),
                });
            }
            (
                protocol,
                base_url,
                Some(vendor_id),
                entry.default_model_name(),
            )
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
            if let Some(vendor_id) = metadata_vendor
                && catalog
                    .as_deref()
                    .and_then(|cat| cat.provider(vendor_id))
                    .is_none()
            {
                return Err(HostingError::Message(format!(
                    "the catalog has no vendor {vendor_id:?}"
                )));
            }
            (protocol, base_url, metadata_vendor, None)
        };
        validate_deployment_provider_url(&base_url)?;
        let api_key = request.api_key.unwrap_or_default();
        let trimmed_key = api_key.trim();
        let mut suggested_base_url = None;
        let discover_result = match discover_models_with_timeout(
            &base_url,
            trimmed_key,
            protocol,
            self.policy.security.trusted_operator(),
            std::time::Duration::from_secs(10),
        )
        .await
        {
            Ok(list) => Ok(list),
            Err(DiscoveryError::HttpStatus(404))
                if matches!(
                    protocol,
                    ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses
                ) =>
            {
                if let Some(suggested) = suggested_v1_base(&base_url) {
                    match discover_models_with_timeout(
                        &suggested,
                        trimmed_key,
                        protocol,
                        self.policy.security.trusted_operator(),
                        std::time::Duration::from_secs(10),
                    )
                    .await
                    {
                        Ok(list) => {
                            suggested_base_url = Some(suggested);
                            Ok(list)
                        }
                        Err(error) => Err(error),
                    }
                } else {
                    Err(DiscoveryError::HttpStatus(404))
                }
            }
            Err(error) => Err(error),
        };
        let discovered = match discover_result {
            Ok(list) => list,
            Err(error) if vendor.is_some() && is_unsupported_listing(&error) => {
                if let Some(vendor_id) = vendor
                    && let Some(entry) = catalog.as_deref().and_then(|cat| cat.provider(vendor_id))
                {
                    let models = entry
                        .models
                        .values()
                        .map(|item| AdminPreviewModelView {
                            name: item.id.clone(),
                            display_name: (item.name != item.id).then(|| item.name.clone()),
                            context_limit: item.context_limit_stated.then_some(item.context_limit),
                            max_output: item.max_output_stated.then_some(item.max_output),
                            reads_images: item.reads_images,
                            tools: !deployment_model_is_voice_only(&item.id) && item.tool_call,
                            thinking: item.thinking_for(protocol),
                            pricing: item
                                .pricing
                                .as_ref()
                                .map(|p| scale_catalog_pricing_to_credits(p, catalog_scale)),
                        })
                        .collect();
                    return Ok(super::routes::AdminPreviewModelsResponse {
                        models,
                        protocol: Some(protocol),
                        base_url: Some(base_url),
                        metadata_vendor: Some(vendor_id.to_owned()),
                        default_model: entry.default_model_name(),
                        suggested_base_url: None,
                        discovery_mode: Some("catalog".to_owned()),
                    });
                }
                return Err(HostingError::Message(error.to_string()));
            }
            Err(error) => return Err(HostingError::Message(error.to_string())),
        };
        reject_credential_echo(&discovered, trimmed_key)?;
        let models: Vec<AdminPreviewModelView> = discovered
            .into_iter()
            .take(500)
            .map(|model| {
                let matched = catalog
                    .as_deref()
                    .and_then(|cat| cat.lookup_model(effective_vendor, &model.name, protocol));
                let tools = !deployment_model_is_voice_only(&model.name)
                    && matched.as_ref().is_none_or(|m| m.tools);
                AdminPreviewModelView {
                    name: model.name,
                    display_name: model
                        .display_name
                        .or_else(|| matched.as_ref().and_then(|m| m.display_name.clone())),
                    context_limit: model
                        .context_limit
                        .or_else(|| matched.as_ref().and_then(|m| m.context_limit)),
                    max_output: model
                        .max_output
                        .or_else(|| matched.as_ref().and_then(|m| m.max_output)),
                    reads_images: matched.as_ref().is_some_and(|m| m.reads_images),
                    tools,
                    thinking: matched.as_ref().and_then(|m| m.thinking.clone()),
                    pricing: matched
                        .and_then(|m| m.pricing)
                        .map(|p| scale_catalog_pricing_to_credits(&p, catalog_scale)),
                }
            })
            .collect();
        let default_model = catalog_default
            .filter(|name| models.iter().any(|m| m.name == *name))
            .or_else(|| models.iter().find(|m| m.tools).map(|m| m.name.clone()));
        Ok(super::routes::AdminPreviewModelsResponse {
            models,
            protocol: Some(protocol),
            base_url: Some(base_url),
            metadata_vendor: effective_vendor.map(str::to_owned),
            default_model,
            suggested_base_url,
            discovery_mode: Some("live".to_owned()),
        })
    }

    async fn probe_deployment_endpoint(
        &self,
        base_url: &str,
        protocol: ProviderProtocol,
        api_key: &str,
        model: Option<&str>,
    ) -> AdminProviderTestResponse {
        let trimmed_key = api_key.trim();
        let started = Instant::now();
        let classify =
            |result: Result<Vec<DiscoveredModel>, DiscoveryError>| -> AdminProviderTestResponse {
                let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                match result {
                    Ok(discovered) => {
                        if discovered_echoes_credential(&discovered, trimmed_key) {
                            return AdminProviderTestResponse {
                                ok: false,
                                model_count: 0,
                                error: Some(CREDENTIAL_ECHO_MESSAGE.to_owned()),
                                status: Some("credential_echo".to_owned()),
                                http_status: None,
                                models: Vec::new(),
                                model_found: None,
                                suggested_base_url: None,
                                latency_ms: Some(latency_ms),
                            };
                        }
                        AdminProviderTestResponse {
                            ok: true,
                            model_count: discovered.len(),
                            error: None,
                            status: Some("ok".to_owned()),
                            http_status: None,
                            models: probe_model_names(&discovered),
                            model_found: probe_model_found(&discovered, model),
                            suggested_base_url: None,
                            latency_ms: Some(latency_ms),
                        }
                    }
                    Err(error) => {
                        let (ok, status, http_status, raw_message) = match &error {
                        DiscoveryError::HttpStatus(code @ (401 | 403)) => (
                            false,
                            "auth_failed",
                            Some(*code),
                            "the API key was rejected; check it and try again".to_owned(),
                        ),
                        DiscoveryError::HttpStatus(404) => (
                            false,
                            "not_found",
                            Some(404),
                            "the endpoint answered 404 for its Model list; check the base URL"
                                .to_owned(),
                        ),
                        DiscoveryError::HttpStatus(code) if *code >= 500 => (
                            false,
                            "server_error",
                            Some(*code),
                            "the Provider failed; retry later or check its status".to_owned(),
                        ),
                        DiscoveryError::HttpStatus(code) => (
                            false,
                            "not_found",
                            Some(*code),
                            "the Provider refused the Model list".to_owned(),
                        ),
                        DiscoveryError::InvalidJson | DiscoveryError::InvalidListing => (
                            true,
                            "unsupported_listing",
                            None,
                            "the endpoint answered, but its /models listing is not readable; connect it manually"
                                .to_owned(),
                        ),
                        _ => (false, "unreachable", None, error.to_string()),
                    };
                        let sanitized = if trimmed_key.is_empty() {
                            raw_message
                        } else {
                            raw_message.replace(trimmed_key, "<redacted>")
                        };
                        AdminProviderTestResponse {
                            ok,
                            model_count: 0,
                            error: Some(sanitized),
                            status: Some(status.to_owned()),
                            http_status,
                            models: Vec::new(),
                            model_found: None,
                            suggested_base_url: None,
                            latency_ms: Some(latency_ms),
                        }
                    }
                }
            };

        let unsupported_listing_404 = || {
            AdminProviderTestResponse {
            ok: true,
            model_count: 0,
            error: Some(
                "the endpoint answered, but its /models listing is not readable; connect it manually"
                    .to_owned(),
            ),
            status: Some("unsupported_listing".to_owned()),
            http_status: Some(404),
            models: Vec::new(),
            model_found: None,
            suggested_base_url: None,
            latency_ms: Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)),
        }
        };

        let first = discover_models_with_timeout(
            base_url,
            trimmed_key,
            protocol,
            self.policy.security.trusted_operator(),
            std::time::Duration::from_secs(10),
        )
        .await;
        let mut response = classify(first);
        if response.http_status == Some(404)
            && matches!(
                protocol,
                ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses
            )
        {
            match suggested_v1_base(base_url) {
                Some(suggested) => {
                    match discover_models_with_timeout(
                        &suggested,
                        trimmed_key,
                        protocol,
                        self.policy.security.trusted_operator(),
                        std::time::Duration::from_secs(10),
                    )
                    .await
                    {
                        Ok(models) => {
                            let latency_ms =
                                u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                            if discovered_echoes_credential(&models, trimmed_key) {
                                response = AdminProviderTestResponse {
                                    ok: false,
                                    model_count: 0,
                                    error: Some(CREDENTIAL_ECHO_MESSAGE.to_owned()),
                                    status: Some("credential_echo".to_owned()),
                                    http_status: None,
                                    models: Vec::new(),
                                    model_found: None,
                                    suggested_base_url: None,
                                    latency_ms: Some(latency_ms),
                                };
                            } else {
                                response = AdminProviderTestResponse {
                                    ok: false,
                                    model_count: models.len(),
                                    error: Some(
                                        "the endpoint lists its Models under /v1; adopt the suggested base URL"
                                            .to_owned(),
                                    ),
                                    status: Some("missing_v1".to_owned()),
                                    http_status: Some(404),
                                    models: probe_model_names(&models),
                                    model_found: probe_model_found(&models, model),
                                    suggested_base_url: Some(suggested),
                                    latency_ms: Some(latency_ms),
                                };
                            }
                        }
                        Err(DiscoveryError::HttpStatus(code @ (401 | 403))) => {
                            let latency_ms =
                                u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                            response = AdminProviderTestResponse {
                                ok: false,
                                model_count: 0,
                                error: Some(
                                    "the endpoint answers under /v1; adopt the suggested base URL"
                                        .to_owned(),
                                ),
                                status: Some("missing_v1".to_owned()),
                                http_status: Some(code),
                                models: Vec::new(),
                                model_found: None,
                                suggested_base_url: Some(suggested),
                                latency_ms: Some(latency_ms),
                            };
                        }
                        Err(_) => {
                            response = unsupported_listing_404();
                        }
                    }
                }
                None => {
                    response = unsupported_listing_404();
                }
            }
        }
        response
    }

    /// Updates one Deployment Provider's label, base URL, protocol, metadata vendor,
    /// API key, or enabled state (Operator only).
    pub async fn admin_update_deployment_provider(
        &self,
        operator: &HostAccount,
        provider_id: Id,
        patch: AdminUpdateProviderRequest,
    ) -> Result<AdminProviderView, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment Providers")
            .await?;
        self.reject_single_origin_mutation()?;
        if patch.name.is_none()
            && patch.base_url.is_none()
            && patch.protocol.is_none()
            && patch.metadata_vendor.is_none()
            && patch.api_key.is_none()
            && patch.enabled.is_none()
        {
            return Err(HostingError::Message(
                "specify at least one field to update (name, base_url, protocol, metadata_vendor, api_key, or enabled)"
                    .to_owned(),
            ));
        }
        let mut provider = self
            .store
            .host_provider(provider_id)
            .await?
            .ok_or(HostingError::NotFound("no such Deployment Provider"))?;
        if let Some(name) = patch.name {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(HostingError::Message(
                    "a Deployment Provider name cannot be empty".to_owned(),
                ));
            }
            provider.name = trimmed.to_owned();
        }
        if let Some(base_url) = patch.base_url {
            let trimmed = base_url.trim();
            validate_deployment_provider_url(trimmed)?;
            provider.base_url = trimmed.to_owned();
        }
        if let Some(protocol) = patch.protocol {
            provider.protocol = protocol_to_str(protocol)?;
        }
        if let Some(metadata_vendor) = patch.metadata_vendor {
            match metadata_vendor
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                Some(vendor_id) => {
                    let catalog = self
                        .catalog
                        .catalog()
                        .await
                        .map_err(|error| HostingError::Message(error.to_string()))?;
                    if catalog.provider(vendor_id).is_none() {
                        return Err(HostingError::Message(format!(
                            "the catalog has no vendor {vendor_id:?}"
                        )));
                    }
                    provider.vendor = Some(vendor_id.to_owned());
                }
                None => {
                    provider.vendor = None;
                }
            }
        }
        if let Some(api_key) = patch.api_key {
            let trimmed = api_key.trim();
            if trimmed.is_empty() {
                return Err(HostingError::Message(
                    "a Deployment Provider API key cannot be empty".to_owned(),
                ));
            }
            provider.sealed_api_key = self.seal_provider_key(provider.id, trimmed)?;
        }
        if let Some(enabled) = patch.enabled {
            provider.enabled = enabled;
        }
        provider.updated_at = Timestamp::now().as_microseconds();
        let updated = self.store.update_host_provider(&provider).await?;
        if !updated {
            return Err(HostingError::NotFound("no such Deployment Provider"));
        }
        let models = self.store.list_host_models(Some(provider.id)).await?;
        let model_count = models.len();
        let published_count = models.iter().filter(|m| m.published).count();
        Ok(AdminProviderView {
            id: provider.id,
            name: provider.name,
            protocol: provider.protocol,
            base_url: provider.base_url,
            vendor: provider.vendor,
            enabled: provider.enabled,
            created_at: provider.created_at,
            updated_at: provider.updated_at,
            model_count,
            published_count,
        })
    }

    /// Tests one Deployment Provider's stored endpoint and sealed API key (Operator only).
    pub async fn admin_test_deployment_provider(
        &self,
        operator: &HostAccount,
        provider_id: Id,
    ) -> Result<AdminProviderTestResponse, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment Providers")
            .await?;
        let provider = self
            .store
            .host_provider(provider_id)
            .await?
            .ok_or(HostingError::NotFound("no such Deployment Provider"))?;
        let protocol = protocol_from_str(&provider.protocol)?;
        let api_key = self.open_provider_key(provider.id, &provider.sealed_api_key)?;
        Ok(self
            .probe_deployment_endpoint(&provider.base_url, protocol, &api_key, None)
            .await)
    }

    /// Tests an unsaved Deployment Provider draft or a saved Deployment Provider
    /// with optional draft overrides (Operator only).
    pub async fn admin_test_deployment_provider_draft(
        &self,
        operator: &HostAccount,
        request: AdminTestProviderDraftRequest,
    ) -> Result<AdminProviderTestResponse, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment Providers")
            .await?;
        let (base_url, protocol, api_key) = if let Some(provider_id) = request.provider_id {
            let provider = self
                .store
                .host_provider(provider_id)
                .await?
                .ok_or(HostingError::NotFound("no such Deployment Provider"))?;
            let saved_protocol = protocol_from_str(&provider.protocol)?;
            let explicit_key = request
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map(str::to_owned);
            let base_url = request
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| provider.base_url.clone());
            validate_deployment_provider_url(&base_url)?;
            if explicit_key.is_none() && !same_url_origin(&provider.base_url, &base_url) {
                return Err(HostingError::Message(
                    "provide an API key when testing a different host or origin".to_owned(),
                ));
            }
            let protocol = request.protocol.unwrap_or(saved_protocol);
            let api_key = match explicit_key {
                Some(key) => key,
                None => self.open_provider_key(provider.id, &provider.sealed_api_key)?,
            };
            (base_url, protocol, api_key)
        } else {
            let vendor = request
                .vendor
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty());
            let (vendor_base, vendor_protocol) = if let Some(vendor_id) = vendor {
                let catalog = self
                    .catalog
                    .catalog()
                    .await
                    .map_err(|error| HostingError::Message(error.to_string()))?;
                let entry = catalog.provider(vendor_id).ok_or_else(|| {
                    HostingError::Message(format!("the catalog has no vendor {vendor_id:?}"))
                })?;
                (entry.base_url(), entry.protocol())
            } else {
                (None, None)
            };
            let base_url = request
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .map(str::to_owned)
                .or(vendor_base)
                .ok_or_else(|| {
                    HostingError::Message(
                        "testing a Deployment Provider draft needs a base_url".to_owned(),
                    )
                })?;
            let protocol = request
                .protocol
                .or(vendor_protocol)
                .unwrap_or(ProviderProtocol::ChatCompletions);
            let api_key = request.api_key.unwrap_or_default();
            (base_url, protocol, api_key)
        };
        validate_deployment_provider_url(&base_url)?;
        Ok(self
            .probe_deployment_endpoint(&base_url, protocol, &api_key, request.model.as_deref())
            .await)
    }

    /// Re-discovers Models from one Deployment Provider's endpoint (or catalog)
    /// and inserts any newly listed Models as draft without disturbing existing
    /// Models, pricing, or publish state (Operator only).
    pub async fn admin_refresh_deployment_provider(
        &self,
        operator: &HostAccount,
        provider_id: Id,
    ) -> Result<AdminProviderRefreshedResponse, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment Providers")
            .await?;
        self.reject_single_origin_mutation()?;
        let provider = self
            .store
            .host_provider(provider_id)
            .await?
            .ok_or(HostingError::NotFound("no such Deployment Provider"))?;
        let protocol = protocol_from_str(&provider.protocol)?;
        let api_key = self.open_provider_key(provider.id, &provider.sealed_api_key)?;
        let existing = self.store.list_host_models(Some(provider.id)).await?;
        let existing_names: HashSet<String> = existing.iter().map(|m| m.name.clone()).collect();
        let catalog = self.catalog.catalog().await.ok();
        let catalog_scale = self
            .store
            .deployment_config()
            .await?
            .catalog_credits_per_usd;
        let now = Timestamp::now().as_microseconds();

        let live = discover_models_with_timeout(
            &provider.base_url,
            api_key.trim(),
            protocol,
            self.policy.security.trusted_operator(),
            std::time::Duration::from_secs(10),
        )
        .await;

        let new_models: Vec<HostModelRecord> = match live {
            Ok(discovered) => {
                reject_credential_echo(&discovered, &api_key)?;
                discovered
                    .into_iter()
                    .filter(|item| !existing_names.contains(&item.name))
                    .map(|item| {
                        let matched = catalog.as_deref().and_then(|cat| {
                            cat.lookup_model(provider.vendor.as_deref(), &item.name, protocol)
                        });
                        let tools = !deployment_model_is_voice_only(&item.name)
                            && matched.as_ref().is_none_or(|m| m.tools);
                        HostModelRecord {
                            id: Id::new(),
                            provider_id: provider.id,
                            name: item.name,
                            display_name: item
                                .display_name
                                .or_else(|| matched.as_ref().and_then(|m| m.display_name.clone())),
                            context_limit: item
                                .context_limit
                                .or_else(|| matched.as_ref().and_then(|m| m.context_limit))
                                .unwrap_or(FALLBACK_CONTEXT_LIMIT),
                            max_output: item
                                .max_output
                                .or_else(|| matched.as_ref().and_then(|m| m.max_output))
                                .unwrap_or(FALLBACK_MAX_OUTPUT),
                            reads_images: matched.as_ref().is_some_and(|m| m.reads_images),
                            tools,
                            thinking: matched.as_ref().and_then(|m| m.thinking.clone()),
                            pricing: matched
                                .and_then(|m| m.pricing)
                                .map(|p| scale_catalog_pricing_to_credits(&p, catalog_scale)),
                            published: false,
                            created_at: now,
                            updated_at: now,
                        }
                    })
                    .collect()
            }
            Err(error) => {
                if is_unsupported_listing(&error)
                    && let Some(vendor_id) = provider.vendor.as_deref()
                    && let Some(entry) = catalog.as_deref().and_then(|cat| cat.provider(vendor_id))
                    && entry
                        .base_url()
                        .is_some_and(|u| same_url_origin(&provider.base_url, &u))
                {
                    entry
                        .models
                        .values()
                        .filter(|item| !existing_names.contains(&item.id))
                        .map(|item| HostModelRecord {
                            id: Id::new(),
                            provider_id: provider.id,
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
                            tools: !deployment_model_is_voice_only(&item.id) && item.tool_call,
                            thinking: item.thinking_for(protocol),
                            pricing: item
                                .pricing
                                .as_ref()
                                .map(|p| scale_catalog_pricing_to_credits(p, catalog_scale)),
                            published: false,
                            created_at: now,
                            updated_at: now,
                        })
                        .collect()
                } else {
                    return Err(HostingError::Message(error.to_string()));
                }
            }
        };

        let added_count = self
            .store
            .insert_missing_host_models(provider.id, &new_models)
            .await?;
        let config = self.store.deployment_config().await?;
        let all_models = self.store.list_host_models(Some(provider.id)).await?;
        let published_count = all_models.iter().filter(|m| m.published).count();
        let provider_view = AdminProviderView {
            id: provider.id,
            name: provider.name.clone(),
            protocol: provider.protocol,
            base_url: provider.base_url,
            vendor: provider.vendor,
            enabled: provider.enabled,
            created_at: provider.created_at,
            updated_at: provider.updated_at,
            model_count: all_models.len(),
            published_count,
        };
        let model_views = all_models
            .into_iter()
            .map(|m| admin_model_view(m, provider.name.clone(), config.default_model_id))
            .collect();
        Ok(AdminProviderRefreshedResponse {
            provider: provider_view,
            models: model_views,
            added_count,
        })
    }

    /// Manually adds one Model to an existing Deployment Provider (Operator only).
    pub async fn admin_add_deployment_model(
        &self,
        operator: &HostAccount,
        provider_id: Id,
        decl: AdminModelDeclaration,
    ) -> Result<AdminModelView, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment Models")
            .await?;
        self.reject_single_origin_mutation()?;
        let provider = self
            .store
            .host_provider(provider_id)
            .await?
            .ok_or(HostingError::NotFound("no such Deployment Provider"))?;
        let protocol = protocol_from_str(&provider.protocol)?;
        let model_name = decl.name.trim().to_owned();
        if model_name.is_empty() {
            return Err(HostingError::Message("a Model needs a name".to_owned()));
        }
        if decl.context_limit == Some(0) {
            return Err(HostingError::Message(
                "context_limit must be greater than 0".to_owned(),
            ));
        }
        if decl.max_output == Some(0) {
            return Err(HostingError::Message(
                "max_output must be greater than 0".to_owned(),
            ));
        }
        let existing = self.store.list_host_models(Some(provider.id)).await?;
        if existing.iter().any(|m| m.name == model_name) {
            return Err(HostingError::Host(HostError::DeploymentModelTaken(
                model_name,
            )));
        }
        let catalog = self.catalog.catalog().await.ok();
        let catalog_scale = self
            .store
            .deployment_config()
            .await?
            .catalog_credits_per_usd;
        let matched = catalog
            .as_deref()
            .and_then(|cat| cat.lookup_model(provider.vendor.as_deref(), &model_name, protocol));
        let pricing = decl.pricing.or_else(|| {
            matched
                .as_ref()
                .and_then(|m| m.pricing.as_ref())
                .map(|p| scale_catalog_pricing_to_credits(p, catalog_scale))
        });
        let published = decl.published.unwrap_or(false);
        if published && pricing.is_none() {
            return Err(HostingError::Message(format!(
                "Model {model_name:?} needs pricing before it can be published (use $0 for free models)"
            )));
        }
        let now = Timestamp::now().as_microseconds();
        let tools = if deployment_model_is_voice_only(&model_name) {
            false
        } else {
            decl.tools
                .or_else(|| matched.as_ref().map(|m| m.tools))
                .unwrap_or(true)
        };
        let record = HostModelRecord {
            id: Id::new(),
            provider_id: provider.id,
            name: model_name,
            display_name: decl
                .display_name
                .or_else(|| matched.as_ref().and_then(|m| m.display_name.clone())),
            context_limit: decl
                .context_limit
                .or_else(|| matched.as_ref().and_then(|m| m.context_limit))
                .unwrap_or(FALLBACK_CONTEXT_LIMIT),
            max_output: decl
                .max_output
                .or_else(|| matched.as_ref().and_then(|m| m.max_output))
                .unwrap_or(FALLBACK_MAX_OUTPUT),
            reads_images: decl
                .reads_images
                .or_else(|| matched.as_ref().map(|m| m.reads_images))
                .unwrap_or(false),
            tools,
            thinking: decl.thinking.or_else(|| matched.and_then(|m| m.thinking)),
            pricing,
            published,
            created_at: now,
            updated_at: now,
        };
        let adopt_default = (provider.enabled && record.published && host_model_tools(&record))
            .then_some(record.id);
        let default_model_id = self
            .store
            .insert_host_models(std::slice::from_ref(&record), adopt_default)
            .await?;
        Ok(admin_model_view(record, provider.name, default_model_id))
    }

    /// Deletes one Deployment Model (Operator only).
    pub async fn admin_delete_deployment_model(
        &self,
        operator: &HostAccount,
        model_id: Id,
    ) -> Result<bool, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment Models")
            .await?;
        self.reject_single_origin_mutation()?;
        Ok(self.store.delete_host_model(model_id).await?)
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
            .map(|m| {
                let provider_name = providers
                    .get(&m.provider_id)
                    .cloned()
                    .unwrap_or_else(|| "Deployment".to_owned());
                admin_model_view(m, provider_name, config.default_model_id)
            })
            .collect();
        Ok((config, views))
    }

    /// Updates pricing, specs, thinking, publish state, or recommended default status of one Deployment Model.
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
        if let Some(thinking) = patch.thinking {
            model.thinking = thinking;
        }
        if let Some(tools) = patch.tools {
            model.tools = tools;
        }
        if deployment_model_is_voice_only(&model.name) {
            model.tools = false;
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
                if !host_model_tools(&model) {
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
        } else if config.default_model_id == Some(model.id) && !host_model_tools(&model) {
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
        Ok(admin_model_view(
            model,
            provider_name,
            config.default_model_id,
        ))
    }

    async fn current_web_search_view(&self) -> Result<WebSearchConfigView, HostingError> {
        let config = self.store.deployment_config().await?;
        let stored = config.web_search.unwrap_or_default();
        let sealed = self
            .store
            .sealed_web_search_api_key()
            .await?
            .is_some_and(|key| !key.is_empty());
        let reusable = if matches!(
            stored.provider,
            WebSearchProviderKind::Auto | WebSearchProviderKind::DeepSeek
        ) {
            reusable_deepseek_available(&self.store.list_host_providers().await?)
        } else {
            false
        };
        Ok(web_search_view(&stored, sealed, reusable))
    }

    /// Reads the Deployment's hosted web-search configuration (Operator only).
    pub async fn admin_get_web_search(
        &self,
        operator: &HostAccount,
    ) -> Result<WebSearchConfigView, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment web search")
            .await?;
        self.current_web_search_view().await
    }

    /// Replaces the Deployment's hosted web-search configuration (Operator only).
    ///
    /// Auto keeps PR1's reuse of an enabled official DeepSeek Provider and
    /// ignores a dedicated key. A provider or SearXNG endpoint change clears
    /// the old sealed key in the same transaction as the configuration write.
    pub async fn admin_update_web_search(
        &self,
        operator: &HostAccount,
        stored: StoredWebSearchConfig,
    ) -> Result<WebSearchConfigView, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment web search")
            .await?;
        self.reject_single_origin_mutation()?;
        stored.validate(true).map_err(HostingError::Message)?;
        if stored.provider == WebSearchProviderKind::Auto {
            if stored.price_per_1k_micro_usd.is_some() || stored.base_url.is_some() {
                return Err(HostingError::Message(
                    "automatic Deployment web search cannot set a base URL or price".to_owned(),
                ));
            }
        } else if stored.price_per_1k_micro_usd.is_none() {
            return Err(HostingError::Message(
                "a dedicated Deployment web search backend needs a price per 1,000 calls (0 is Free)"
                    .to_owned(),
            ));
        }
        let mut config = self.store.deployment_config().await?;
        let previous = config.web_search.clone().unwrap_or_default();
        let key_binding_changed =
            previous.provider != stored.provider || previous.base_url != stored.base_url;
        config.web_search = Some(stored);
        config.updated_at = Timestamp::now().as_microseconds();
        if key_binding_changed {
            self.store
                .set_deployment_config_and_clear_web_search_key(&config)
                .await?;
        } else {
            self.store.set_deployment_config(&config).await?;
        }
        self.current_web_search_view().await
    }

    /// Seals the Deployment hosted web-search API key (Operator only).
    pub async fn admin_set_web_search_key(
        &self,
        operator: &HostAccount,
        api_key: String,
    ) -> Result<WebSearchConfigView, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment web search")
            .await?;
        self.reject_single_origin_mutation()?;
        let api_key = api_key.trim();
        if api_key.is_empty() {
            return Err(HostingError::Message(
                "a Deployment web-search API key cannot be empty".to_owned(),
            ));
        }
        let config = self.store.deployment_config().await?;
        match config
            .web_search
            .as_ref()
            .map(|stored| stored.provider)
            .unwrap_or_default()
        {
            WebSearchProviderKind::Auto => {
                return Err(HostingError::Message(
                    "select a DeepSeek, Tavily, or Brave web search backend before saving its API key"
                        .to_owned(),
                ));
            }
            WebSearchProviderKind::Searxng => {
                return Err(HostingError::Message(
                    "SearXNG does not use an API key".to_owned(),
                ));
            }
            WebSearchProviderKind::DeepSeek
            | WebSearchProviderKind::Tavily
            | WebSearchProviderKind::Brave => {}
        }
        let sealed = self.seal_web_search_key(api_key)?;
        self.store
            .set_sealed_web_search_api_key(Some(&sealed))
            .await?;
        self.current_web_search_view().await
    }

    /// Clears the Deployment hosted web-search API key (Operator only).
    pub async fn admin_clear_web_search_key(
        &self,
        operator: &HostAccount,
    ) -> Result<WebSearchConfigView, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment web search")
            .await?;
        self.reject_single_origin_mutation()?;
        self.store.set_sealed_web_search_api_key(None).await?;
        self.current_web_search_view().await
    }

    /// Tests the saved Deployment search backend without usage or credit writes.
    pub async fn admin_test_web_search(
        &self,
        operator: &HostAccount,
    ) -> Result<AdminWebSearchTestResponse, HostingError> {
        self.require_fresh_operator(operator, "only an Operator tests Deployment web search")
            .await?;
        let config = self.store.deployment_config().await?;
        let stored = config.web_search.clone().unwrap_or_default();
        let sealed = self.store.sealed_web_search_api_key().await?;
        if stored.mode == WebSearchMode::Off {
            return Ok(AdminWebSearchTestResponse {
                ok: false,
                provider: stored.provider,
                provider_name: web_search_provider_name(stored.provider).to_owned(),
                result_count: 0,
                error: Some("Deployment web search is turned off".to_owned()),
            });
        }
        let runtime = match self
            .resolve_web_search_config(Some(stored.clone()), sealed, config.catalog_credits_per_usd)
            .await
        {
            Ok(runtime) => runtime,
            Err(_) => {
                return Ok(AdminWebSearchTestResponse {
                    ok: false,
                    provider: stored.provider,
                    provider_name: web_search_provider_name(stored.provider).to_owned(),
                    result_count: 0,
                    error: Some(
                        "the saved Deployment web search configuration could not be loaded"
                            .to_owned(),
                    ),
                });
            }
        };
        let Some(runtime) = runtime else {
            return Ok(AdminWebSearchTestResponse {
                ok: false,
                provider: stored.provider,
                provider_name: web_search_provider_name(stored.provider).to_owned(),
                result_count: 0,
                error: Some(if stored.provider == WebSearchProviderKind::Auto {
                    "no enabled official DeepSeek Deployment Provider is available for automatic search"
                        .to_owned()
                } else {
                    "the selected Deployment web search backend has no usable API key or base URL"
                        .to_owned()
                }),
            });
        };
        let backend = match runtime.provider {
            WebSearchProviderKind::DeepSeek => neha_model_client::web::SearchBackend::DeepSeek,
            WebSearchProviderKind::Tavily => neha_model_client::web::SearchBackend::Tavily,
            WebSearchProviderKind::Brave => neha_model_client::web::SearchBackend::Brave,
            WebSearchProviderKind::Searxng => neha_model_client::web::SearchBackend::Searxng,
            WebSearchProviderKind::Auto => {
                return Err(HostingError::Message(
                    "automatic search did not resolve to a concrete backend".to_owned(),
                ));
            }
        };
        let client = neha_model_client::ModelClient::new(self.policy.security.clone())
            .map_err(|error| HostingError::Message(error.to_string()))?;
        match neha_model_client::web::search(
            &client,
            backend,
            &runtime.base_url,
            &runtime.api_key,
            "Neha web search connectivity test",
        )
        .await
        {
            Ok(result) => Ok(AdminWebSearchTestResponse {
                ok: true,
                provider: runtime.provider,
                provider_name: runtime.provider_name,
                result_count: result.results.len(),
                error: None,
            }),
            Err(error) => {
                let mut detail = error.to_string();
                if !runtime.api_key.is_empty() {
                    detail = detail.replace(&runtime.api_key, "<redacted>");
                }
                Ok(AdminWebSearchTestResponse {
                    ok: false,
                    provider: runtime.provider,
                    provider_name: runtime.provider_name,
                    result_count: 0,
                    error: Some(detail),
                })
            }
        }
    }

    /// Resolves one saved hosted-search configuration without reading or writing usage.
    async fn resolve_web_search_config(
        &self,
        configured: Option<StoredWebSearchConfig>,
        sealed: Option<Vec<u8>>,
        catalog_credits_per_usd: u64,
    ) -> Result<Option<ResolvedDeploymentWebSearch>, String> {
        let Some(admitted) = self
            .admit_web_search_config(configured, sealed, catalog_credits_per_usd)
            .await?
        else {
            return Ok(None);
        };
        admitted.open(self).map(Some)
    }

    /// Decides which hosted standalone search backend one saved configuration
    /// admits, without opening its credential.
    async fn admit_web_search_config(
        &self,
        configured: Option<StoredWebSearchConfig>,
        sealed: Option<Vec<u8>>,
        catalog_credits_per_usd: u64,
    ) -> Result<Option<AdmittedWebSearch>, String> {
        let config = configured.unwrap_or_default();
        if config.mode == WebSearchMode::Off {
            return Ok(None);
        }
        config.validate(true).map_err(|error| error.to_string())?;
        let sealed = sealed.filter(|key| !key.is_empty());
        let provider_name =
            |provider: WebSearchProviderKind| web_search_provider_name(provider).to_owned();
        let reuse_price = || {
            config.price_per_1k_micro_usd.unwrap_or_else(|| {
                scale_micro_usd_to_milli_credits(
                    DEEPSEEK_SEARCH_PRICE_PER_1K_MICRO_USD,
                    catalog_credits_per_usd,
                )
            })
        };
        match (config.provider, sealed) {
            (WebSearchProviderKind::Searxng, _) => {
                let Some(base_url) = config.base_url else {
                    return Ok(None);
                };
                let Some(price) = config.price_per_1k_micro_usd else {
                    return Err("a hosted SearXNG backend needs a price".to_owned());
                };
                Ok(Some(AdmittedWebSearch {
                    provider: WebSearchProviderKind::Searxng,
                    base_url,
                    provider_name: provider_name(WebSearchProviderKind::Searxng),
                    price_per_1k_micro_usd: Some(price),
                    credential: WebSearchCredential::Keyless,
                }))
            }
            (WebSearchProviderKind::Tavily | WebSearchProviderKind::Brave, Some(sealed)) => {
                let Some(price) = config.price_per_1k_micro_usd else {
                    return Err("a dedicated hosted search backend needs a price".to_owned());
                };
                let base_url = match config.provider {
                    WebSearchProviderKind::Tavily => TAVILY_SEARCH_BASE_URL,
                    WebSearchProviderKind::Brave => BRAVE_SEARCH_BASE_URL,
                    _ => unreachable!("dedicated backend matched above"),
                };
                Ok(Some(AdmittedWebSearch {
                    provider: config.provider,
                    base_url: base_url.to_owned(),
                    provider_name: provider_name(config.provider),
                    price_per_1k_micro_usd: Some(price),
                    credential: WebSearchCredential::SearchKey(sealed),
                }))
            }
            (WebSearchProviderKind::Tavily | WebSearchProviderKind::Brave, None) => Ok(None),
            (WebSearchProviderKind::DeepSeek, Some(sealed)) => Ok(Some(AdmittedWebSearch {
                provider: WebSearchProviderKind::DeepSeek,
                base_url: DEEPSEEK_SEARCH_BASE_URL.to_owned(),
                provider_name: provider_name(WebSearchProviderKind::DeepSeek),
                price_per_1k_micro_usd: Some(reuse_price()),
                credential: WebSearchCredential::SearchKey(sealed),
            })),
            (WebSearchProviderKind::Auto | WebSearchProviderKind::DeepSeek, _) => {
                let providers = self
                    .store
                    .list_host_providers()
                    .await
                    .map_err(|error| error.to_string())?;
                let Some(provider) = providers
                    .into_iter()
                    .find(|provider| provider.enabled && deployment_provider_is_deepseek(provider))
                else {
                    return Ok(None);
                };
                Ok(Some(AdmittedWebSearch {
                    provider: WebSearchProviderKind::DeepSeek,
                    base_url: provider.base_url,
                    provider_name: provider_name(WebSearchProviderKind::DeepSeek),
                    price_per_1k_micro_usd: Some(reuse_price()),
                    credential: WebSearchCredential::ProviderKey {
                        id: provider.id,
                        sealed: provider.sealed_api_key,
                    },
                }))
            }
        }
    }

    /// Builds the Space-facing Deployment Model catalog for one User in one Space.
    pub async fn delegated_catalog(
        &self,
        space_id: Id,
        subject: Option<&str>,
    ) -> Result<DeploymentCatalog, String> {
        let config = self
            .store
            .deployment_config()
            .await
            .map_err(|error| error.to_string())?;
        let account_id = match subject {
            Some(subj) => self
                .resolve_active_member_account(space_id, subj)
                .await
                .map_err(|error| error.to_string())?,
            None => None,
        };
        let credit = match account_id {
            Some(id) => self
                .store
                .account_credit(id)
                .await
                .map_err(|error| error.to_string())?,
            None => None,
        };
        let providers = self
            .store
            .list_host_providers()
            .await
            .map_err(|error| error.to_string())?;
        let sealed_search_key = self
            .store
            .sealed_web_search_api_key()
            .await
            .map_err(|error| error.to_string())?;
        let models = if providers.iter().any(|provider| provider.enabled) {
            self.store
                .list_host_models(None)
                .await
                .map_err(|error| error.to_string())?
        } else {
            Vec::new()
        };
        Ok(build_delegated_catalog(
            &config,
            credit.as_ref(),
            providers,
            models,
            sealed_search_key.as_deref(),
        ))
    }

    /// Reads the Deployment's hosted web search configuration view without the
    /// Model catalog or any secret.
    pub async fn delegated_web_search_config(&self) -> Result<WebSearchConfigView, String> {
        self.current_web_search_view()
            .await
            .map_err(|error| error.to_string())
    }

    /// Decides whether the Deployment admits a hosted standalone web search
    /// supply for one Space and Account, without opening any sealed key.
    pub async fn delegated_web_search_supply(
        &self,
        space_id: Id,
        subject: Option<&str>,
    ) -> Result<Option<neha_record::billing::DeploymentWebSearchSupply>, String> {
        Ok(self
            .admit_delegated_web_search(space_id, subject)
            .await?
            .map(|admitted| neha_record::billing::DeploymentWebSearchSupply {
                provider: admitted.provider,
                base_url: admitted.base_url,
            }))
    }

    /// Resolves the Deployment's hosted standalone web search backend, if any.
    ///
    /// Explicit backends use their saved key (SearXNG uses none); Auto reuses
    /// an enabled official DeepSeek Deployment Provider. A paused Deployment,
    /// a suspended Account, and a paid backend without remaining credit admit
    /// no runtime, so a diagnostic Test can never spend the Operator's key for
    /// an Account that could not use it in a Run. Admission is decided before
    /// any sealed key is opened. The returned key is transient and never stored
    /// in Space state.
    pub async fn delegated_web_search_runtime(
        &self,
        space_id: Id,
        subject: Option<&str>,
    ) -> Result<Option<ResolvedDeploymentWebSearch>, String> {
        let Some(admitted) = self.admit_delegated_web_search(space_id, subject).await? else {
            return Ok(None);
        };
        admitted.open(self).map(Some)
    }

    /// Applies the Deployment's hosted web search admission (pause,
    /// suspension, credit, configured backend, and key presence) and returns
    /// the admitted backend before its credential is opened.
    async fn admit_delegated_web_search(
        &self,
        space_id: Id,
        subject: Option<&str>,
    ) -> Result<Option<AdmittedWebSearch>, String> {
        let config = self
            .store
            .deployment_config()
            .await
            .map_err(|error| error.to_string())?;
        if config.managed_models_paused {
            return Ok(None);
        }
        // Automatic with no dedicated backend reuses an enabled official
        // DeepSeek Provider; the Run meter charges that supply at DeepSeek's
        // fallback rate, so a priced reuse needs the same credit admission as
        // an explicitly priced backend. A Deployment with no reusable
        // DeepSeek Provider has no Automatic runtime to price.
        let price = match config.web_search.as_ref() {
            Some(stored) if stored.provider != WebSearchProviderKind::Auto => {
                stored.price_per_1k_micro_usd.unwrap_or(0)
            }
            _ => {
                let reusable = self
                    .store
                    .list_host_providers()
                    .await
                    .map_err(|error| error.to_string())?
                    .iter()
                    .any(|provider| provider.enabled && deployment_provider_is_deepseek(provider));
                if reusable {
                    scale_micro_usd_to_milli_credits(
                        DEEPSEEK_SEARCH_PRICE_PER_1K_MICRO_USD,
                        config.catalog_credits_per_usd,
                    )
                } else {
                    0
                }
            }
        };
        let credit = self.delegated_account_credit(space_id, subject).await?;
        if let Some(credit) = &credit
            && (credit.suspended || credit.global_paused)
        {
            return Ok(None);
        }
        // A paid hosted search needs an Account credit row with something left;
        // a Free (`$0`) hosted search admits an Account with no credit row.
        if price > 0
            && credit
                .as_ref()
                .is_none_or(|credit| credit.remaining_micro_usd == 0)
        {
            return Ok(None);
        }
        let configured = config.web_search.clone();
        let sealed = self
            .store
            .sealed_web_search_api_key()
            .await
            .map_err(|error| error.to_string())?;
        self.admit_web_search_config(configured, sealed, config.catalog_credits_per_usd)
            .await
    }

    /// Resolves one published Deployment Model and transiently unseals its API
    /// key in memory for an in-process Space runtime call.
    pub async fn delegated_resolve_runtime(
        &self,
        model_id: Id,
    ) -> Result<Option<ResolvedDeploymentModel>, String> {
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
        Ok(Some(ResolvedDeploymentModel {
            provider: HostProviderRecord {
                sealed_api_key: Vec::new(),
                ..provider
            },
            model,
            api_key,
        }))
    }
}

#[cfg(test)]
mod web_search_tests {
    use super::{StoredWebSearchConfig, WebSearchProviderKind, web_search_view};

    #[test]
    fn web_search_key_presence_follows_the_selected_backend() {
        let automatic = StoredWebSearchConfig::default();
        let view = web_search_view(&automatic, false, true);
        assert!(view.has_api_key);
        assert!(!view.has_dedicated_key);
        let view = web_search_view(&automatic, false, false);
        assert!(!view.has_api_key);
        assert!(!view.has_dedicated_key);
        // A legacy sealed key never lights up Automatic: it is ignored at run time.
        let legacy = web_search_view(&automatic, true, false);
        assert!(!legacy.has_api_key);
        assert!(!legacy.has_dedicated_key);

        let tavily = StoredWebSearchConfig {
            provider: WebSearchProviderKind::Tavily,
            ..StoredWebSearchConfig::default()
        };
        let view = web_search_view(&tavily, true, true);
        assert!(view.has_api_key);
        assert!(view.has_dedicated_key);
        let view = web_search_view(&tavily, false, true);
        assert!(
            !view.has_api_key,
            "Tavily never reuses a DeepSeek Provider key"
        );
        assert!(!view.has_dedicated_key);

        let brave = StoredWebSearchConfig {
            provider: WebSearchProviderKind::Brave,
            ..StoredWebSearchConfig::default()
        };
        assert!(web_search_view(&brave, true, false).has_dedicated_key);
        assert!(!web_search_view(&brave, false, true).has_api_key);

        let deepseek = StoredWebSearchConfig {
            provider: WebSearchProviderKind::DeepSeek,
            ..StoredWebSearchConfig::default()
        };
        let reused = web_search_view(&deepseek, false, true);
        assert!(reused.has_api_key, "DeepSeek may reuse a Provider key");
        assert!(!reused.has_dedicated_key);
        let dedicated = web_search_view(&deepseek, true, false);
        assert!(dedicated.has_api_key);
        assert!(dedicated.has_dedicated_key);

        let searxng = StoredWebSearchConfig {
            provider: WebSearchProviderKind::Searxng,
            base_url: Some("http://127.0.0.1:8080".to_owned()),
            ..StoredWebSearchConfig::default()
        };
        let view = web_search_view(&searxng, true, true);
        assert!(!view.has_api_key);
        assert!(!view.has_dedicated_key);
    }

    #[test]
    fn validate_deployment_provider_url_requires_http_or_https_with_host() {
        for valid in [
            "https://api.openai.com/v1",
            "http://127.0.0.1:8080/v1",
            "http://localhost:11434",
        ] {
            assert!(
                super::validate_deployment_provider_url(valid).is_ok(),
                "expected valid URL: {valid}"
            );
        }
        for invalid in [
            "",
            "not-a-url",
            "ftp://example.com/v1",
            "file:///etc/passwd",
            "https://",
            "javascript:alert(1)",
        ] {
            assert!(
                super::validate_deployment_provider_url(invalid).is_err(),
                "expected invalid URL: {invalid}"
            );
        }
    }

    mod catalog_prop_tests {
        use std::collections::{HashMap, HashSet};

        use neha::id::Id;
        use neha::usage::ModelPricing;
        use proptest::prelude::*;

        use super::super::{
            HostAccountCreditRecord, HostDeploymentConfig, HostModelRecord, HostProviderRecord,
            build_delegated_catalog,
        };

        fn fixed_id(tag: &[u8], idx: u8) -> Id {
            Id::from_deterministic(0, &[tag, &[idx]])
        }

        fn free_pricing() -> ModelPricing {
            ModelPricing::free()
        }

        proptest! {
            #[test]
            fn build_delegated_catalog_clears_sealed_keys_filters_published_and_picks_tool_default(
                provider_specs in proptest::collection::vec(
                    (any::<bool>(), any::<bool>(), proptest::collection::vec(any::<u8>(), 1..32)),
                    0..6,
                ),
                model_specs in proptest::collection::vec(
                    (0u8..6, any::<bool>(), any::<bool>(), any::<bool>()),
                    0..14,
                ),
                configured_default in prop_oneof![Just(None), (0u8..14).prop_map(Some)],
                paused in any::<bool>(),
                credit_spec in prop_oneof![
                    Just(None),
                    (0u64..10_000, 0u64..10_000, any::<bool>()).prop_map(Some),
                ],
                has_search_key in any::<bool>(),
            ) {
                let mut providers = Vec::with_capacity(provider_specs.len());
                let mut enabled_map = HashMap::new();
                for (idx, (enabled, is_deepseek, secret_bytes)) in provider_specs.iter().enumerate() {
                    let id = fixed_id(b"cat-provider", idx as u8);
                    enabled_map.insert(id, *enabled);
                    providers.push(HostProviderRecord {
                        id,
                        name: format!("Provider {idx}"),
                        protocol: "chat_completions".to_owned(),
                        base_url: if *is_deepseek {
                            "https://api.deepseek.com".to_owned()
                        } else {
                            format!("https://provider-{idx}.example.com/v1")
                        },
                        vendor: is_deepseek.then(|| "deepseek".to_owned()),
                        sealed_api_key: secret_bytes.clone(),
                        enabled: *enabled,
                        created_at: 1,
                        updated_at: 1,
                    });
                }

                let mut models = Vec::with_capacity(model_specs.len());
                for (idx, (prov_idx, published, priced, tools)) in model_specs.iter().enumerate() {
                    let provider_id = if providers.is_empty() {
                        fixed_id(b"cat-missing-prov", *prov_idx)
                    } else {
                        providers[(*prov_idx as usize) % providers.len()].id
                    };
                    models.push(HostModelRecord {
                        id: fixed_id(b"cat-model", idx as u8),
                        provider_id,
                        name: format!("model-{idx}"),
                        display_name: None,
                        context_limit: 128_000,
                        max_output: 8_192,
                        reads_images: false,
                        tools: *tools,
                        thinking: None,
                        pricing: priced.then(free_pricing),
                        published: *published,
                        created_at: 1,
                        updated_at: 1,
                    });
                }

                let default_model_id = configured_default
                    .filter(|idx| (*idx as usize) < models.len())
                    .map(|idx| models[idx as usize].id);
                let config = HostDeploymentConfig {
                    managed_models_paused: paused,
                    default_model_id,
                    ..HostDeploymentConfig::default()
                };
                let credit =
                    credit_spec.map(|(granted, spent, suspended)| HostAccountCreditRecord {
                        account_id: fixed_id(b"cat-account", 0),
                        granted_micro_usd: granted,
                        spent_micro_usd: spent,
                        compute_spent_micro_usd: 0,
                        suspended,
                        updated_at: 1,
                    });
                let search_key = has_search_key.then_some(&b"sealed-search-key"[..]);

                let catalog = build_delegated_catalog(
                    &config,
                    credit.as_ref(),
                    providers,
                    models,
                    search_key,
                );

                // Every returned provider MUST have its sealed_api_key cleared, be enabled,
                // be referenced by at least one returned model, and be sorted by id.
                let returned_provider_ids: HashSet<Id> =
                    catalog.providers.iter().map(|p| p.id).collect();
                let referenced_provider_ids: HashSet<Id> =
                    catalog.models.iter().map(|m| m.provider_id).collect();
                prop_assert_eq!(&returned_provider_ids, &referenced_provider_ids);
                for provider in &catalog.providers {
                    prop_assert!(
                        provider.sealed_api_key.is_empty(),
                        "catalog must never leak sealed_api_key"
                    );
                    prop_assert!(provider.enabled);
                    prop_assert_eq!(enabled_map.get(&provider.id), Some(&true));
                }
                for pair in catalog.providers.windows(2) {
                    prop_assert!(pair[0].id < pair[1].id);
                }

                // Every returned model MUST be published, priced, and belong to an enabled provider.
                for model in &catalog.models {
                    prop_assert!(model.published);
                    prop_assert!(model.pricing.is_some());
                    prop_assert_eq!(enabled_map.get(&model.provider_id), Some(&true));
                }

                // Default model selection:
                // - Positive credit: configured default if returned & tool-capable, else first tool-capable model.
                // - Zero credit: configured default if returned & free tool-capable, else first free tool-capable
                //   model if any, else configured default if tool-capable, else first tool-capable model.
                let has_positive_credit = credit
                    .as_ref()
                    .is_some_and(|c| !c.suspended && c.granted_micro_usd > c.spent_micro_usd);
                let is_free_model = |m: &HostModelRecord| {
                    m.pricing.as_ref().is_some_and(ModelPricing::is_free)
                };
                let is_free_tool_model = |m: &HostModelRecord| m.tools && is_free_model(m);
                let expected_default = if has_positive_credit {
                    default_model_id
                        .filter(|id| catalog.models.iter().any(|m| m.id == *id && m.tools))
                        .or_else(|| catalog.models.iter().find(|m| m.tools).map(|m| m.id))
                } else {
                    default_model_id
                        .filter(|id| {
                            catalog
                                .models
                                .iter()
                                .any(|m| m.id == *id && is_free_tool_model(m))
                        })
                        .or_else(|| {
                            catalog
                                .models
                                .iter()
                                .find(|m| is_free_tool_model(m))
                                .map(|m| m.id)
                        })
                        .or_else(|| {
                            default_model_id
                                .filter(|id| catalog.models.iter().any(|m| m.id == *id && m.tools))
                        })
                        .or_else(|| catalog.models.iter().find(|m| m.tools).map(|m| m.id))
                };
                prop_assert_eq!(catalog.default_model_id, expected_default);

                // Funding flags are active only when the catalog exposes at least one model.
                if catalog.models.is_empty() {
                    prop_assert!(!catalog.funded);
                    prop_assert!(!catalog.ever_funded);
                } else {
                    let expected_ever_funded = credit
                        .as_ref()
                        .is_some_and(|c| c.granted_micro_usd > 0 || c.suspended);
                    let suspended = credit.as_ref().is_some_and(|c| c.suspended);
                    let default_is_free = expected_default
                        .and_then(|id| catalog.models.iter().find(|m| m.id == id))
                        .is_some_and(is_free_model);
                    let expected_funded =
                        !paused && !suspended && (has_positive_credit || default_is_free);
                    prop_assert_eq!(catalog.ever_funded, expected_ever_funded);
                    prop_assert_eq!(catalog.funded, expected_funded);
                }
            }
        }
    }
}

#[cfg(test)]
mod voice_model_tests {
    use super::{
        HostAccountCreditRecord, HostDeploymentConfig, HostModelRecord, HostProviderRecord,
        admin_model_view, build_delegated_catalog, deployment_model_is_voice_only,
    };
    use neha::id::Id;
    use neha::usage::ModelPricing;

    fn model(provider: Id, id: Id, name: &str, tools: bool) -> HostModelRecord {
        HostModelRecord {
            id,
            provider_id: provider,
            name: name.to_owned(),
            display_name: None,
            context_limit: 128_000,
            max_output: 8_192,
            reads_images: false,
            tools,
            thinking: None,
            pricing: Some(ModelPricing::free()),
            published: true,
            created_at: 1,
            updated_at: 1,
        }
    }

    #[test]
    fn voice_model_names_are_recognized_across_speech_and_realtime_families() {
        for name in [
            "whisper-1",
            "gpt-4o-transcribe",
            "tts-1",
            "nova-3",
            "flux-general-en",
            "gpt-realtime",
            "qwen3.5-omni-flash-realtime",
        ] {
            assert!(deployment_model_is_voice_only(name), "{name}");
        }
        for name in ["gpt-4o", "deepseek-v4.1-flash", "custom-chat"] {
            assert!(!deployment_model_is_voice_only(name), "{name}");
        }
    }

    #[test]
    fn delegated_catalog_masks_voice_models_and_never_makes_them_default() {
        let provider_id = Id::new();
        let chat = Id::new();
        let whisper = Id::new();
        let realtime = Id::new();
        let qwen = Id::new();
        let providers = vec![HostProviderRecord {
            id: provider_id,
            name: "Hosted".to_owned(),
            protocol: "chat_completions".to_owned(),
            base_url: "https://hosted.invalid/v1".to_owned(),
            vendor: None,
            sealed_api_key: vec![1, 2, 3],
            enabled: true,
            created_at: 1,
            updated_at: 1,
        }];
        let models = vec![
            model(provider_id, whisper, "whisper-1", true),
            model(provider_id, realtime, "gpt-realtime", true),
            model(provider_id, qwen, "qwen3.5-omni-flash-realtime", true),
            model(provider_id, chat, "custom-chat", true),
        ];
        let config = HostDeploymentConfig {
            default_model_id: Some(whisper),
            ..HostDeploymentConfig::default()
        };
        let credit = HostAccountCreditRecord {
            account_id: Id::new(),
            granted_micro_usd: 10_000,
            spent_micro_usd: 0,
            compute_spent_micro_usd: 0,
            suspended: false,
            updated_at: 1,
        };
        let catalog = build_delegated_catalog(&config, Some(&credit), providers, models, None);
        assert_eq!(
            catalog.default_model_id,
            Some(chat),
            "a configured voice-only default falls through to the chat Model"
        );
        for id in [whisper, realtime, qwen] {
            let voice = catalog.models.iter().find(|model| model.id == id).unwrap();
            assert!(!voice.tools, "{:?} must not call tools", voice.name);
            let view = admin_model_view(voice.clone(), "Hosted".to_owned(), None);
            assert!(!view.tools, "{:?} admin view hides tools", voice.name);
        }
    }
}
