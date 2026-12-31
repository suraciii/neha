use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::Id;

/// The parameters of `provider_add`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProviderAdd {
    /// A friendly name shown beside the endpoint; absent uses the endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The provider protocol spoken.
    pub protocol: ProviderProtocol,
    /// The base address of the provider.
    pub base_url: String,
    /// The API key, which the Space stores encrypted.
    pub api_key: String,
    /// The Models the client declares, with only the fields the Admin states.
    /// It is mutually exclusive with `discover`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declarations: Vec<ModelDeclaration>,
    /// The Model the Space uses by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// The Space's default thinking level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// A catalog vendor, when the Models should come from the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// A catalog vendor whose metadata a custom endpoint's Models inherit.
    ///
    /// The Provider stays custom: its Models come from the endpoint, but each
    /// Model name is looked up in this vendor's catalog entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_vendor: Option<String>,
    /// Ask the Provider for its Models instead of naming them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discover: bool,
    /// The discovered Models to add, by name; empty adds every discovered one.
    ///
    /// Only meaningful with `discover`; a name the endpoint does not offer is
    /// refused rather than silently dropped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_models: Vec<String>,
    /// The discovered Models to keep enabled; empty enables every discovered one.
    ///
    /// Unlike `selected_models`, unselected Models remain recorded as disabled
    /// (`overrides.enabled = Some(false)`) so a later refresh preserves them and
    /// an Admin can enable them in place. Mutually exclusive with `selected_models`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_models: Vec<String>,
    /// Connect this Provider as a Personal Provider owned by the caller.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub personal: bool,
}

/// The parameters of `provider_connect`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProviderConnect {
    /// The catalog vendor id, such as `openai`.
    pub vendor: String,
    /// A friendly name shown beside the vendor; absent uses the vendor's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The API key, which the Space stores encrypted.
    pub api_key: String,
    /// A base address that overrides the preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// A protocol that overrides the preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderProtocol>,
    /// The Space's default thinking level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// Ask the vendor's `/models` endpoint for its live Model list, falling back
    /// to the catalog only when the endpoint does not expose a readable listing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discover: bool,
    /// The Models to keep enabled; empty enables every resolved Model.
    ///
    /// Any other resolved Model is recorded as disabled (`overrides.enabled = Some(false)`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_models: Vec<String>,
    /// The Model the Space uses by default; absent chooses automatically from enabled Models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// Connect this Provider as a Personal Provider owned by the caller.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub personal: bool,
}

/// The parameters of `provider_edit`.
///
/// Every absent field stays as it was. An empty name or metadata vendor
/// clears it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProviderEdit {
    /// The Provider to change.
    pub provider: Id,
    /// A friendly name; empty clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether the Provider is enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The base address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// The protocol it speaks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderProtocol>,
    /// A catalog vendor whose metadata its Models inherit; empty clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_vendor: Option<String>,
    /// A replacement API key; absent keeps the saved one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Models to add to a custom Provider, keeping every Model it already has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_models: Vec<ModelDeclaration>,
    /// Model names to remove from a custom Provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_models: Vec<String>,
}

/// The parameters of `provider_preview`.
///
/// The command resolves what a connection would write and stores nothing, not
/// even the API key. A discovery preview uses the key for the one `/models`
/// request only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProviderPreview {
    /// A catalog vendor preset to preview; optional overrides still apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// The endpoint's base address; optional when `vendor` names a preset.
    #[serde(default)]
    pub base_url: String,
    /// The protocol the endpoint speaks; optional when `vendor` names a preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderProtocol>,
    /// The API key, used only when `discover` asks the endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// A catalog vendor whose metadata the Models inherit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_vendor: Option<String>,
    /// The Models the Admin names, when discovery is not asked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelDeclaration>,
    /// Ask the endpoint for its Model list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discover: bool,
}

/// The parameters of `provider_test`.
///
/// The command probes one saved Provider, named by `provider`, or an unsaved
/// draft named by `base_url` (or a catalog `vendor`). It stores nothing and
/// reads only the one `/models` answer, so a failed probe never clears a key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct ProviderTest {
    /// The saved Provider to test; absent tests the draft fields below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Id>,
    /// A catalog vendor whose preset address and protocol the draft uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// The draft endpoint; absent uses the vendor's preset or the saved Provider's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// The draft protocol; absent uses the saved one or the vendor's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderProtocol>,
    /// The draft key; a saved Provider reads its sealed key unless this states
    /// a replacement.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub api_key: String,
    /// A Model name to look for in the listing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// The parameters of `model_set`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ModelSet {
    /// The Model to change.
    pub model: Id,
    /// The fields the Admin states. An absent field keeps inheriting.
    pub overrides: ModelOverrides,
}

/// The parameters of `catalog_search`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct CatalogSearch {
    /// Free-text search query over Model ids, display names, and vendors.
    #[serde(default)]
    pub query: String,
    /// The protocol to resolve thinking levels for.
    pub protocol: ProviderProtocol,
    /// Maximum number of matches to return (server-capped).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
}

/// The parameters of `model_set_enabled`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct ModelSetEnabled {
    /// The Provider whose Models change.
    pub provider: Id,
    /// The Models to enable or disable.
    pub models: Vec<Id>,
    /// Whether they become enabled or disabled.
    pub enabled: bool,
}

/// How a Space, User, or Deployment chooses its web search supply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum WebSearchMode {
    /// Smart zero-configuration: free native search first, then the cheapest
    /// usable backend, otherwise the current Model's native search.
    #[default]
    Auto,
    /// Prefer the current Model's built-in search whenever it supports one.
    PreferNative,
    /// Turn off the built-in `web_search` and `web_fetch` tools.
    Off,
}

/// Which dedicated search backend a configuration names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum WebSearchProviderKind {
    /// No dedicated backend: reuse a same-scope DeepSeek Provider or the
    /// Deployment's hosted search.
    #[default]
    Auto,
    /// The DeepSeek standalone search API.
    #[serde(rename = "deepseek")]
    DeepSeek,
    /// Tavily search and extract.
    #[serde(rename = "tavily")]
    Tavily,
    /// Brave Search.
    #[serde(rename = "brave")]
    Brave,
    /// A self-hosted SearXNG instance.
    #[serde(rename = "searxng")]
    Searxng,
}

impl WebSearchProviderKind {
    /// Returns the human-readable display name of this web search backend.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic",
            Self::DeepSeek => "DeepSeek Search",
            Self::Tavily => "Tavily",
            Self::Brave => "Brave Search",
            Self::Searxng => "SearXNG",
        }
    }
}

/// The web search configuration a Space, User, or Deployment stores.
///
/// The API key is never part of this value: it lives sealed in
/// `space_secrets` (Space/Personal) or the Deployment's internal config, and
/// [`WebSearchConfigView::has_api_key`] is derived when read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct StoredWebSearchConfig {
    /// How this scope chooses its web search supply.
    #[serde(default)]
    pub mode: WebSearchMode,
    /// The dedicated backend this scope names, or `Auto`.
    #[serde(default)]
    pub provider: WebSearchProviderKind,
    /// The SearXNG base URL; only SearXNG uses one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_url: Option<String>,
    /// The Deployment's per-call price for hosted standalone search, in
    /// micro-USD per 1,000 successful calls; `Some(0)` means free. Only a
    /// Deployment sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub price_per_1k_micro_usd: Option<u64>,
}

impl StoredWebSearchConfig {
    /// Checks the fields that are valid only for one backend or scope.
    ///
    /// `deployment` is `true` for a Deployment-level configuration, which is
    /// the only scope allowed to publish a per-call price.
    ///
    /// # Errors
    ///
    /// Returns the user-facing reason the configuration is refused.
    pub fn validate(&self, deployment: bool) -> Result<(), String> {
        if !deployment && self.price_per_1k_micro_usd.is_some() {
            return Err(
                "only a Deployment Operator sets the price of a hosted web search backend"
                    .to_owned(),
            );
        }
        match self.provider {
            WebSearchProviderKind::Searxng => {
                let Some(base_url) = self.base_url.as_deref() else {
                    return Err("a SearXNG backend needs its base URL".to_owned());
                };
                if !is_plain_http_url(base_url) {
                    return Err(
                        "the SearXNG base URL must be an http or https URL without credentials"
                            .to_owned(),
                    );
                }
            }
            _ if self.base_url.is_some() => {
                return Err("only a SearXNG backend uses a base URL".to_owned());
            }
            _ => {}
        }
        Ok(())
    }

    /// Returns whether this configuration names a dedicated search backend.
    #[must_use]
    pub const fn names_provider(&self) -> bool {
        !matches!(self.provider, WebSearchProviderKind::Auto)
    }
}

/// Checks that a URL is a plain http(s) base address with no embedded
/// credentials and no fragment or query.
fn is_plain_http_url(value: &str) -> bool {
    let Ok(url) = url::Url::parse(value.trim()) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

/// The web search configuration a client reads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct WebSearchConfigView {
    /// How this scope chooses its web search supply.
    pub mode: WebSearchMode,
    /// The dedicated backend this scope names, or `Auto`.
    pub provider: WebSearchProviderKind,
    /// The SearXNG base URL, when one is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_url: Option<String>,
    /// Whether a Search API key is stored for this scope. Derived on every
    /// read, so an export or copy can never carry a stale flag.
    #[serde(default)]
    pub has_api_key: bool,
    /// Whether this scope stores its own sealed Search API key (not one reused
    /// from a DeepSeek Model Provider).
    #[serde(default)]
    pub has_dedicated_key: bool,
    /// The Deployment's per-call hosted search price, when one is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub price_per_1k_micro_usd: Option<u64>,
}

impl WebSearchConfigView {
    /// Builds a view from a stored configuration and its key presence.
    #[must_use]
    pub fn from_stored(config: &StoredWebSearchConfig, has_api_key: bool) -> Self {
        Self {
            mode: config.mode,
            provider: config.provider,
            base_url: config.base_url.clone(),
            has_api_key,
            has_dedicated_key: false,
            price_per_1k_micro_usd: config.price_per_1k_micro_usd,
        }
    }

    /// Sets whether this scope stores its own sealed Search API key.
    #[must_use]
    pub const fn with_dedicated_key(mut self, has_dedicated_key: bool) -> Self {
        self.has_dedicated_key = has_dedicated_key;
        self
    }

    /// Returns the default view: automatic mode with no dedicated backend or key.
    #[must_use]
    pub fn automatic() -> Self {
        Self::from_stored(&StoredWebSearchConfig::default(), false)
    }
}

/// The result of testing one scope's saved web search configuration.
///
/// A test is diagnostic: it runs one live search with the saved backend and
/// key, records no Usage row, and never debits a hosted Deployment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct WebSearchTestResult {
    /// Whether the test search succeeded.
    pub ok: bool,
    /// The backend the test exercised; for a resolved Automatic supply, the
    /// backend Automatic selected.
    pub provider: WebSearchProviderKind,
    /// The human-readable backend name, such as `"SearXNG"`.
    pub provider_name: String,
    /// How many results the test search returned; an empty successful search
    /// reports `0`.
    pub result_count: usize,
    /// A safe, user-facing reason the test failed, when it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// The web search configuration a client reads and edits from Settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct WebSearchSettingsView {
    /// The Space's stored configuration.
    pub space: WebSearchConfigView,
    /// The caller's personal configuration, when the Space allows Personal Providers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub personal: Option<WebSearchConfigView>,
    /// The Deployment's hosted search configuration, when published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deployment: Option<WebSearchConfigView>,
    /// The configuration a Run in the caller's own container uses.
    pub effective: WebSearchConfigView,
    /// Whether the caller may change the Space configuration.
    pub can_edit_space: bool,
    /// Whether the caller may change a personal configuration.
    pub can_edit_personal: bool,
    /// Whether the caller can configure any search source here: an Admin, or
    /// a caller whose own container allows Personal Providers.
    pub can_configure: bool,
}

/// A provider protocol the Space can speak.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum ProviderProtocol {
    /// OpenAI Chat Completions.
    ChatCompletions,
    /// OpenAI Responses.
    #[serde(rename = "openai_responses")]
    OpenAiResponses,
    /// Anthropic Messages.
    #[serde(rename = "anthropic_messages")]
    AnthropicMessages,
}

impl ProviderProtocol {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat_completions",
            Self::OpenAiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
        }
    }

    /// Whether the protocol serves the OpenAI-compatible speech endpoints
    /// (`/audio/transcriptions` and `/audio/speech`).
    ///
    /// This is the single authority the Model client's speech calls, the voice
    /// routes, and the catalog's speech capability all read, so a Provider the
    /// catalog advertises for dictation is one the voice routes can actually
    /// call.
    #[must_use]
    pub const fn serves_speech(self) -> bool {
        matches!(self, Self::ChatCompletions | Self::OpenAiResponses)
    }
}

/// How much thought a Model should give a reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum ThinkingLevel {
    /// The Bot asks for no reasoning control; the Provider decides.
    Off,
    /// Fastest and cheapest.
    Minimal,
    /// A little more thought.
    Low,
    /// The usual balance.
    Medium,
    /// More thought, more time, more cost.
    High,
    /// The most thought the Model offers.
    Max,
}

impl ThinkingLevel {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
        }
    }
}

impl ThinkingLevel {
    /// Every level, cheapest first.
    pub const ALL: [Self; 6] = [
        Self::Off,
        Self::Minimal,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Max,
    ];
}

/// The value one thinking level sends to the Provider API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(untagged)]
pub enum ThinkingApi {
    /// A textual reasoning-effort value, such as `xhigh`.
    Text(String),
    /// An extended-thinking budget in tokens, for Anthropic Messages.
    Tokens(u32),
}

impl ThinkingApi {
    /// Reports whether `protocol` can send this wire value.
    #[must_use]
    pub fn is_compatible_with(&self, protocol: ProviderProtocol) -> bool {
        match self {
            Self::Text(value) => {
                !value.trim().is_empty()
                    && matches!(
                        protocol,
                        ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses
                    )
            }
            Self::Tokens(tokens) => {
                *tokens >= 1024 && protocol == ProviderProtocol::AnthropicMessages
            }
        }
    }
}

/// One thinking level a Model offers and the value its Provider API receives.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ThinkingOption {
    /// The level the Bot may choose.
    pub level: ThinkingLevel,
    /// The value the Provider API receives for it.
    ///
    /// `null` sends no reasoning control at all.
    #[serde(default)]
    pub api: Option<ThinkingApi>,
}

/// The thinking levels a Model offers, each with the value it sends.
///
/// A level that is absent from the list is one the Model does not accept. The
/// list always serializes its `api` field, so an accepted level with a `null`
/// value reads differently from a missing level.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct Thinking {
    /// One entry per thinking level the Model accepts.
    pub levels: Vec<ThinkingOption>,
}

impl Thinking {
    /// The default wire value a built-in protocol sends for one thinking level.
    ///
    /// `Off` always carries `None` (no reasoning control).
    #[must_use]
    pub fn default_api(level: ThinkingLevel, protocol: ProviderProtocol) -> Option<ThinkingApi> {
        match (level, protocol) {
            (ThinkingLevel::Off, _) => None,
            (
                ThinkingLevel::Minimal,
                ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses,
            ) => Some(ThinkingApi::Text("minimal".to_owned())),
            (
                ThinkingLevel::Low,
                ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses,
            ) => Some(ThinkingApi::Text("low".to_owned())),
            (
                ThinkingLevel::Medium,
                ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses,
            ) => Some(ThinkingApi::Text("medium".to_owned())),
            (
                ThinkingLevel::High,
                ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses,
            ) => Some(ThinkingApi::Text("high".to_owned())),
            (
                ThinkingLevel::Max,
                ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses,
            ) => Some(ThinkingApi::Text("max".to_owned())),
            (ThinkingLevel::Minimal, ProviderProtocol::AnthropicMessages) => {
                Some(ThinkingApi::Tokens(1024))
            }
            (ThinkingLevel::Low, ProviderProtocol::AnthropicMessages) => {
                Some(ThinkingApi::Tokens(2048))
            }
            (ThinkingLevel::Medium, ProviderProtocol::AnthropicMessages) => {
                Some(ThinkingApi::Tokens(4096))
            }
            (ThinkingLevel::High, ProviderProtocol::AnthropicMessages) => {
                Some(ThinkingApi::Tokens(8192))
            }
            (ThinkingLevel::Max, ProviderProtocol::AnthropicMessages) => {
                Some(ThinkingApi::Tokens(16384))
            }
        }
    }

    /// The default mapping of every built-in protocol.
    ///
    /// This is the one table a built-in adapter reads: a Bot's level resolves
    /// to the value beside it, and `null` sends no reasoning control.
    #[must_use]
    pub fn defaults(protocol: ProviderProtocol) -> Self {
        let levels = ThinkingLevel::ALL
            .iter()
            .copied()
            .map(|level| ThinkingOption {
                level,
                api: Self::default_api(level, protocol),
            })
            .collect();

        Self { levels }
    }

    /// Reports whether every entry in this mapping can be sent on `protocol`.
    ///
    /// `None` and blank/whitespace `Text` values normalize to "send nothing"
    /// and are compatible with every protocol (including on `Off`).
    #[must_use]
    pub fn is_compatible_with(&self, protocol: ProviderProtocol) -> bool {
        self.levels.iter().all(|option| match &option.api {
            None => true,
            Some(ThinkingApi::Text(value)) if value.trim().is_empty() => true,
            Some(api) => option.level != ThinkingLevel::Off && api.is_compatible_with(protocol),
        })
    }

    /// Adapts this mapping to speak `protocol`.
    ///
    /// Keeps the exact set of offered thinking levels (sorted cheapest-first)
    /// as well as any entry that is already valid for `protocol` (including
    /// `None` and blank text, which normalize to `None` / no reasoning
    /// control). Replaces any value belonging to another protocol with
    /// `protocol`'s default value for that level.
    #[must_use]
    pub fn adapt_to_protocol(&self, protocol: ProviderProtocol) -> Self {
        let mut levels: Vec<ThinkingOption> = self
            .levels
            .iter()
            .map(|option| {
                let api = match &option.api {
                    None => None,
                    Some(ThinkingApi::Text(value)) if value.trim().is_empty() => None,
                    Some(_) if option.level == ThinkingLevel::Off => None,
                    Some(ThinkingApi::Text(value))
                        if ThinkingApi::Text(value.clone()).is_compatible_with(protocol) =>
                    {
                        Some(ThinkingApi::Text(value.trim().to_owned()))
                    }
                    Some(api) if api.is_compatible_with(protocol) => Some(api.clone()),
                    Some(_) => Self::default_api(option.level, protocol),
                };
                ThinkingOption {
                    level: option.level,
                    api,
                }
            })
            .collect();
        levels.sort_by_key(|option| option.level);

        Self { levels }
    }

    /// Returns the mapping restricted to the levels named, in this order.
    ///
    /// A level this mapping does not offer is dropped; a duplicated level
    /// appears once.
    #[must_use]
    pub fn restrict(&self, levels: &[ThinkingLevel]) -> Self {
        Self {
            levels: self
                .levels
                .iter()
                .filter(|option| levels.contains(&option.level))
                .cloned()
                .collect(),
        }
    }

    /// Returns the entry this mapping holds for a level.
    #[must_use]
    pub fn option(&self, level: ThinkingLevel) -> Option<&ThinkingOption> {
        self.levels.iter().find(|option| option.level == level)
    }

    /// Returns the value the Provider API receives for a level.
    ///
    /// The outer `None` means this mapping does not offer the level. The inner
    /// `None` means it offers the level and sends no reasoning control.
    #[must_use]
    pub fn api_for(&self, level: ThinkingLevel) -> Option<Option<&ThinkingApi>> {
        self.option(level).map(|option| option.api.as_ref())
    }

    /// Returns the levels this mapping offers, cheapest first.
    ///
    /// The levels a Bot may choose are exactly these: a level the mapping does
    /// not offer is one the Model does not accept.
    #[must_use]
    pub fn levels(&self) -> Vec<ThinkingLevel> {
        let mut levels: Vec<ThinkingLevel> =
            self.levels.iter().map(|option| option.level).collect();
        levels.sort_unstable();
        levels.dedup();
        levels
    }

    /// Returns whether the mapping offers a level.
    #[must_use]
    pub fn accepts(&self, level: ThinkingLevel) -> bool {
        self.option(level).is_some()
    }

    /// Returns whether the mapping makes the Model a thinking Model.
    #[must_use]
    pub fn is_thinking(&self) -> bool {
        self.levels
            .iter()
            .any(|option| option.level != ThinkingLevel::Off)
    }
}

/// The cheapest reasoning control Auto review sends for one Model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewThinking {
    /// The textual effort to send on an OpenAI protocol, including `"none"`
    /// only when the Model explicitly declares that effort; `None` sends no
    /// reasoning control.
    pub effort: Option<String>,
    /// The stable level label for diagnostics.
    pub label: &'static str,
    /// Whether the Model cannot turn thinking off, so its reply budget must
    /// also cover reasoning tokens.
    pub thinking_required: bool,
}

/// What the catalog knows about a Model's effort values for review.
///
/// This is internal review metadata, not part of the wire `Thinking` mapping:
/// a catalog entry with `reasoning: true` may declare `"none"` explicitly,
/// declare only other effort levels, or declare no effort values at all (and
/// fall back to protocol defaults that cannot be assumed accepted).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReviewEffortSupport {
    /// The catalog explicitly lists `"none"` as an accepted effort.
    ExplicitNone,
    /// The catalog or a custom mapping names concrete effort levels without
    /// explicitly declaring `"none"`.
    #[default]
    Declared,
    /// The Model is reasoning but declares no effort values, so no textual
    /// effort can be assumed accepted.
    Unspecified,
}

/// Resolves the cheapest reasoning control an Auto review call sends.
///
/// Anthropic Messages turns thinking off by sending no parameter. On the
/// OpenAI protocols:
///
/// - a non-reasoning Model (`thinking: None`) sends no reasoning control and
///   keeps the ordinary reply budget;
/// - a Model whose catalog entry explicitly declares `"none"` receives that
///   explicit effort when its mapping also offers `Off`;
/// - a reasoning Model with declared effort levels but no `"none"` receives
///   the cheapest non-`Off` level its mapping offers, with a reply budget
///   that also covers reasoning tokens;
/// - a reasoning Model that declares no effort values receives no reasoning
///   control (omitting the field avoids an unsupported-value error) and a
///   reply budget that covers reasoning tokens.
#[must_use]
pub fn review_thinking(
    protocol: ProviderProtocol,
    thinking: Option<&Thinking>,
    support: ReviewEffortSupport,
) -> ReviewThinking {
    if protocol == ProviderProtocol::AnthropicMessages {
        return ReviewThinking {
            effort: None,
            label: "off",
            thinking_required: false,
        };
    }
    let Some(thinking) = thinking else {
        return ReviewThinking {
            effort: None,
            label: "none",
            thinking_required: false,
        };
    };
    if support == ReviewEffortSupport::ExplicitNone && thinking.option(ThinkingLevel::Off).is_some()
    {
        return ReviewThinking {
            effort: Some("none".to_owned()),
            label: "none",
            thinking_required: false,
        };
    }
    if support == ReviewEffortSupport::Unspecified {
        return ReviewThinking {
            effort: None,
            label: "none",
            thinking_required: true,
        };
    }
    let lowest = [
        ThinkingLevel::Minimal,
        ThinkingLevel::Low,
        ThinkingLevel::Medium,
        ThinkingLevel::High,
        ThinkingLevel::Max,
    ]
    .into_iter()
    .find_map(|level| thinking.option(level).map(|option| (level, option)));
    match lowest {
        Some((level, option)) => {
            let effort = match &option.api {
                Some(ThinkingApi::Text(value)) if !value.trim().is_empty() => {
                    Some(value.trim().to_owned())
                }
                _ => None,
            };
            ReviewThinking {
                effort,
                label: level.as_str(),
                thinking_required: true,
            }
        }
        None => ReviewThinking {
            effort: None,
            label: "none",
            thinking_required: true,
        },
    }
}

/// One Model's sparse override of the values it otherwise inherits.
///
/// An absent field inherits the catalog, the endpoint's discovery answer, or
/// the conservative default, in that order. An explicit value is the Admin's
/// decision and survives a Provider refresh.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ModelOverrides {
    /// The context window in tokens, when the Admin states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_limit: Option<u32>,
    /// The largest reply in tokens, when the Admin states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u32>,
    /// Whether the Model reads images, when the Admin states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reads_images: Option<bool>,
    /// Whether the Model calls tools, when the Admin states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
    /// The Model's thinking levels, when the Admin states them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingOverride>,
    /// The Model's per-million-token pricing override in micro-USD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<crate::usage::ModelPricing>,
    /// The speech role the Admin states, when the Model serves voice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech: Option<crate::model::SpeechRole>,
    /// Whether the Model is offered to readers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

impl ModelOverrides {
    /// Returns whether the Admin stated no resolved field, ignoring the pause
    /// switch the row owns.
    #[must_use]
    pub fn is_empty_except_enabled(&self) -> bool {
        self.context_limit.is_none()
            && self.max_output.is_none()
            && self.reads_images.is_none()
            && self.tools.is_none()
            && self.thinking.is_none()
            && self.pricing.is_none()
            && self.speech.is_none()
    }

    /// Returns whether the Admin stated no field.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.context_limit.is_none()
            && self.max_output.is_none()
            && self.reads_images.is_none()
            && self.tools.is_none()
            && self.thinking.is_none()
            && self.pricing.is_none()
            && self.speech.is_none()
            && self.enabled.is_none()
    }
}

/// Where each resolved Model field came from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ModelFieldSources {
    /// `custom`, `catalog`, `discovered`, `fallback`, or `legacy`.
    pub context_limit: String,
    /// See `context_limit`.
    pub max_output: String,
    /// See `context_limit`.
    pub reads_images: String,
    /// See `context_limit`.
    pub tools: String,
    /// See `context_limit`.
    pub thinking: String,
    /// `custom`, `catalog`, or `unpriced`, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pricing: Option<String>,
    /// The resolved speech role and where it came from: `custom`, `catalog`,
    /// `discovered`, `name`, or `legacy`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub speech: Option<SpeechFieldSource>,
}

/// The resolved speech role a Model serves and the layer that supplied it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SpeechFieldSource {
    /// The resolved role under the Provider's protocol, when the Model serves voice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<crate::model::SpeechRole>,
    /// `custom`, `catalog`, `discovered`, `name`, or `legacy`.
    pub source: String,
}

/// What an Admin states about a Model's thinking levels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ThinkingOverride {
    /// The Model does not think.
    Disabled,
    /// The complete mapping the Provider API receives for each level.
    Mapping(Thinking),
}

/// The fields one Model reset may clear.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum ModelOverrideField {
    /// The context window.
    ContextLimit,
    /// The largest reply.
    MaxOutput,
    /// Whether the Model reads images.
    ReadsImages,
    /// Whether the Model calls tools.
    Tools,
    /// The thinking levels.
    Thinking,
    /// The per-million-token pricing.
    Pricing,
    /// The speech role.
    Speech,
    /// Whether the Model is offered to readers.
    Enabled,
}

/// Where the values of one Model came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelSource {
    /// The catalog entry the Model was resolved from.
    Catalog {
        /// The catalog vendor.
        vendor: String,
        /// The catalog Model id.
        model: String,
    },
    /// The endpoint's `/models` answer.
    Discovered,
    /// The conservative values of a Model no metadata names.
    Fallback,
    /// A record written before sources existed. Its values stay custom until
    /// an Admin resets a field.
    Legacy,
}

impl ModelSource {
    /// Returns the wire name of the source kind.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Catalog { .. } => "catalog",
            Self::Discovered => "discovered",
            Self::Fallback => "fallback",
            Self::Legacy => "legacy",
        }
    }
}

/// How a Provider learns its Model list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum ProviderDiscoveryMode {
    /// The catalog vendor's Models.
    Catalog,
    /// The endpoint's `/models` answer.
    Discover,
    /// The Models the Admin named.
    Named,
}

impl ProviderDiscoveryMode {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Discover => "discover",
            Self::Named => "named",
        }
    }
}

/// One Model a new client declares when it connects a Provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct ModelDeclaration {
    /// The model name the Provider expects.
    pub name: String,
    /// The fields the Admin states; the rest inherit.
    #[serde(default, skip_serializing_if = "ModelOverrides::is_empty")]
    pub overrides: ModelOverrides,
}

/// One thinking level an Admin sets for a manual Model.
///
/// The API value stays a string on the wire, so a client needs no knowledge of
/// the Provider's protocol: the Space reads it as a textual effort value on an
/// OpenAI protocol and as a token budget on Anthropic Messages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct ThinkingLevelInput {
    /// The level the Bot may choose.
    pub level: ThinkingLevel,
    /// The value the Provider API receives; empty sends no reasoning control.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
}
