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
    /// The default mapping of every built-in protocol.
    ///
    /// This is the one table a built-in adapter reads: a Bot's level resolves
    /// to the value beside it, and `null` sends no reasoning control.
    #[must_use]
    pub fn defaults(protocol: ProviderProtocol) -> Self {
        let levels = match protocol {
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => vec![
                ThinkingOption {
                    level: ThinkingLevel::Off,
                    api: None,
                },
                ThinkingOption {
                    level: ThinkingLevel::Minimal,
                    api: Some(ThinkingApi::Text("minimal".to_owned())),
                },
                ThinkingOption {
                    level: ThinkingLevel::Low,
                    api: Some(ThinkingApi::Text("low".to_owned())),
                },
                ThinkingOption {
                    level: ThinkingLevel::Medium,
                    api: Some(ThinkingApi::Text("medium".to_owned())),
                },
                ThinkingOption {
                    level: ThinkingLevel::High,
                    api: Some(ThinkingApi::Text("high".to_owned())),
                },
                ThinkingOption {
                    level: ThinkingLevel::Max,
                    api: Some(ThinkingApi::Text("max".to_owned())),
                },
            ],
            ProviderProtocol::AnthropicMessages => vec![
                ThinkingOption {
                    level: ThinkingLevel::Off,
                    api: None,
                },
                ThinkingOption {
                    level: ThinkingLevel::Minimal,
                    api: Some(ThinkingApi::Tokens(1024)),
                },
                ThinkingOption {
                    level: ThinkingLevel::Low,
                    api: Some(ThinkingApi::Tokens(2048)),
                },
                ThinkingOption {
                    level: ThinkingLevel::Medium,
                    api: Some(ThinkingApi::Tokens(4096)),
                },
                ThinkingOption {
                    level: ThinkingLevel::High,
                    api: Some(ThinkingApi::Tokens(8192)),
                },
                ThinkingOption {
                    level: ThinkingLevel::Max,
                    api: Some(ThinkingApi::Tokens(16384)),
                },
            ],
        };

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
