//! Wire shapes for Deployment hosted Providers and Models.

use neha::id::Id;
use neha::surface::{ProviderProtocol, StoredWebSearchConfig};
use neha::usage::ModelPricing;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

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
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("enabled", &self.enabled)
            .finish()
    }
}

/// Response payload for testing one Deployment hosted Provider's connection.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminProviderTestResponse {
    /// Whether the upstream endpoint accepted the sealed API key.
    pub ok: bool,
    /// Number of Models discovered from the endpoint when `ok` is true.
    pub model_count: usize,
    /// Optional error summary when `ok` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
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
