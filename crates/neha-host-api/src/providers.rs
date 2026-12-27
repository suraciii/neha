//! Wire shapes for Deployment hosted Providers and Models.

use neha::id::Id;
use neha::surface::{ProviderProtocol, StoredWebSearchConfig, Thinking};
use neha::usage::ModelPricing;
use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Request payload for adding a Deployment hosted Provider.
#[derive(Clone, Serialize, Deserialize, TS)]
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
    /// Discovered Model names to keep, when `discover` is set, or catalog
    /// Model names to import when connecting a catalog vendor. An absent list
    /// keeps every Model the vendor or endpoint lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_models: Option<Vec<String>>,
    /// Model names to publish immediately (only allowed for Models with pricing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_models: Option<Vec<String>>,
    /// Optional catalog vendor ID used as the metadata/reference-pricing source
    /// for a custom Deployment Provider (e.g. a proxy or relay speaking an
    /// official vendor's model names).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_vendor: Option<String>,
    /// Optional default context-window override for custom Models that do not
    /// state their own context limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_context_limit: Option<u32>,
    /// Optional default max-output override for custom Models that do not
    /// state their own max output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_max_output: Option<u32>,
    /// When `true`, immediately publish every connected Model that carries
    /// pricing (catalog or declared), and adopt the first published
    /// tool-capable Model as the Deployment default if none is set yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_all_priced: Option<bool>,
}

impl std::fmt::Debug for AdminAddProviderRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminAddProviderRequest")
            .field("name", &self.name)
            .field("vendor", &self.vendor)
            .field("protocol", &self.protocol)
            .field("base_url", &self.base_url)
            .field("api_key", &"<redacted>")
            .field("discover", &self.discover)
            .field("models", &self.models)
            .field("selected_models", &self.selected_models)
            .field("publish_models", &self.publish_models)
            .field("metadata_vendor", &self.metadata_vendor)
            .field("default_context_limit", &self.default_context_limit)
            .field("default_max_output", &self.default_max_output)
            .field("publish_all_priced", &self.publish_all_priced)
            .finish()
    }
}

/// Request payload for previewing the Models an endpoint or catalog vendor offers.
#[derive(Clone, Default, Serialize, Deserialize, TS)]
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
    /// Optional catalog vendor id used as metadata/pricing source on custom endpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_vendor: Option<String>,
    /// Whether to query the upstream `/models` endpoint (`true`) or return
    /// catalog-only presets (`false`, catalog vendors only). Defaults to `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discover: Option<bool>,
}

impl std::fmt::Debug for AdminPreviewProviderRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminPreviewProviderRequest")
            .field("base_url", &self.base_url)
            .field("protocol", &self.protocol)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("vendor", &self.vendor)
            .field("metadata_vendor", &self.metadata_vendor)
            .field("discover", &self.discover)
            .finish()
    }
}

/// Request payload for probing an unsaved Deployment Provider draft or a saved
/// Deployment Provider with optional unsaved overrides.
#[derive(Clone, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminTestProviderDraftRequest {
    /// Saved Deployment Provider ID to probe (optional; absent probes a draft).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<Id>,
    /// Catalog vendor ID for a draft probe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// Endpoint base URL to probe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Protocol to probe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderProtocol>,
    /// Upstream API key to probe (optional when `provider_id` is set and the
    /// saved sealed key should be reused).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Optional Model ID to check for presence in the listing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl std::fmt::Debug for AdminTestProviderDraftRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminTestProviderDraftRequest")
            .field("provider_id", &self.provider_id)
            .field("vendor", &self.vendor)
            .field("base_url", &self.base_url)
            .field("protocol", &self.protocol)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("model", &self.model)
            .finish()
    }
}

/// One Model declared when adding a custom Deployment Provider or adding a
/// Model to an existing Deployment Provider.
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
    pub thinking: Option<Thinking>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<ModelPricing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<bool>,
}

/// Request payload for updating one Deployment hosted Provider.
#[derive(Clone, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminUpdateProviderRequest {
    /// New human-readable Provider label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// New endpoint base URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// New upstream protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderProtocol>,
    /// New catalog metadata vendor (`Some(None)` clears it).
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional)]
    pub metadata_vendor: Option<Option<String>>,
    /// New upstream API key (re-sealed at rest; never returned).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Whether the Provider is enabled for Space Model resolution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

impl std::fmt::Debug for AdminUpdateProviderRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminUpdateProviderRequest")
            .field("name", &self.name)
            .field("base_url", &self.base_url)
            .field("protocol", &self.protocol)
            .field("metadata_vendor", &self.metadata_vendor)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("enabled", &self.enabled)
            .finish()
    }
}

/// Response payload for testing one Deployment hosted Provider's connection.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminProviderTestResponse {
    /// Whether the upstream endpoint accepted the API key.
    pub ok: bool,
    /// Number of Models discovered from the endpoint when `ok` is true.
    pub model_count: usize,
    /// Optional error summary when `ok` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Structured probe status (`ok`, `missing_v1`, `unsupported_listing`,
    /// `auth_failed`, `not_found`, `server_error`, `unreachable`, `credential_echo`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub status: Option<String>,
    /// HTTP status code reported by the upstream endpoint, when one answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub http_status: Option<u16>,
    /// Sample of discovered Model names reported by the probe.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// Whether a specifically requested Model name appeared in the listing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model_found: Option<bool>,
    /// Suggested base URL (for example adding `/v1`) when the probe spotted a
    /// working sibling path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suggested_base_url: Option<String>,
    /// Round-trip duration in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub latency_ms: Option<u64>,
}

/// Request payload for updating one Deployment hosted Model.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminUpdateModelRequest {
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional)]
    pub display_name: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional)]
    pub pricing: Option<Option<ModelPricing>>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional)]
    pub thinking: Option<Option<Thinking>>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thinking: Option<Thinking>,
    pub pricing: Option<ModelPricing>,
    pub published: bool,
    pub is_default: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// One Model an endpoint or catalog listed in a read-only preview (never persisted).
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminPreviewModelView {
    pub name: String,
    pub display_name: Option<String>,
    pub context_limit: Option<u32>,
    pub max_output: Option<u32>,
    pub reads_images: bool,
    pub tools: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thinking: Option<Thinking>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub doc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_model: Option<String>,
    pub model_count: usize,
    pub priced_model_count: usize,
}

#[cfg(test)]
mod web_search_tests {
    use super::AdminWebSearchKeyRequest;

    #[test]
    fn web_search_key_debug_is_redacted() {
        let request = AdminWebSearchKeyRequest {
            api_key: "sk-web-search-secret".to_owned(),
        };
        assert_eq!(
            format!("{request:?}"),
            "AdminWebSearchKeyRequest { api_key: \"<redacted>\" }"
        );
        assert!(!format!("{request:?}").contains("sk-web-search-secret"));
    }
}

/// Request payload for replacing the Deployment's hosted web-search configuration.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminWebSearchUpdate {
    /// The complete stored configuration. The API key is managed separately.
    pub config: StoredWebSearchConfig,
}

/// Request payload for sealing the Deployment's hosted web-search API key.
#[derive(Clone, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminWebSearchKeyRequest {
    /// Upstream API key, sealed at rest and never returned.
    pub api_key: String,
}

impl std::fmt::Debug for AdminWebSearchKeyRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AdminWebSearchKeyRequest")
            .field("api_key", &"<redacted>")
            .finish()
    }
}

/// Operator-facing result of testing the saved Deployment search backend.
///
/// This reuses the Space command's response shape so the Console and CLI read
/// one wire contract. Its TypeScript definition is exported to `surface.ts`.
pub type AdminWebSearchTestResponse = neha::surface::WebSearchTestResult;
