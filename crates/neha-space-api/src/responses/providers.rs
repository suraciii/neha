use neha::id::Id;
use neha::surface::{
    ModelOverrides, ModelSource, ProviderDiscoveryMode, ProviderProtocol, Thinking, ThinkingLevel,
};
use neha::usage::ProviderScope;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One vendor the catalog knows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct CatalogVendor {
    /// Its catalog identifier.
    pub id: String,
    /// The name the catalog shows.
    pub name: String,
    /// The npm package that speaks its protocol.
    pub npm: String,
    /// The protocol the Space speaks to it, when it can speak one.
    pub protocol: Option<ProviderProtocol>,
    /// Whether the catalog names enough to connect it without overrides.
    pub selectable: bool,
    /// The base address the catalog names.
    pub api: Option<String>,
    /// The environment variables that hold its key.
    pub env: Vec<String>,
    /// The documentation address it names.
    pub doc: Option<String>,
    /// How many Models it offers.
    pub model_count: usize,
    /// Whether the catalog offers a connectable Provider with a recognized
    /// speech Model. The voice configuration lists the actual choices.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_speech: bool,
}

/// One Model an unsaved connection would offer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PreviewModel {
    /// The name the Provider expects.
    pub name: String,
    /// The context window in tokens.
    pub context_limit: u32,
    /// The largest output in tokens.
    pub max_output: u32,
    /// Whether it reads images.
    pub reads_images: bool,
    /// Whether it can think.
    pub thinks: bool,
    /// Whether it can call tools.
    pub tools: bool,
    /// The value each thinking level sends, when one is known.
    pub thinking: Option<Thinking>,
    /// The accepted thinking levels for older readers.
    pub thinking_levels: Vec<ThinkingLevel>,
    /// Where the metadata came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub source: Option<ModelSource>,
    /// Whether a capability used the conservative fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub metadata_unavailable: Option<bool>,
    /// Where each field came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub field_sources: Option<neha::surface::ModelFieldSources>,
    /// The fields the connection states instead of inheriting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub overrides: Option<ModelOverrides>,
    /// The metadata's display name, when it differs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub display_name: Option<String>,
    /// The metadata's lifecycle status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub status: Option<String>,
    /// The metadata's release date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub release_date: Option<String>,
    /// Resolved per-million-token pricing in micro-USD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub pricing: Option<neha::usage::ModelPricing>,
    /// The speech role the Model serves under the Provider's protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub speech: Option<neha::model::SpeechRole>,
    /// The native realtime dialog dialect the Model serves under the
    /// Provider's protocol, when it is a realtime Model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub realtime: Option<neha::model::RealtimeDialogKind>,
}

/// One recorded Model as a Provider command answers it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct RecordedModel {
    /// The Model identifier.
    pub id: Id,
    /// The name the Provider expects.
    pub name: String,
    /// The context window in tokens.
    pub context_limit: u32,
    /// The largest output in tokens.
    pub max_output: u32,
    /// Whether it reads images.
    pub reads_images: bool,
    /// Whether it can think.
    pub thinks: bool,
    /// Whether it can call tools.
    pub tools: bool,
    /// The value each thinking level sends, when one is known.
    pub thinking: Option<Thinking>,
    /// The accepted thinking levels for older readers.
    pub thinking_levels: Vec<ThinkingLevel>,
    /// Where the metadata came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub source: Option<ModelSource>,
    /// The fields an Admin stated instead of inheriting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub overrides: Option<ModelOverrides>,
    /// The metadata's display name, when it differs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub display_name: Option<String>,
    /// The metadata's lifecycle status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub status: Option<String>,
    /// The metadata's release date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub release_date: Option<String>,
    /// Whether a capability used the conservative fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub metadata_unavailable: Option<bool>,
    /// Where each field came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub field_sources: Option<neha::surface::ModelFieldSources>,
    /// Resolved per-million-token pricing in micro-USD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub pricing: Option<neha::usage::ModelPricing>,
}

/// The Models an unsaved catalog connection would offer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct CatalogPreview {
    /// The vendor the preview names.
    pub vendor: String,
    /// The protocol the Space would speak.
    pub protocol: ProviderProtocol,
    /// The base address the catalog names.
    pub base_url: Option<String>,
    /// The Models the connection would offer.
    pub models: Vec<PreviewModel>,
    /// The default Model it would name.
    pub default_model: Option<String>,
}

/// One deduplicated catalog Model spec returned by `catalog_search`.
///
/// Carries only capabilities and token limits—never third-party pricing—so a
/// User can fill in an alias or custom Model's specs without copying another
/// vendor's rates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct CatalogModelMatch {
    /// Representative Model identifier (unprefixed when available).
    pub id: String,
    /// Human-readable display label, when it differs from `id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub display_name: Option<String>,
    /// Representative catalog vendor id.
    pub vendor: String,
    /// Resolved context window in tokens, when stated by the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub context_limit: Option<u32>,
    /// Resolved maximum output in tokens, when stated by the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub max_output: Option<u32>,
    /// Whether the Model reads images.
    pub reads_images: bool,
    /// Whether the Model supports tool calls.
    pub tools: bool,
    /// Resolved thinking levels for the requested protocol, when supported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub thinking: Option<Thinking>,
}

/// The answer of `provider_preview`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ProviderPreviewResult {
    /// The catalog vendor id, when a vendor preset was previewed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub vendor: Option<String>,
    /// The protocol the Space would speak.
    pub protocol: ProviderProtocol,
    /// The base address it would call.
    pub base_url: String,
    /// The catalog vendor whose metadata its Models inherit.
    pub metadata_vendor: Option<String>,
    /// How it would learn its Models.
    pub discovery_mode: ProviderDiscoveryMode,
    /// The Models the connection would offer.
    pub models: Vec<PreviewModel>,
    /// The default Model it would name.
    pub default_model: Option<String>,
    /// A `/v1` sibling address that answered when the entered base returned 404.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suggested_base_url: Option<String>,
}

/// The result of one Provider probe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ProviderTestResult {
    /// Whether the probe reached a usable listing.
    pub ok: bool,
    /// What the probe found.
    pub status: ProviderTestStatus,
    /// The HTTP status, when one arrived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub http_status: Option<u16>,
    /// How long the probe took.
    pub latency_ms: u64,
    /// How many Models the endpoint listed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model_count: Option<usize>,
    /// The Model names the endpoint listed, when it named some.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub models: Option<Vec<String>>,
    /// Whether the Model the probe asked for was listed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model_found: Option<bool>,
    /// The `/v1` sibling address the probe suggests adopting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suggested_base_url: Option<String>,
    /// What the probe says in the User's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<String>,
}

/// What one Provider probe found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum ProviderTestStatus {
    /// The listing was usable.
    Ok,
    /// The key was refused.
    AuthFailed,
    /// The base address has no `/v1` sibling the endpoint answers at.
    MissingV1,
    /// The endpoint holds no listing.
    NotFound,
    /// The request did not finish.
    Unreachable,
    /// The endpoint failed.
    ServerError,
    /// The endpoint answers something other than a Model listing.
    UnsupportedListing,
}

impl ProviderTestStatus {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::AuthFailed => "auth_failed",
            Self::MissingV1 => "missing_v1",
            Self::NotFound => "not_found",
            Self::Unreachable => "unreachable",
            Self::ServerError => "server_error",
            Self::UnsupportedListing => "unsupported_listing",
        }
    }
}

/// The Provider a write recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ProviderWriteResult {
    /// The Provider.
    pub provider: Id,
    /// The protocol it speaks.
    pub protocol: ProviderProtocol,
    /// The base address it calls.
    pub base_url: String,
    /// The Models it offers.
    pub models: Vec<RecordedModel>,
    /// The default Model it names.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub default_model: Option<String>,
    /// Who owns and pays for it.
    pub scope: ProviderScope,
    /// The User who owns a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<Id>,
    /// The friendly name it was given, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
}

/// The Provider a key or removal command names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ProviderKeyResult {
    /// The Provider.
    pub provider: Id,
    /// The User who owns a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<Id>,
}

/// The Provider and Models a refresh recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ProviderRefreshResult {
    /// The Provider.
    pub provider: Id,
    /// Its Models now.
    pub models: Vec<RecordedModel>,
    /// Its default Model now.
    pub default_model: Option<Id>,
    /// The User who owns a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<Id>,
    /// Where the refreshed data came from.
    ///
    /// A refresh recorded before the source was part of the answer replays
    /// without it; absent means the source is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub refreshed_from: Option<String>,
}

/// The Provider fields an edit changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ProviderEditResult {
    /// The Provider.
    pub provider: Id,
    /// Its friendly name, when the edit named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    /// Whether it is paused, when the edit named that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub enabled: Option<bool>,
    /// Its base address, when the edit named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_url: Option<String>,
    /// Its protocol, when the edit named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub protocol: Option<ProviderProtocol>,
    /// Its metadata vendor, when the edit named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub metadata_vendor: Option<String>,
    /// The User who owns a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<Id>,
    /// Its Models, when the edit changed them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub models: Option<Vec<RecordedModel>>,
    /// Its default Model, when the edit changed the Model list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub default_model: Option<Option<Id>>,
    /// Who owns and pays for it.
    pub scope: ProviderScope,
}

/// The Models a Model command changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ProviderModelsUpdatedResult {
    /// The Provider.
    pub provider: Id,
    /// Its Models now.
    pub models: Vec<RecordedModel>,
    /// Its default Model now.
    pub default_model: Option<Id>,
    /// The User who owns a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<Id>,
}

/// The Models a bulk enable or pause changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ModelSetEnabledResult {
    /// The Provider.
    pub provider: Id,
    /// Its Models now.
    pub models: Vec<RecordedModel>,
    /// Its default Model now.
    pub default_model: Option<Id>,
    /// The User who owns a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<Id>,
    /// The state the command set.
    pub enabled: bool,
    /// How many Models changed.
    pub updated: u64,
    /// The default Models the command kept enabled.
    pub skipped_default: Vec<Id>,
}

/// What a `model_default` changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum ModelDefaultResult {
    /// A Space Provider's Model became the default.
    Space {
        /// The Provider.
        provider: Id,
        /// Its Models now.
        models: Vec<RecordedModel>,
        /// The default Model.
        default_model: Id,
    },
    /// A Deployment Model became the default.
    Deployment {
        /// The Provider.
        provider: Id,
        /// The default Model.
        default_model: Id,
        /// Who owns and pays for it.
        scope: ProviderScope,
    },
}
