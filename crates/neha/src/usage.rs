//! Normalized Model usage, pricing, cost calculation, and quota vocabulary.
//!
//! Every Provider reports usage differently. The Space normalizes token counts
//! into five measurements and calculates costs in integer micro-USD so ledgers,
//! member quotas, and Deployment credit balances share one authoritative rule.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::Id;

/// Micro-USD in one US dollar (`$1.00 = 1_000_000`).
pub const MICRO_USD_PER_USD: u64 = 1_000_000;

/// Sub-units (milli-credits) in one currency-free Credit (`1 Credit = 1_000`).
///
/// Stored usage and balance integers are milli-credits (`1_000 = 1 Credit`).
/// Built-in USD Catalog prices map into Credits using the Deployment's
/// `catalog_credits_per_usd` scale (default `1_000`, so `1_000_000 = 1,000 Credits`).
pub const MILLI_CREDITS_PER_CREDIT: u64 = 1_000;

/// Default Credits per `$1` of built-in USD Catalog reference price when a
/// Deployment has not configured a custom Catalog Credit scale.
pub const DEFAULT_CATALOG_CREDITS_PER_USD: u64 = 1_000;

/// Minimum allowed Credits per `$1` of built-in USD Catalog reference price.
pub const MIN_CATALOG_CREDITS_PER_USD: u64 = 1;

/// Maximum allowed Credits per `$1` of built-in USD Catalog reference price.
pub const MAX_CATALOG_CREDITS_PER_USD: u64 = 100_000;

/// DeepSeek's standalone web search price in micro-USD per 1,000 successful
/// calls. A Deployment that reuses an official DeepSeek Provider key for
/// standalone search bills this rate and uses it for hosted-search admission.
pub const DEEPSEEK_SEARCH_PRICE_PER_1K_MICRO_USD: u64 = 750_000;

/// Token threshold above which `context_over_200k` tier pricing applies.
pub const LONG_CONTEXT_THRESHOLD_TOKENS: u64 = 200_000;

/// Who owns and pays for a Provider's Models.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(rename_all = "snake_case")]
pub enum ProviderScope {
    /// Configured by one User inside a Space for their own private Bots.
    Personal,
    /// Configured by a Space Owner or Admin for every Member of the Space.
    #[default]
    Space,
    /// Configured by the Deployment Operator on the Control Plane and metered
    /// to Spaces through a dollar credit balance.
    Deployment,
}

impl ProviderScope {
    /// Stable lowercase wire/database name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Space => "space",
            Self::Deployment => "deployment",
        }
    }

    /// Parses a stored scope string.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "personal" => Some(Self::Personal),
            "space" => Some(Self::Space),
            "deployment" => Some(Self::Deployment),
            _ => None,
        }
    }
}

/// How the cost of a recorded Model call was determined.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(rename_all = "snake_case")]
pub enum PricingStatus {
    /// Calculated from the resolved Model rate table (including explicit `$0`).
    Priced,
    /// Reported natively by a Personal or Space upstream Provider/gateway.
    Reported,
    /// No pricing was configured or present in the Catalog; cost is zero.
    Unpriced,
}

impl PricingStatus {
    /// Stable lowercase wire/database name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Priced => "priced",
            Self::Reported => "reported",
            Self::Unpriced => "unpriced",
        }
    }

    /// Parses a stored pricing status string.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "priced" => Some(Self::Priced),
            "reported" => Some(Self::Reported),
            "unpriced" => Some(Self::Unpriced),
            _ => None,
        }
    }
}

/// What kind of Model call produced a usage ledger entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(rename_all = "snake_case")]
pub enum UsageCallKind {
    /// A direct 1:1 Chat Run.
    Chat,
    /// A Group conversation Run (including Handoffs).
    Group,
    /// A scheduled or Watcher Automation Run.
    Automation,
    /// A Board Task Run.
    BoardTask,
    /// A delegated Subagent Run or Subagent delivery.
    Subagent,
    /// A silent compaction note-flush or summary call.
    Compaction,
    /// An Auto review call that judges one pending action.
    Review,
    /// A speech-to-text transcription call.
    Transcribe,
    /// A text-to-speech synthesis call that reads a reply aloud.
    Speech,
    /// A standalone web search or page read the Space billed per request.
    WebSearch,
}

/// Which usage families a summary or trend includes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(rename_all = "snake_case")]
pub enum UsageKindFilter {
    /// Model and Hosted Compute usage together.
    #[default]
    All,
    /// Model usage only.
    Model,
    /// Hosted Compute usage only.
    Compute,
}

impl UsageKindFilter {
    /// Stable lowercase wire/database name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Model => "model",
            Self::Compute => "compute",
        }
    }

    /// Parses a stored filter string.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "all" => Some(Self::All),
            "model" => Some(Self::Model),
            "compute" => Some(Self::Compute),
            _ => None,
        }
    }

    /// Whether Model usage counts under this filter.
    #[must_use]
    pub const fn includes_model(self) -> bool {
        matches!(self, Self::All | Self::Model)
    }

    /// Whether Hosted Compute usage counts under this filter.
    #[must_use]
    pub const fn includes_compute(self) -> bool {
        matches!(self, Self::All | Self::Compute)
    }

    /// Whether this filter is the default "all families" view.
    #[must_use]
    pub const fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }
}

/// The effective Hosted Compute billing policy for one Space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct ComputePolicy {
    /// Hourly computed rate in integer micro-USD; `0` is explicit Free.
    pub rate_micro_usd_per_hour: u64,
    /// Whether the Operator paused Hosted Compute deployment-wide.
    pub paused: bool,
}

impl ComputePolicy {
    /// Explicit Free (`$0/hr`) policy.
    #[must_use]
    pub const fn free() -> Self {
        Self {
            rate_micro_usd_per_hour: 0,
            paused: false,
        }
    }
}

/// One Computer's Hosted Compute usage over a query window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct ComputerUsageRow {
    /// Computer identifier, when it still exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer_id: Option<Id>,
    /// Current Computer name, or the name snapshotted with the session.
    pub computer_name: String,
    /// Whether the Computer is its owner's Default Computer.
    pub is_default: bool,
    /// Whether the Computer no longer exists in the Space.
    pub deleted: bool,
    /// Distinct billed sessions.
    pub sessions: u64,
    /// Billed running seconds.
    pub seconds: u64,
    /// Recorded cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Owner of the Computer, when the Computer still exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner_user_id: Option<Id>,
    /// Display name of the Computer's owner, when the owner still exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner_name: Option<String>,
}

/// Computes the cost of a Hosted Compute duration at an hourly rate.
///
/// The result is half-up rounded to the micro-USD. Billing a session once per
/// slice with this total and subtracting the previous total keeps a segment's
/// charge free of rounding drift.
#[must_use]
pub fn calculate_compute_cost_micro_usd(seconds: u64, rate_micro_usd_per_hour: u64) -> u64 {
    if seconds == 0 || rate_micro_usd_per_hour == 0 {
        return 0;
    }
    let numerator = u128::from(seconds).saturating_mul(u128::from(rate_micro_usd_per_hour));
    u64::try_from(numerator.saturating_add(1800) / 3600).unwrap_or(u64::MAX)
}

impl UsageCallKind {
    /// Stable lowercase wire/database name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Group => "group",
            Self::Automation => "automation",
            Self::BoardTask => "board_task",
            Self::Subagent => "subagent",
            Self::Compaction => "compaction",
            Self::Review => "review",
            Self::Transcribe => "transcribe",
            Self::Speech => "speech",
            Self::WebSearch => "web_search",
        }
    }

    /// Parses a stored call-kind string.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "chat" => Some(Self::Chat),
            "group" => Some(Self::Group),
            "automation" => Some(Self::Automation),
            "board_task" => Some(Self::BoardTask),
            "subagent" => Some(Self::Subagent),
            "compaction" => Some(Self::Compaction),
            "review" => Some(Self::Review),
            "transcribe" => Some(Self::Transcribe),
            "speech" => Some(Self::Speech),
            "web_search" => Some(Self::WebSearch),
            _ => None,
        }
    }
}

/// Per-million-token rates in micro-USD applied above the long-context threshold.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct TierPricing {
    /// Uncached input rate in micro-USD per 1,000,000 tokens.
    pub input: u64,
    /// Output rate in micro-USD per 1,000,000 tokens.
    pub output: u64,
    /// Cache-read input rate in micro-USD per 1,000,000 tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cache_read: Option<u64>,
    /// Cache-write input rate in micro-USD per 1,000,000 tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cache_write: Option<u64>,
}

/// Token counts reported by a native realtime dialog Provider for one
/// response.
///
/// The detailed text/audio split is retained because realtime Providers price
/// text and audio tokens differently; [`Self::to_usage`] folds it into the
/// shared [`Usage`] vocabulary for ledger rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct RealtimeUsage {
    /// Total input tokens, including cached input, text, audio and image.
    #[serde(default)]
    pub input_tokens: u64,
    /// Total output tokens, including both text and audio.
    #[serde(default)]
    pub output_tokens: u64,
    /// Input text tokens.
    #[serde(default)]
    pub input_text_tokens: u64,
    /// Input audio tokens.
    #[serde(default)]
    pub input_audio_tokens: u64,
    /// Input image tokens (screenshots sent with the conversation).
    ///
    /// Like text and audio input, these are included in total
    /// [`Self::input_tokens`]; cached image tokens are included in
    /// [`Self::cached_input_tokens`] and
    /// [`Self::cached_image_input_tokens`].
    #[serde(default)]
    pub image_input_tokens: u64,
    /// Output text tokens.
    #[serde(default)]
    pub output_text_tokens: u64,
    /// Output audio tokens.
    #[serde(default)]
    pub output_audio_tokens: u64,
    /// Total cached input tokens.
    ///
    /// A Provider may report only this total or also break it down into
    /// [`Self::cached_text_input_tokens`],
    /// [`Self::cached_audio_input_tokens`], and
    /// [`Self::cached_image_input_tokens`]. Pricing never attributes an
    /// audio or total-only cached count to fresh image tokens.
    #[serde(default)]
    pub cached_input_tokens: u64,
    /// Cached input text tokens, when the Provider reports the breakdown.
    #[serde(default)]
    pub cached_text_input_tokens: u64,
    /// Cached input audio tokens, when the Provider reports the breakdown.
    ///
    /// Audio has no separate cached rate here, so these tokens still bill at
    /// the audio input rate; the count is retained for modality-isolated
    /// accounting.
    #[serde(default)]
    pub cached_audio_input_tokens: u64,
    /// Cached input image tokens, when the Provider reports the breakdown.
    #[serde(default)]
    pub cached_image_input_tokens: u64,
}

impl RealtimeUsage {
    /// Folds the detailed realtime counters into the shared [`Usage`] shape.
    ///
    /// Cached input (including cached image input) is reported in `cache_read`
    /// and the remainder (including uncached image input) in `uncached_input`,
    /// so total input stays [`Self::input_tokens`]. Output and reasoning stay
    /// zero here because realtime tokens are priced by [`RealtimePricing`].
    #[must_use]
    pub fn to_usage(self) -> Usage {
        let declared_cached = self.cached_input_tokens.max(
            self.cached_text_input_tokens
                .saturating_add(self.cached_audio_input_tokens)
                .saturating_add(self.cached_image_input_tokens),
        );
        let cache_read = declared_cached.min(self.input_tokens);
        Usage {
            uncached_input: self.input_tokens.saturating_sub(cache_read),
            cache_read,
            cache_write: 0,
            output: self.output_tokens,
            reasoning: 0,
            web_search_requests: 0,
        }
    }
}

impl From<RealtimeUsage> for Usage {
    fn from(usage: RealtimeUsage) -> Self {
        usage.to_usage()
    }
}

/// Per-million-token pricing for a native realtime dialog Model.
///
/// The rates are separate because the same response can contain text, audio
/// and image tokens, each with its own Provider price.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct RealtimePricing {
    /// Text input rate in micro-USD per 1,000,000 tokens.
    pub text_input_per_million: u64,
    /// Text output rate in micro-USD per 1,000,000 tokens.
    pub text_output_per_million: u64,
    /// Audio input rate in micro-USD per 1,000,000 tokens.
    pub audio_input_per_million: u64,
    /// Audio output rate in micro-USD per 1,000,000 tokens.
    pub audio_output_per_million: u64,
    /// Cached text input rate in micro-USD per 1,000,000 tokens.
    ///
    /// Absent means cached text input bills at the ordinary text input rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cached_text_input_per_million: Option<u64>,
    /// Input image rate in micro-USD per 1,000,000 tokens.
    ///
    /// `None` means no explicit image rate: image tokens bill at the text
    /// input rate and native screen inspection is not advertised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image_input_per_million: Option<u64>,
    /// Cached image input rate in micro-USD per 1,000,000 tokens.
    ///
    /// Absent means cached image input bills at the image input rate; when
    /// that rate is also absent it falls back to the cached text input rate
    /// and then the text input rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cached_image_input_per_million: Option<u64>,
}

impl RealtimePricing {
    /// Returns whether every configured realtime rate is zero.
    #[must_use]
    pub fn is_free(&self) -> bool {
        self.text_input_per_million == 0
            && self.text_output_per_million == 0
            && self.audio_input_per_million == 0
            && self.audio_output_per_million == 0
            && self.cached_text_input_per_million.unwrap_or(0) == 0
            && self.image_input_per_million.unwrap_or(0) == 0
            && self.cached_image_input_per_million.unwrap_or(0) == 0
    }

    /// Whether this rate table explicitly prices image input.
    ///
    /// Only an explicit image rate lets the Talker advertise `inspect_screen`;
    /// legacy text/audio tables remain usable for realtime conversations.
    #[must_use]
    pub fn has_image_pricing(&self) -> bool {
        self.image_input_per_million.is_some()
    }

    /// Calculates one realtime response's cost from its detailed tokens.
    #[must_use]
    pub fn calculate(&self, usage: RealtimeUsage) -> CostCalculation {
        let detailed_cached = usage
            .cached_text_input_tokens
            .saturating_add(usage.cached_audio_input_tokens)
            .saturating_add(usage.cached_image_input_tokens);
        // A Provider that reports cached tokens per modality gets them
        // deducted only from that modality: cached audio never offsets fresh
        // image tokens, and cached text never offsets audio. Cached audio has
        // no separate rate here, so it still bills at the audio input rate.
        // When only a total cached count is reported, allocate at most the
        // non-image (text + audio) share by proportion and never touch image.
        let (cached_text, cached_image) = if detailed_cached > 0 {
            (
                usage.cached_text_input_tokens.min(usage.input_text_tokens),
                usage
                    .cached_image_input_tokens
                    .min(usage.image_input_tokens),
            )
        } else {
            let non_image = usage
                .input_text_tokens
                .saturating_add(usage.input_audio_tokens);
            if non_image == 0 {
                (0, 0)
            } else {
                let allocated = usage.cached_input_tokens.min(non_image);
                let cached_text = ((u128::from(allocated) * u128::from(usage.input_text_tokens))
                    / u128::from(non_image)) as u64;
                (cached_text, 0)
            }
        };
        let uncached_text = usage.input_text_tokens.saturating_sub(cached_text);
        let uncached_image = usage.image_input_tokens.saturating_sub(cached_image);
        let cached_rate = self
            .cached_text_input_per_million
            .unwrap_or(self.text_input_per_million);
        let image_rate = self
            .image_input_per_million
            .unwrap_or(self.text_input_per_million);
        let cached_image_rate = match self.image_input_per_million {
            Some(_) => self.cached_image_input_per_million.unwrap_or(image_rate),
            None => self
                .cached_image_input_per_million
                .or(self.cached_text_input_per_million)
                .unwrap_or(self.text_input_per_million),
        };
        let unattributed_input = usage.input_tokens.saturating_sub(
            usage
                .input_text_tokens
                .saturating_add(usage.input_audio_tokens)
                .saturating_add(usage.image_input_tokens),
        );
        let unattributed_output = usage.output_tokens.saturating_sub(
            usage
                .output_text_tokens
                .saturating_add(usage.output_audio_tokens),
        );
        let unattributed_input_rate = self
            .text_input_per_million
            .max(self.audio_input_per_million);
        let unattributed_output_rate = self
            .text_output_per_million
            .max(self.audio_output_per_million);
        let numerator = u128::from(uncached_text)
            .saturating_mul(u128::from(self.text_input_per_million))
            .saturating_add(u128::from(cached_text).saturating_mul(u128::from(cached_rate)))
            .saturating_add(
                u128::from(usage.input_audio_tokens)
                    .saturating_mul(u128::from(self.audio_input_per_million)),
            )
            .saturating_add(
                u128::from(unattributed_input).saturating_mul(u128::from(unattributed_input_rate)),
            )
            .saturating_add(
                u128::from(usage.output_text_tokens)
                    .saturating_mul(u128::from(self.text_output_per_million)),
            )
            .saturating_add(
                u128::from(usage.output_audio_tokens)
                    .saturating_mul(u128::from(self.audio_output_per_million)),
            )
            .saturating_add(
                u128::from(unattributed_output)
                    .saturating_mul(u128::from(unattributed_output_rate)),
            )
            .saturating_add(u128::from(uncached_image).saturating_mul(u128::from(image_rate)))
            .saturating_add(u128::from(cached_image).saturating_mul(u128::from(cached_image_rate)));
        let text_cache_savings = if cached_text > 0 && cached_rate < self.text_input_per_million {
            round_div_million(
                u128::from(cached_text)
                    .saturating_mul(u128::from(self.text_input_per_million - cached_rate)),
            )
        } else {
            0
        };
        let image_cache_savings = if cached_image > 0 && cached_image_rate < image_rate {
            round_div_million(
                u128::from(cached_image).saturating_mul(u128::from(image_rate - cached_image_rate)),
            )
        } else {
            0
        };
        let cache_savings_micro_usd = text_cache_savings.saturating_add(image_cache_savings);
        CostCalculation {
            cost_micro_usd: round_div_million(numerator),
            cache_savings_micro_usd,
        }
    }
}

/// Model pricing in integer micro-USD (`$1.00/1M = 1_000_000`): rates per
/// million tokens, plus the per-minute transcription and per-character
/// synthesis rates of speech Models that do not bill by token.
///
/// An explicit `$0` free Model has `Some(ModelPricing::free())`, distinct from
/// an unpriced Model whose pricing is `None`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct ModelPricing {
    /// Uncached input rate in micro-USD per 1,000,000 tokens.
    pub input: u64,
    /// Output rate in micro-USD per 1,000,000 tokens.
    pub output: u64,
    /// Cache-read input rate in micro-USD per 1,000,000 tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cache_read: Option<u64>,
    /// Cache-write input rate in micro-USD per 1,000,000 tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cache_write: Option<u64>,
    /// Distinct reasoning output rate in micro-USD per 1,000,000 tokens, when
    /// the Provider prices reasoning tokens separately from regular output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reasoning: Option<u64>,
    /// Long-context rates applied when total input exceeds 200,000 tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub context_over_200k: Option<Box<TierPricing>>,
    /// Audio input rate in micro-USD per minute of audio, when the Model bills
    /// transcription by audio duration instead of tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub audio_input_per_minute: Option<u64>,
    /// Speech synthesis rate in micro-USD per 1,000,000 input characters, when
    /// the Model bills text-to-speech by text length instead of tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tts_per_million_chars: Option<u64>,
    /// Vendor-native web search rate in micro-USD per 1,000 successful calls,
    /// when the Model bills server-side search per request.
    ///
    /// `Some(0)` marks free native search (DeepSeek), distinct from a Model
    /// whose native search rate is unknown (`None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub web_search_per_1k: Option<u64>,
    /// Native realtime dialog rates, when the Model serves full-duplex
    /// speech-to-speech over a realtime socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub realtime: Option<Box<RealtimePricing>>,
}

/// The calculated cost and cache savings of one Model call in micro-USD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct CostCalculation {
    /// Total billed or estimated cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Estimated savings from prompt cache reads in micro-USD.
    pub cache_savings_micro_usd: u64,
}

impl ModelPricing {
    /// Explicit zero-cost (`$0`) pricing for free or self-hosted Models.
    #[must_use]
    pub const fn free() -> Self {
        Self {
            input: 0,
            output: 0,
            cache_read: Some(0),
            cache_write: Some(0),
            reasoning: None,
            context_over_200k: None,
            audio_input_per_minute: None,
            tts_per_million_chars: None,
            web_search_per_1k: Some(0),
            realtime: None,
        }
    }

    /// Returns whether every configured rate is zero.
    #[must_use]
    pub fn is_free(&self) -> bool {
        self.input == 0
            && self.output == 0
            && self.cache_read.unwrap_or(0) == 0
            && self.cache_write.unwrap_or(0) == 0
            && self.reasoning.unwrap_or(0) == 0
            && self.audio_input_per_minute.unwrap_or(0) == 0
            && self.tts_per_million_chars.unwrap_or(0) == 0
            && self.web_search_per_1k.unwrap_or(0) == 0
            && self
                .realtime
                .as_deref()
                .is_none_or(RealtimePricing::is_free)
            && self.context_over_200k.as_ref().is_none_or(|tier| {
                tier.input == 0
                    && tier.output == 0
                    && tier.cache_read.unwrap_or(0) == 0
                    && tier.cache_write.unwrap_or(0) == 0
            })
    }

    /// Calculates cost and cache savings in integer micro-USD with half-up
    /// rounding across all components.
    ///
    /// `Usage.output` already includes `Usage.reasoning`, so an explicit
    /// `reasoning` rate prices `(output - reasoning)` at `output` and
    /// `reasoning` at `reasoning` without double-counting.
    #[must_use]
    pub fn calculate(&self, usage: Usage) -> CostCalculation {
        let total_input = usage
            .uncached_input
            .saturating_add(usage.cache_read)
            .saturating_add(usage.cache_write);
        let (eff_input, eff_output, eff_cache_read, eff_cache_write) = if total_input
            > LONG_CONTEXT_THRESHOLD_TOKENS
            && let Some(tier) = self.context_over_200k.as_deref()
        {
            (tier.input, tier.output, tier.cache_read, tier.cache_write)
        } else {
            (self.input, self.output, self.cache_read, self.cache_write)
        };

        let cache_read_rate = eff_cache_read.unwrap_or(eff_input);
        let cache_write_rate = eff_cache_write.unwrap_or(eff_input);

        let output_numerator = if let Some(reasoning_rate) = self.reasoning {
            let billed_reasoning = usage.reasoning.min(usage.output);
            let non_reasoning = usage.output.saturating_sub(billed_reasoning);
            u128::from(non_reasoning)
                .saturating_mul(u128::from(eff_output))
                .saturating_add(
                    u128::from(billed_reasoning).saturating_mul(u128::from(reasoning_rate)),
                )
        } else {
            u128::from(usage.output).saturating_mul(u128::from(eff_output))
        };

        let total_numerator = u128::from(usage.uncached_input)
            .saturating_mul(u128::from(eff_input))
            .saturating_add(
                u128::from(usage.cache_read).saturating_mul(u128::from(cache_read_rate)),
            )
            .saturating_add(
                u128::from(usage.cache_write).saturating_mul(u128::from(cache_write_rate)),
            )
            .saturating_add(output_numerator);

        let cost_micro_usd = round_div_million(total_numerator)
            .saturating_add(self.calculate_web_search(usage.web_search_requests));

        let cache_savings_micro_usd = if usage.cache_read > 0 && cache_read_rate < eff_input {
            let saved_rate = eff_input - cache_read_rate;
            round_div_million(u128::from(usage.cache_read).saturating_mul(u128::from(saved_rate)))
        } else {
            0
        };

        CostCalculation {
            cost_micro_usd,
            cache_savings_micro_usd,
        }
    }

    /// Calculates the audio-duration cost of one transcription call in
    /// integer micro-USD with half-up rounding.
    ///
    /// [`Self::audio_input_per_minute`] is the rate per minute; an unset or
    /// zero rate costs nothing. The result saturates at `u64::MAX`.
    #[must_use]
    pub fn calculate_audio_input(&self, audio_milliseconds: u64) -> u64 {
        let Some(rate) = self.audio_input_per_minute else {
            return 0;
        };
        if rate == 0 || audio_milliseconds == 0 {
            return 0;
        }
        let numerator = u128::from(audio_milliseconds)
            .saturating_mul(u128::from(rate))
            .saturating_add(30_000);
        u64::try_from(numerator / 60_000).unwrap_or(u64::MAX)
    }

    /// Calculates the text-to-speech cost of one synthesis call in integer
    /// micro-USD with half-up rounding.
    ///
    /// [`Self::tts_per_million_chars`] is the rate per million input
    /// characters; an unset or zero rate costs nothing. The result saturates
    /// at `u64::MAX`.
    #[must_use]
    pub fn calculate_tts_characters(&self, chars: u64) -> u64 {
        let Some(rate) = self.tts_per_million_chars else {
            return 0;
        };
        if rate == 0 || chars == 0 {
            return 0;
        }
        round_div_million(u128::from(chars).saturating_mul(u128::from(rate)))
    }

    /// Calculates the per-request web search cost of one call in integer
    /// micro-USD with half-up rounding.
    ///
    /// [`Self::web_search_per_1k`] is the rate per 1,000 successful requests;
    /// an unset or zero rate costs nothing. The result saturates at `u64::MAX`.
    #[must_use]
    pub fn calculate_web_search(&self, requests: u64) -> u64 {
        let Some(rate) = self.web_search_per_1k else {
            return 0;
        };
        if rate == 0 || requests == 0 {
            return 0;
        }
        let numerator = u128::from(requests)
            .saturating_mul(u128::from(rate))
            .saturating_add(500);
        u64::try_from(numerator / 1_000).unwrap_or(u64::MAX)
    }

    /// Calculates one native realtime response's cost in integer micro-USD
    /// with half-up rounding.
    ///
    /// A Model without realtime pricing has no billable realtime cost here.
    #[must_use]
    pub fn calculate_realtime(&self, usage: RealtimeUsage) -> CostCalculation {
        self.realtime
            .as_deref()
            .map_or_else(CostCalculation::default, |pricing| pricing.calculate(usage))
    }

    /// Returns the native realtime rate table, when this Model declares one.
    #[must_use]
    pub fn realtime_pricing(&self) -> Option<&RealtimePricing> {
        self.realtime.as_deref()
    }

    /// Whether this Model declares a complete native realtime rate table.
    ///
    /// Text, audio and output rates are required plain `u64`s in
    /// [`RealtimePricing`], so the presence of the table is completeness; an
    /// explicit all-zero table is a valid free rate table, while `None` means
    /// native realtime is unavailable for the Model. Optional image pricing
    /// does not affect completeness; it only gates `inspect_screen`.
    #[must_use]
    pub fn has_complete_realtime_pricing(&self) -> bool {
        self.realtime.is_some()
    }

    /// Whether this Model declares an explicit realtime image input rate.
    ///
    /// The Talker advertises `inspect_screen` only when this is true; a
    /// realtime Model without image pricing stays usable for speech.
    #[must_use]
    pub fn has_image_pricing(&self) -> bool {
        self.realtime
            .as_deref()
            .is_some_and(RealtimePricing::has_image_pricing)
    }
}

/// Divides by 1,000,000 with half-up rounding, saturating at `u64::MAX`.
fn round_div_million(numerator: u128) -> u64 {
    let rounded = numerator.saturating_add(500_000) / 1_000_000;
    u64::try_from(rounded).unwrap_or(u64::MAX)
}

/// Converts a non-negative finite USD float (such as a Catalog rate or gateway
/// cost) into integer micro-USD with half-up rounding.
#[must_use]
pub fn usd_f64_to_micro_usd(usd: f64) -> Option<u64> {
    if !usd.is_finite() || usd < 0.0 {
        return None;
    }
    let scaled = (usd * (MICRO_USD_PER_USD as f64)).round();
    if !scaled.is_finite() || scaled < 0.0 || scaled > (u64::MAX as f64) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(scaled as u64)
}

/// Parses a non-negative decimal USD string (e.g. `"100"`, `"20.5"`, `"0.0042"`)
/// into exact integer micro-USD without floating-point inaccuracy.
pub fn parse_usd_to_micro_usd(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim().strip_prefix('$').unwrap_or(raw.trim());
    if trimmed.is_empty() {
        return Err("USD amount cannot be empty".to_owned());
    }
    if trimmed.starts_with('-') || trimmed.starts_with('+') {
        return Err("USD amount must be a non-negative decimal number".to_owned());
    }
    let mut parts = trimmed.split('.');
    let whole_str = parts.next().unwrap_or("");
    let frac_str = parts.next();
    if parts.next().is_some() {
        return Err("USD amount has more than one decimal point".to_owned());
    }
    if whole_str.is_empty() && frac_str.is_none_or(str::is_empty) {
        return Err("USD amount must contain digits".to_owned());
    }
    if !whole_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err("USD amount contains invalid digits".to_owned());
    }
    let whole: u64 = if whole_str.is_empty() {
        0
    } else {
        whole_str
            .parse()
            .map_err(|_| "USD amount is too large".to_owned())?
    };
    let frac: u64 = match frac_str {
        None | Some("") => 0,
        Some(f) => {
            if !f.bytes().all(|b| b.is_ascii_digit()) {
                return Err("USD amount fractional part contains invalid digits".to_owned());
            }
            if f.len() > 6 {
                return Err("USD amount supports at most 6 decimal places".to_owned());
            }
            let mut padded = f.to_owned();
            while padded.len() < 6 {
                padded.push('0');
            }
            padded
                .parse()
                .map_err(|_| "USD amount fractional part is invalid".to_owned())?
        }
    };
    whole
        .checked_mul(MICRO_USD_PER_USD)
        .and_then(|v| v.checked_add(frac))
        .ok_or_else(|| "USD amount is too large".to_owned())
}

/// Formats integer micro-USD for human-readable display (e.g. `$0.00`,
/// `$0.0042`, `$12.35`).
#[must_use]
pub fn format_micro_usd(micro_usd: u64) -> String {
    if micro_usd == 0 {
        return "$0.00".to_owned();
    }
    let dollars = micro_usd / MICRO_USD_PER_USD;
    let rem = micro_usd % MICRO_USD_PER_USD;
    if micro_usd < 10_000 {
        // Under $0.01: show up to 6 decimals, trimming trailing zeros down to 4.
        let frac = format!("{rem:06}");
        let trimmed = frac.trim_end_matches('0');
        let shown = if trimmed.len() < 4 {
            &frac[..4]
        } else {
            trimmed
        };
        format!("${dollars}.{shown}")
    } else {
        // Round to cents when >= $0.01 unless sub-cent precision matters.
        let cents_total = micro_usd.saturating_add(5_000) / 10_000;
        let d = cents_total / 100;
        let c = cents_total % 100;
        format!("${d}.{c:02}")
    }
}

/// Formats signed micro-USD deltas (e.g. `+$100.00`, `-$20.00`).
#[must_use]
pub fn format_signed_micro_usd(delta_micro_usd: i64) -> String {
    let sign = if delta_micro_usd < 0 { "-" } else { "+" };
    format!("{sign}{}", format_micro_usd(delta_micro_usd.unsigned_abs()))
}

fn format_grouped_u64(value: u64) -> String {
    let digits = value.to_string();
    let len = digits.len();
    if len <= 3 {
        return digits;
    }
    let mut out = String::with_capacity(len + (len - 1) / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Parses a non-negative decimal Credits string (e.g. `"2000"`, `"2,000"`,
/// `"12.5"`, `"0.125"`) into exact integer milli-credits (`1 Credit = 1_000`).
pub fn parse_credits_to_milli(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Credits amount cannot be empty".to_owned());
    }
    if trimmed.starts_with('-') || trimmed.starts_with('+') {
        return Err("Credits amount must be a non-negative number".to_owned());
    }
    let normalized = trimmed.replace(',', "");
    let mut parts = normalized.split('.');
    let whole_str = parts.next().unwrap_or("");
    let frac_str = parts.next();
    if parts.next().is_some() {
        return Err("Credits amount has more than one decimal point".to_owned());
    }
    if whole_str.is_empty() {
        return Err("Credits amount must start with a digit".to_owned());
    }
    if !whole_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Credits amount contains invalid digits".to_owned());
    }
    let whole: u64 = whole_str
        .parse()
        .map_err(|_| "Credits amount is too large".to_owned())?;
    let frac: u64 = match frac_str {
        None | Some("") => 0,
        Some(f) => {
            if !f.bytes().all(|b| b.is_ascii_digit()) {
                return Err("Credits fractional part contains invalid digits".to_owned());
            }
            if f.len() > 3 {
                return Err("Credits amount supports at most 3 decimal places".to_owned());
            }
            let mut padded = f.to_owned();
            while padded.len() < 3 {
                padded.push('0');
            }
            padded
                .parse()
                .map_err(|_| "Credits fractional part is invalid".to_owned())?
        }
    };
    whole
        .checked_mul(MILLI_CREDITS_PER_CREDIT)
        .and_then(|v| v.checked_add(frac))
        .ok_or_else(|| "Credits amount is too large".to_owned())
}

/// Parses a Deployment Catalog Credit scale (`credits per $1 USD` of Catalog
/// reference price) as a positive whole integer in
/// `MIN_CATALOG_CREDITS_PER_USD..=MAX_CATALOG_CREDITS_PER_USD`.
///
/// # Errors
///
/// Returns a message when `raw` is empty, non-integer, zero, or out of range.
pub fn parse_catalog_credits_per_usd(raw: &str) -> Result<u64, String> {
    let cleaned = raw.trim().replace(',', "");
    if cleaned.is_empty() {
        return Err("Catalog Credit scale is required".to_owned());
    }
    if !cleaned.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Catalog Credit scale must be a whole number".to_owned());
    }
    let value: u64 = cleaned
        .parse()
        .map_err(|_| "Catalog Credit scale is too large".to_owned())?;
    if !(MIN_CATALOG_CREDITS_PER_USD..=MAX_CATALOG_CREDITS_PER_USD).contains(&value) {
        return Err(format!(
            "Catalog Credit scale must be between {MIN_CATALOG_CREDITS_PER_USD} and {}",
            format_grouped_u64(MAX_CATALOG_CREDITS_PER_USD)
        ));
    }
    Ok(value)
}

/// Scales a USD Catalog micro-USD rate into integer milli-credits using the
/// Deployment's `credits_per_usd` scale (`round half up`).
///
/// At the default scale (`1_000 credits / $1`), one micro-USD maps 1:1 to one
/// milli-credit. At `720 credits / $1` (`¥1 ≈ 100 credits`), `$1` (`1_000_000`)
/// maps to `720_000` milli-credits (`720 credits`).
#[must_use]
pub fn scale_micro_usd_to_milli_credits(micro_usd: u64, credits_per_usd: u64) -> u64 {
    if micro_usd == 0 || credits_per_usd == 0 {
        return 0;
    }
    if credits_per_usd == DEFAULT_CATALOG_CREDITS_PER_USD {
        return micro_usd;
    }
    let scaled = u128::from(micro_usd)
        .saturating_mul(u128::from(credits_per_usd))
        .saturating_add(500)
        / 1_000;
    u64::try_from(scaled).unwrap_or(u64::MAX)
}

/// Scales every rate field in a USD Catalog [`ModelPricing`] table into
/// Deployment milli-credits using `credits_per_usd`.
#[must_use]
pub fn scale_catalog_pricing_to_credits(
    pricing: &ModelPricing,
    credits_per_usd: u64,
) -> ModelPricing {
    if credits_per_usd == DEFAULT_CATALOG_CREDITS_PER_USD {
        return pricing.clone();
    }
    let scale = |value: u64| scale_micro_usd_to_milli_credits(value, credits_per_usd);
    ModelPricing {
        input: scale(pricing.input),
        output: scale(pricing.output),
        cache_read: pricing.cache_read.map(scale),
        cache_write: pricing.cache_write.map(scale),
        reasoning: pricing.reasoning.map(scale),
        context_over_200k: pricing.context_over_200k.as_ref().map(|tier| {
            Box::new(TierPricing {
                input: scale(tier.input),
                output: scale(tier.output),
                cache_read: tier.cache_read.map(scale),
                cache_write: tier.cache_write.map(scale),
            })
        }),
        audio_input_per_minute: pricing.audio_input_per_minute.map(scale),
        tts_per_million_chars: pricing.tts_per_million_chars.map(scale),
        web_search_per_1k: pricing.web_search_per_1k.map(scale),
        realtime: pricing.realtime.as_deref().map(|realtime| {
            Box::new(RealtimePricing {
                text_input_per_million: scale(realtime.text_input_per_million),
                text_output_per_million: scale(realtime.text_output_per_million),
                audio_input_per_million: scale(realtime.audio_input_per_million),
                audio_output_per_million: scale(realtime.audio_output_per_million),
                cached_text_input_per_million: realtime.cached_text_input_per_million.map(scale),
                image_input_per_million: realtime.image_input_per_million.map(scale),
                cached_image_input_per_million: realtime.cached_image_input_per_million.map(scale),
            })
        }),
    }
}

/// Formats integer milli-credits as a clean form/CLI input string (e.g.
/// `2_000_000` -> `"2000"`, `12_500` -> `"12.5"`).
#[must_use]
pub fn milli_credits_to_input(milli_credits: u64) -> String {
    let whole = milli_credits / MILLI_CREDITS_PER_CREDIT;
    let rem = milli_credits % MILLI_CREDITS_PER_CREDIT;
    if rem == 0 {
        return whole.to_string();
    }
    let frac = format!("{rem:03}");
    let trimmed = frac.trim_end_matches('0');
    format!("{whole}.{trimmed}")
}

/// Formats integer milli-credits for human-readable spend/total display
/// (`0` -> `"0"`, `1..1_000` -> `"< 1"`, `>= 1_000` -> half-up rounded grouped
/// integer such as `"1,850"`).
#[must_use]
pub fn format_credits(milli_credits: u64) -> String {
    if milli_credits == 0 {
        return "0".to_owned();
    }
    if milli_credits < MILLI_CREDITS_PER_CREDIT {
        return "< 1".to_owned();
    }
    let rounded =
        milli_credits.saturating_add(MILLI_CREDITS_PER_CREDIT / 2) / MILLI_CREDITS_PER_CREDIT;
    format_grouped_u64(rounded)
}

/// Formats remaining Credits by flooring whole units so remaining balance is
/// never overstated (`0` -> `"0"`, `1..1_000` -> `"< 1"`, `>= 1_000` -> floored
/// grouped integer).
#[must_use]
pub fn format_credits_remaining(milli_credits: u64) -> String {
    if milli_credits == 0 {
        return "0".to_owned();
    }
    if milli_credits < MILLI_CREDITS_PER_CREDIT {
        return "< 1".to_owned();
    }
    format_grouped_u64(milli_credits / MILLI_CREDITS_PER_CREDIT)
}

/// Formats milli-credits together with the English unit (`"0 credits"`,
/// `"< 1 credit"`, `"1 credit"`, `"1,850 credits"`).
#[must_use]
pub fn format_credits_with_unit(milli_credits: u64) -> String {
    let num = format_credits(milli_credits);
    if num == "1" || num == "< 1" {
        format!("{num} credit")
    } else {
        format!("{num} credits")
    }
}

/// Formats remaining milli-credits together with the English unit.
#[must_use]
pub fn format_credits_remaining_with_unit(milli_credits: u64) -> String {
    let num = format_credits_remaining(milli_credits);
    if num == "1" || num == "< 1" {
        format!("{num} credit")
    } else {
        format!("{num} credits")
    }
}

/// Formats an Operator-configured Credit rate (preserving fractional precision
/// up to 3 decimals when non-integer, e.g. `3_000_000` -> `"3,000"`,
/// `12_500` -> `"12.5"`).
#[must_use]
pub fn format_credits_rate(milli_credits: u64) -> String {
    let whole = milli_credits / MILLI_CREDITS_PER_CREDIT;
    let rem = milli_credits % MILLI_CREDITS_PER_CREDIT;
    let grouped = format_grouped_u64(whole);
    if rem == 0 {
        return grouped;
    }
    let frac = format!("{rem:03}");
    let trimmed = frac.trim_end_matches('0');
    format!("{grouped}.{trimmed}")
}

/// Formats signed Credit deltas (e.g. `"+2,000"`, `"-500"`, `"+12.5"`).
#[must_use]
pub fn format_signed_credits(delta_milli_credits: i64) -> String {
    let sign = if delta_milli_credits < 0 { "-" } else { "+" };
    let abs = delta_milli_credits.unsigned_abs();
    if abs == 0 {
        return "+0".to_owned();
    }
    if abs < MILLI_CREDITS_PER_CREDIT {
        let tenths = abs.saturating_add(50) / 100;
        if tenths == 0 {
            return format!("{sign}< 1");
        }
        if tenths >= 10 {
            return format!("{sign}1");
        }
        return format!("{sign}0.{tenths}");
    }
    if abs.is_multiple_of(MILLI_CREDITS_PER_CREDIT) {
        return format!(
            "{sign}{}",
            format_grouped_u64(abs / MILLI_CREDITS_PER_CREDIT)
        );
    }
    let tenths = abs.saturating_add(50) / 100;
    let whole = tenths / 10;
    let rem = tenths % 10;
    if rem == 0 {
        format!("{sign}{}", format_grouped_u64(whole))
    } else {
        format!("{sign}{}.{rem}", format_grouped_u64(whole))
    }
}

/// The normalized usage of one Model call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct Usage {
    /// Input tokens that were not cached.
    pub uncached_input: u64,
    /// Input tokens read from the provider's cache.
    pub cache_read: u64,
    /// Input tokens written to the provider's cache.
    pub cache_write: u64,
    /// Output tokens.
    pub output: u64,
    /// Output tokens that were reasoning.
    pub reasoning: u64,
    /// Successful web search or page read requests the Provider billed per
    /// request (vendor-native server-side search, or a hosted search backend).
    #[serde(default)]
    pub web_search_requests: u64,
}

impl std::ops::Add for Usage {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            uncached_input: self.uncached_input.saturating_add(other.uncached_input),
            cache_read: self.cache_read.saturating_add(other.cache_read),
            cache_write: self.cache_write.saturating_add(other.cache_write),
            output: self.output.saturating_add(other.output),
            reasoning: self.reasoning.saturating_add(other.reasoning),
            web_search_requests: self
                .web_search_requests
                .saturating_add(other.web_search_requests),
        }
    }
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

impl Usage {
    /// Returns the tokens a usage budget counts.
    #[must_use]
    pub fn budgeted(self) -> u64 {
        self.uncached_input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
            .saturating_add(self.output)
    }

    /// Returns whether every counter is zero.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.uncached_input == 0
            && self.cache_read == 0
            && self.cache_write == 0
            && self.output == 0
            && self.reasoning == 0
            && self.web_search_requests == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pricing_calculates_standard_cache_and_savings() {
        // $3/1M input, $15/1M output, $0.30/1M cache_read, $3.75/1M cache_write
        let pricing = ModelPricing {
            input: 3_000_000,
            output: 15_000_000,
            cache_read: Some(300_000),
            cache_write: Some(3_750_000),
            reasoning: None,
            context_over_200k: None,
            audio_input_per_minute: None,
            tts_per_million_chars: None,

            web_search_per_1k: None,
            realtime: None,
        };
        let usage = Usage {
            uncached_input: 100_000, // $0.30
            cache_read: 500_000,     // $0.15 (saves $1.35 vs $1.50 full input)
            cache_write: 200_000,    // $0.75
            output: 50_000,          // $0.75 (includes 20k reasoning)
            reasoning: 20_000,

            web_search_requests: 0,
        };
        let calc = pricing.calculate(usage);
        assert_eq!(calc.cost_micro_usd, 1_950_000); // $1.95
        assert_eq!(calc.cache_savings_micro_usd, 1_350_000); // $1.35
    }

    #[test]
    fn pricing_handles_distinct_reasoning_rate_without_double_counting() {
        let pricing = ModelPricing {
            input: 1_000_000,
            output: 2_000_000,
            cache_read: None,
            cache_write: None,
            reasoning: Some(6_000_000),
            context_over_200k: None,
            audio_input_per_minute: None,
            tts_per_million_chars: None,

            web_search_per_1k: None,
            realtime: None,
        };
        let usage = Usage {
            uncached_input: 1_000_000, // $1.00
            cache_read: 0,
            cache_write: 0,
            output: 1_000_000, // 400k regular ($0.80) + 600k reasoning ($3.60) = $4.40
            reasoning: 600_000,

            web_search_requests: 0,
        };
        let calc = pricing.calculate(usage);
        assert_eq!(calc.cost_micro_usd, 5_400_000);
        assert_eq!(calc.cache_savings_micro_usd, 0);
    }

    #[test]
    fn pricing_applies_long_context_tier_above_200k() {
        let pricing = ModelPricing {
            input: 3_000_000,
            output: 15_000_000,
            cache_read: Some(300_000),
            cache_write: None,
            reasoning: None,
            context_over_200k: Some(Box::new(TierPricing {
                input: 6_000_000,
                output: 22_500_000,
                cache_read: Some(600_000),
                cache_write: None,
            })),
            audio_input_per_minute: None,
            tts_per_million_chars: None,

            web_search_per_1k: None,
            realtime: None,
        };
        let usage = Usage {
            uncached_input: 250_000, // >200k -> $6/1M = $1.50
            cache_read: 0,
            cache_write: 0,
            output: 100_000, // $22.50/1M = $2.25
            reasoning: 0,

            web_search_requests: 0,
        };
        let calc = pricing.calculate(usage);
        assert_eq!(calc.cost_micro_usd, 3_750_000);
    }

    #[test]
    fn parse_and_format_usd_are_exact() {
        assert_eq!(parse_usd_to_micro_usd("100").unwrap(), 100_000_000);
        assert_eq!(parse_usd_to_micro_usd("$20.5").unwrap(), 20_500_000);
        assert_eq!(parse_usd_to_micro_usd("0.0042").unwrap(), 4_200);
        assert_eq!(parse_usd_to_micro_usd("0").unwrap(), 0);
        assert!(parse_usd_to_micro_usd("-5").is_err());
        assert!(parse_usd_to_micro_usd("1.1234567").is_err());
        assert_eq!(format_micro_usd(0), "$0.00");
        assert_eq!(format_micro_usd(4_200), "$0.0042");
        assert_eq!(format_micro_usd(12_350_000), "$12.35");
        assert_eq!(format_signed_micro_usd(-20_000_000), "-$20.00");
    }

    #[test]
    fn parse_and_format_credits_are_exact() {
        assert_eq!(parse_credits_to_milli("2000").unwrap(), 2_000_000);
        assert_eq!(parse_credits_to_milli("2,000").unwrap(), 2_000_000);
        assert_eq!(parse_credits_to_milli("12.5").unwrap(), 12_500);
        assert_eq!(parse_credits_to_milli("0.125").unwrap(), 125);
        assert_eq!(parse_credits_to_milli("0").unwrap(), 0);
        assert!(parse_credits_to_milli("-5").is_err());
        assert!(parse_credits_to_milli("1.1234").is_err());
        assert!(parse_credits_to_milli("$10").is_err());

        assert_eq!(milli_credits_to_input(2_000_000), "2000");
        assert_eq!(milli_credits_to_input(12_500), "12.5");
        assert_eq!(milli_credits_to_input(0), "0");

        assert_eq!(format_credits(0), "0");
        assert_eq!(format_credits(420), "< 1");
        assert_eq!(format_credits(1_000), "1");
        assert_eq!(format_credits(1_500), "2");
        assert_eq!(format_credits(1_850_000), "1,850");
        assert_eq!(format_credits_remaining(1_900), "1");
        assert_eq!(format_credits_remaining(999), "< 1");
        assert_eq!(format_credits_remaining(0), "0");
        assert_eq!(format_credits_with_unit(1_000), "1 credit");
        assert_eq!(format_credits_with_unit(500), "< 1 credit");
        assert_eq!(format_credits_with_unit(2_000_000), "2,000 credits");
        assert_eq!(format_credits_rate(3_000_000), "3,000");
        assert_eq!(format_credits_rate(12_500), "12.5");
        assert_eq!(format_signed_credits(2_000_000), "+2,000");
        assert_eq!(format_signed_credits(-500_000), "-500");
        assert_eq!(format_signed_credits(12_500), "+12.5");
    }

    #[test]
    fn compute_cost_rounds_half_up_and_slices_without_drift() {
        // Free or empty durations never charge.
        assert_eq!(calculate_compute_cost_micro_usd(0, 60_000), 0);
        assert_eq!(calculate_compute_cost_micro_usd(3_600, 0), 0);
        // $0.06/hr for one exact hour.
        assert_eq!(calculate_compute_cost_micro_usd(3_600, 60_000), 60_000);
        // 1 second at $0.06/hr is 16.67 micro-USD, rounded half-up to 17.
        assert_eq!(calculate_compute_cost_micro_usd(1, 60_000), 17);

        // Billing one segment through cumulative totals and subtracting the
        // previous total charges exactly the whole-segment cost.
        let rate = 60_000u64;
        let whole = calculate_compute_cost_micro_usd(3_600, rate);
        let mut billed_seconds = 0u64;
        let mut billed_cost = 0u64;
        let mut charged = 0u64;
        for slice_seconds in [1u64, 59, 600, 360, 2_580] {
            billed_seconds += slice_seconds;
            let total = calculate_compute_cost_micro_usd(billed_seconds, rate);
            charged += total - billed_cost;
            billed_cost = total;
        }
        assert_eq!(billed_seconds, 3_600);
        assert_eq!(charged, whole);
    }

    #[test]
    fn transcribe_call_kind_round_trips() {
        assert_eq!(UsageCallKind::Transcribe.as_str(), "transcribe");
        assert_eq!(
            UsageCallKind::parse("transcribe"),
            Some(UsageCallKind::Transcribe)
        );
        assert_eq!(
            serde_json::to_value(UsageCallKind::Transcribe).unwrap(),
            serde_json::json!("transcribe")
        );
    }

    #[test]
    fn audio_input_cost_rounds_half_up_per_minute() {
        let pricing = ModelPricing {
            audio_input_per_minute: Some(6_000),
            ..ModelPricing::free()
        };
        assert_eq!(pricing.calculate_audio_input(60_000), 6_000);
        assert_eq!(pricing.calculate_audio_input(1_000), 100);
        assert_eq!(pricing.calculate_audio_input(30), 3);
        // 5 ms at $0.006/min is exactly 0.5 micro-USD: half-up rounds to 1.
        assert_eq!(pricing.calculate_audio_input(5), 1);
        assert_eq!(pricing.calculate_audio_input(4), 0);
        assert_eq!(pricing.calculate_audio_input(0), 0);
        assert_eq!(ModelPricing::free().calculate_audio_input(60_000), 0);
        let explicitly_free = ModelPricing {
            audio_input_per_minute: Some(0),
            ..ModelPricing::free()
        };
        assert_eq!(explicitly_free.calculate_audio_input(60_000), 0);
        let huge = ModelPricing {
            audio_input_per_minute: Some(u64::MAX),
            ..ModelPricing::free()
        };
        assert_eq!(huge.calculate_audio_input(u64::MAX), u64::MAX);
    }

    #[test]
    fn audio_input_rate_serializes_additively_and_counts_toward_free() {
        let pricing = ModelPricing {
            audio_input_per_minute: Some(6_000),
            ..ModelPricing::free()
        };
        assert_eq!(
            serde_json::to_value(&pricing).unwrap()["audio_input_per_minute"],
            6_000
        );
        let legacy: ModelPricing =
            serde_json::from_value(serde_json::json!({"input": 1, "output": 2})).unwrap();
        assert_eq!(legacy.audio_input_per_minute, None);
        assert!(!pricing.is_free());
        assert!(ModelPricing::free().is_free());
        assert!(
            ModelPricing {
                audio_input_per_minute: Some(0),
                ..ModelPricing::free()
            }
            .is_free()
        );
    }

    #[test]
    fn speech_call_kind_round_trips() {
        assert_eq!(UsageCallKind::Speech.as_str(), "speech");
        assert_eq!(UsageCallKind::parse("speech"), Some(UsageCallKind::Speech));
        assert_eq!(
            serde_json::to_value(UsageCallKind::Speech).unwrap(),
            serde_json::json!("speech")
        );
        assert_eq!(
            UsageCallKind::parse("synthesize"),
            None,
            "the ledger vocabulary keeps one name for the call kind"
        );
    }

    #[test]
    fn tts_character_cost_rounds_half_up_and_saturates() {
        let pricing = ModelPricing {
            tts_per_million_chars: Some(15_000_000), // $15 per 1M characters
            ..ModelPricing::free()
        };
        assert_eq!(pricing.calculate_tts_characters(0), 0);
        assert_eq!(pricing.calculate_tts_characters(1_000_000), 15_000_000);
        // 4,096 characters (the speech route's input cap) cost $0.06144.
        assert_eq!(pricing.calculate_tts_characters(4_096), 61_440);
        assert_eq!(ModelPricing::free().calculate_tts_characters(1_000_000), 0);
        let explicitly_free = ModelPricing {
            tts_per_million_chars: Some(0),
            ..ModelPricing::free()
        };
        assert_eq!(explicitly_free.calculate_tts_characters(1_000_000), 0);

        // At 2 micro-USD per 1M characters, half a micro-USD is exactly
        // 250,000 characters: half-up rounds the tie up and everything below
        // it down, and the tie repeats at every half step.
        let two_micro = ModelPricing {
            tts_per_million_chars: Some(2),
            ..ModelPricing::free()
        };
        assert_eq!(two_micro.calculate_tts_characters(249_999), 0);
        assert_eq!(two_micro.calculate_tts_characters(250_000), 1);
        assert_eq!(two_micro.calculate_tts_characters(749_999), 1);
        assert_eq!(two_micro.calculate_tts_characters(750_000), 2);

        let huge = ModelPricing {
            tts_per_million_chars: Some(u64::MAX),
            ..ModelPricing::free()
        };
        assert_eq!(huge.calculate_tts_characters(u64::MAX), u64::MAX);
        assert_eq!(huge.calculate_tts_characters(u64::MAX - 1), u64::MAX);
    }

    #[test]
    fn tts_rate_serializes_additively_and_counts_toward_free() {
        let pricing = ModelPricing {
            tts_per_million_chars: Some(15_000_000),
            ..ModelPricing::free()
        };
        assert_eq!(
            serde_json::to_value(&pricing).unwrap()["tts_per_million_chars"],
            15_000_000
        );
        let wire: ModelPricing =
            serde_json::from_value(serde_json::json!({"input": 1, "output": 2})).unwrap();
        assert_eq!(wire.tts_per_million_chars, None);
        assert!(
            !serde_json::to_string(&ModelPricing::free())
                .unwrap()
                .contains("tts_per_million_chars"),
            "an unset rate stays off the wire"
        );
        assert!(!pricing.is_free());
        assert!(
            ModelPricing {
                tts_per_million_chars: Some(0),
                ..ModelPricing::free()
            }
            .is_free()
        );
    }

    #[test]
    fn payloads_ignore_fields_a_later_release_adds() {
        // A Space one release ahead may widen a server-to-client payload; an
        // older reader keeps every field it knows and ignores the rest.
        let usage: Usage = serde_json::from_value(serde_json::json!({
            "uncached_input": 10,
            "cache_read": 20,
            "cache_write": 30,
            "output": 40,
            "reasoning": 50,
            "future_field": true,
        }))
        .expect("a later release's Usage field is ignored");
        assert_eq!(
            usage,
            Usage {
                uncached_input: 10,
                cache_read: 20,
                cache_write: 30,
                output: 40,
                reasoning: 50,

                web_search_requests: 0,
            }
        );

        let pricing: ModelPricing = serde_json::from_value(serde_json::json!({
            "input": 3_000_000,
            "output": 15_000_000,
            "future_field": "value",
        }))
        .expect("a later release's ModelPricing field is ignored");
        assert_eq!(pricing.input, 3_000_000);
        assert_eq!(pricing.output, 15_000_000);
        assert_eq!(pricing.audio_input_per_minute, None);
        assert_eq!(pricing.tts_per_million_chars, None);

        let tier: TierPricing = serde_json::from_value(serde_json::json!({
            "input": 6_000_000,
            "output": 22_500_000,
            "future_field": null,
        }))
        .expect("a later release's TierPricing field is ignored");
        assert_eq!(tier.input, 6_000_000);
        assert_eq!(tier.output, 22_500_000);
    }

    #[test]
    fn catalog_credit_scale_parser_and_scaling_math() {
        assert_eq!(parse_catalog_credits_per_usd("720"), Ok(720));
        assert_eq!(parse_catalog_credits_per_usd(" 7,200 "), Ok(7_200));
        assert_eq!(parse_catalog_credits_per_usd("1"), Ok(1));
        assert_eq!(parse_catalog_credits_per_usd("100000"), Ok(100_000));
        assert!(parse_catalog_credits_per_usd("").is_err());
        assert!(parse_catalog_credits_per_usd("0").is_err());
        assert!(parse_catalog_credits_per_usd("100001").is_err());
        assert!(parse_catalog_credits_per_usd("720.5").is_err());
        assert!(parse_catalog_credits_per_usd("-720").is_err());

        // Identity at default 1,000 credits / $1.
        assert_eq!(
            scale_micro_usd_to_milli_credits(3_000_000, 1_000),
            3_000_000
        );
        // RMB ¥1 ≈ 100 credits -> $1 ≈ 720 credits.
        assert_eq!(scale_micro_usd_to_milli_credits(1_000_000, 720), 720_000);
        assert_eq!(scale_micro_usd_to_milli_credits(3_000_000, 720), 2_160_000);
        assert_eq!(
            scale_micro_usd_to_milli_credits(15_000_000, 720),
            10_800_000
        );
        assert_eq!(scale_micro_usd_to_milli_credits(750_000, 720), 540_000);
        assert_eq!(scale_micro_usd_to_milli_credits(0, 720), 0);

        let raw = ModelPricing {
            input: 3_000_000,
            output: 15_000_000,
            cache_read: Some(300_000),
            cache_write: Some(3_750_000),
            reasoning: Some(15_000_000),
            context_over_200k: Some(Box::new(TierPricing {
                input: 6_000_000,
                output: 22_500_000,
                cache_read: Some(600_000),
                cache_write: Some(7_500_000),
            })),
            audio_input_per_minute: Some(6_000),
            tts_per_million_chars: Some(15_000_000),
            web_search_per_1k: Some(750_000),
            realtime: None,
        };
        let scaled = scale_catalog_pricing_to_credits(&raw, 720);
        assert_eq!(scaled.input, 2_160_000);
        assert_eq!(scaled.output, 10_800_000);
        assert_eq!(scaled.cache_read, Some(216_000));
        assert_eq!(scaled.cache_write, Some(2_700_000));
        assert_eq!(scaled.reasoning, Some(10_800_000));
        let tier = scaled.context_over_200k.as_ref().expect("tier");
        assert_eq!(tier.input, 4_320_000);
        assert_eq!(tier.output, 16_200_000);
        assert_eq!(tier.cache_read, Some(432_000));
        assert_eq!(tier.cache_write, Some(5_400_000));
        assert_eq!(scaled.audio_input_per_minute, Some(4_320));
        assert_eq!(scaled.tts_per_million_chars, Some(10_800_000));
        assert_eq!(scaled.web_search_per_1k, Some(540_000));
        assert_eq!(scale_catalog_pricing_to_credits(&raw, 1_000), raw);
        assert!(scale_catalog_pricing_to_credits(&ModelPricing::free(), 720).is_free());
    }
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    use super::{
        CostCalculation, LONG_CONTEXT_THRESHOLD_TOKENS, MICRO_USD_PER_USD, ModelPricing,
        RealtimePricing, RealtimeUsage, TierPricing, Usage, calculate_compute_cost_micro_usd,
        parse_usd_to_micro_usd, scale_catalog_pricing_to_credits,
    };

    fn config() -> ProptestConfig {
        ProptestConfig {
            cases: 128,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x4e65_6861_0003),
            ..ProptestConfig::default()
        }
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn compute_cost_cumulative_slicing_has_zero_rounding_drift(
            slices in prop::collection::vec(0_u64..=86_400, 1..=32),
            rate in 0_u64..=100_000_000,
        ) {
            let mut billed_seconds = 0_u64;
            let mut billed_cost = 0_u64;
            let mut total_charged = 0_u64;
            for delta in &slices {
                billed_seconds = billed_seconds.saturating_add(*delta);
                let next_total = calculate_compute_cost_micro_usd(billed_seconds, rate);
                prop_assert!(next_total >= billed_cost, "cumulative cost must be monotonic");
                total_charged = total_charged.saturating_add(next_total - billed_cost);
                billed_cost = next_total;
            }
            let total_seconds: u64 = slices.iter().copied().fold(0_u64, u64::saturating_add);
            let whole = calculate_compute_cost_micro_usd(total_seconds, rate);
            prop_assert_eq!(total_charged, whole);
            if total_seconds == 0 || rate == 0 {
                prop_assert_eq!(whole, 0);
            } else {
                // Spec-derived half-up rounding bound: |3600 * whole - total_seconds * rate| <= 1800,
                // and exact 0.5 ties round UP.
                let exact_num = u128::from(total_seconds) * u128::from(rate);
                let scaled = u128::from(whole) * 3600;
                let diff = scaled.abs_diff(exact_num);
                prop_assert!(diff <= 1800, "rounding drift exceeded 0.5 micro-USD");
                if diff == 1800 {
                    prop_assert!(scaled > exact_num, "exact half-up tie must round up");
                }
            }
            // Exact whole-hour identity.
            let hours = total_seconds / 3600;
            prop_assert_eq!(
                calculate_compute_cost_micro_usd(hours * 3600, rate),
                hours.saturating_mul(rate)
            );
        }

        #[test]
        fn compute_cost_is_monotonic_and_never_panics(
            s1 in any::<u64>(),
            s2 in any::<u64>(),
            r1 in any::<u64>(),
            r2 in any::<u64>(),
        ) {
            let (s_lo, s_hi) = if s1 <= s2 { (s1, s2) } else { (s2, s1) };
            let (r_lo, r_hi) = if r1 <= r2 { (r1, r2) } else { (r2, r1) };
            prop_assert!(
                calculate_compute_cost_micro_usd(s_lo, r_lo)
                    <= calculate_compute_cost_micro_usd(s_hi, r_lo)
            );
            prop_assert!(
                calculate_compute_cost_micro_usd(s_lo, r_lo)
                    <= calculate_compute_cost_micro_usd(s_lo, r_hi)
            );
        }

        #[test]
        fn model_pricing_calculate_invariants(
            input_rate in 0_u64..=50_000_000,
            output_rate in 0_u64..=100_000_000,
            cache_read_rate in prop::option::of(0_u64..=50_000_000),
            cache_write_rate in prop::option::of(0_u64..=60_000_000),
            reasoning_rate in prop::option::of(0_u64..=100_000_000),
            uncached_input in 0_u64..=500_000,
            cache_read in 0_u64..=500_000,
            cache_write in 0_u64..=500_000,
            output in 0_u64..=500_000,
            reasoning in 0_u64..=600_000,
            extra_input in 0_u64..=100_000,
        ) {
            let pricing = ModelPricing {
                input: input_rate,
                output: output_rate,
                cache_read: cache_read_rate,
                cache_write: cache_write_rate,
                reasoning: reasoning_rate,
                context_over_200k: None,
                audio_input_per_minute: None,
                tts_per_million_chars: None,

                web_search_per_1k: None,
                realtime: None,
            };
            let usage = Usage {
                uncached_input,
                cache_read,
                cache_write,
                output,
                reasoning,

                web_search_requests: 0,
            };
            let calc = pricing.calculate(usage);

            // Free pricing always yields zero cost and zero savings.
            let free_calc = ModelPricing::free().calculate(usage);
            prop_assert_eq!(free_calc.cost_micro_usd, 0);
            prop_assert_eq!(free_calc.cache_savings_micro_usd, 0);

            // Cache savings are positive only when cache_read tokens exist and are cheaper than input,
            // and equal the cost reduction vs billing those cache_read tokens at full input rate
            // (within 1 micro-USD of independent half-up rounding).
            let eff_cache_read = cache_read_rate.unwrap_or(input_rate);
            if cache_read == 0 || eff_cache_read >= input_rate {
                prop_assert_eq!(calc.cache_savings_micro_usd, 0);
            } else {
                let uncached_pricing = ModelPricing {
                    cache_read: Some(input_rate),
                    ..pricing.clone()
                };
                let without_discount = uncached_pricing.calculate(usage).cost_micro_usd;
                let reconstructed = calc.cost_micro_usd.saturating_add(calc.cache_savings_micro_usd);
                prop_assert!(
                    reconstructed.abs_diff(without_discount) <= 1,
                    "cache savings mismatch: discounted={} + saved={} vs uncached={}",
                    calc.cost_micro_usd,
                    calc.cache_savings_micro_usd,
                    without_discount
                );
            }

            // Increasing uncached input never decreases cost when no long-context tier switches rates.
            let larger = Usage {
                uncached_input: uncached_input.saturating_add(extra_input),
                ..usage
            };
            prop_assert!(pricing.calculate(larger).cost_micro_usd >= calc.cost_micro_usd);

            // Explicit reasoning rate equal to output rate matches None without double-counting.
            let same_reasoning = ModelPricing {
                reasoning: Some(output_rate),
                ..pricing.clone()
            };
            let no_reasoning = ModelPricing {
                reasoning: None,
                ..pricing
            };
            prop_assert_eq!(
                same_reasoning.calculate(usage),
                no_reasoning.calculate(usage)
            );
        }

        #[test]
        fn long_context_tier_switches_strictly_above_200k(
            base_in in 1_000_000_u64..=5_000_000,
            tier_delta in 1_000_000_u64..=5_000_000,
            uncached_share in 0_u64..=LONG_CONTEXT_THRESHOLD_TOKENS,
            cache_read_share in 0_u64..=LONG_CONTEXT_THRESHOLD_TOKENS,
            over in 1_u64..=200_000,
        ) {
            let tier_in = base_in + tier_delta;
            let pricing = ModelPricing {
                input: base_in,
                output: base_in,
                cache_read: Some(base_in),
                cache_write: Some(base_in),
                reasoning: None,
                context_over_200k: Some(Box::new(TierPricing {
                    input: tier_in,
                    output: tier_in,
                    cache_read: Some(tier_in),
                    cache_write: Some(tier_in),
                })),
                audio_input_per_minute: None,
                tts_per_million_chars: None,

                web_search_per_1k: None,
                realtime: None,
            };
            // Partition exactly 200k across uncached_input + cache_read + cache_write
            // so cached input tokens are proven to count toward the 200k threshold.
            let a = uncached_share.min(cache_read_share);
            let b = uncached_share.max(cache_read_share);
            let at_boundary = Usage {
                uncached_input: a,
                cache_read: b - a,
                cache_write: LONG_CONTEXT_THRESHOLD_TOKENS - b,
                ..Usage::default()
            };
            let above_boundary = Usage {
                cache_read: at_boundary.cache_read + over,
                ..at_boundary
            };
            let base_only = ModelPricing {
                context_over_200k: None,
                ..pricing.clone()
            };
            prop_assert_eq!(
                pricing.calculate(at_boundary),
                base_only.calculate(at_boundary),
                "exactly 200k combined input must stay on the base tier"
            );
            prop_assert!(
                pricing.calculate(above_boundary).cost_micro_usd
                    > base_only.calculate(above_boundary).cost_micro_usd,
                "combined input strictly above 200k must apply context_over_200k rates"
            );
        }

        #[test]
        fn parse_usd_round_trips_exact_micro_usd(
            dollars in 0_u64..=1_000_000,
            micros in 0_u64..MICRO_USD_PER_USD,
            dollar_sign in any::<bool>(),
        ) {
            let expected = dollars * MICRO_USD_PER_USD + micros;
            let prefix = if dollar_sign { "$" } else { "" };
            let formatted = format!("{prefix}{dollars}.{micros:06}");
            prop_assert_eq!(parse_usd_to_micro_usd(&formatted), Ok(expected));
            let trimmed = formatted.trim_end_matches('0');
            prop_assert_eq!(parse_usd_to_micro_usd(trimmed), Ok(expected));
        }
    }

    #[test]
    fn realtime_pricing_uses_text_audio_and_cached_rates_separately() {
        let pricing = ModelPricing {
            realtime: Some(Box::new(RealtimePricing {
                text_input_per_million: 4_000_000,
                text_output_per_million: 16_000_000,
                audio_input_per_million: 32_000_000,
                audio_output_per_million: 64_000_000,
                cached_text_input_per_million: Some(400_000),
                image_input_per_million: None,
                cached_image_input_per_million: None,
            })),
            ..ModelPricing::free()
        };
        let usage = RealtimeUsage {
            input_tokens: 1_500_000,
            output_tokens: 300_000,
            input_text_tokens: 1_000_000,
            input_audio_tokens: 500_000,
            output_text_tokens: 200_000,
            output_audio_tokens: 100_000,
            cached_input_tokens: 250_000,
            cached_text_input_tokens: 250_000,
            cached_audio_input_tokens: 0,
            cached_image_input_tokens: 0,
            image_input_tokens: 0,
        };
        let calculated = pricing.calculate_realtime(usage);
        assert_eq!(calculated.cost_micro_usd, 28_700_000);
        assert_eq!(calculated.cache_savings_micro_usd, 900_000);
        assert!(pricing.has_complete_realtime_pricing());
        assert_eq!(pricing.realtime_pricing(), pricing.realtime.as_deref());
        assert!(!pricing.is_free());
        assert_eq!(
            usage.to_usage(),
            Usage {
                uncached_input: 1_250_000,
                cache_read: 250_000,
                output: 300_000,
                ..Usage::default()
            }
        );
        let free = ModelPricing {
            realtime: Some(Box::new(RealtimePricing {
                text_input_per_million: 0,
                text_output_per_million: 0,
                audio_input_per_million: 0,
                audio_output_per_million: 0,
                cached_text_input_per_million: None,
                image_input_per_million: None,
                cached_image_input_per_million: None,
            })),
            ..ModelPricing::free()
        };
        assert!(free.is_free());
        assert!(free.has_complete_realtime_pricing());
    }

    #[test]
    fn realtime_pricing_is_additive_on_the_wire() {
        let without_realtime: ModelPricing =
            serde_json::from_value(serde_json::json!({"input": 1, "output": 2})).unwrap();
        assert_eq!(without_realtime.realtime, None);
        assert!(!without_realtime.has_complete_realtime_pricing());
        let text = serde_json::to_value(&without_realtime).unwrap();
        assert!(text.get("realtime").is_none());

        let with_realtime: ModelPricing = serde_json::from_value(serde_json::json!({
            "input": 0,
            "output": 0,
            "realtime": {
                "text_input_per_million": 4_000_000,
                "text_output_per_million": 16_000_000,
                "audio_input_per_million": 32_000_000,
                "audio_output_per_million": 64_000_000
            }
        }))
        .unwrap();
        let realtime = with_realtime
            .realtime
            .as_deref()
            .expect("complete realtime rates");
        assert_eq!(realtime.cached_text_input_per_million, None);
        assert_eq!(
            with_realtime.calculate_realtime(RealtimeUsage::default()),
            CostCalculation::default()
        );
        let scaled = scale_catalog_pricing_to_credits(&with_realtime, 720);
        let scaled_realtime = scaled.realtime.expect("scaled realtime rates");
        assert_eq!(scaled_realtime.audio_input_per_million, 23_040_000);
        assert_eq!(scaled_realtime.audio_output_per_million, 46_080_000);
    }

    #[test]
    fn realtime_cached_tokens_are_deducted_within_their_own_modality() {
        let pricing = RealtimePricing {
            text_input_per_million: 4_000_000,
            text_output_per_million: 16_000_000,
            audio_input_per_million: 32_000_000,
            audio_output_per_million: 64_000_000,
            cached_text_input_per_million: Some(400_000),
            image_input_per_million: Some(5_000_000),
            cached_image_input_per_million: Some(500_000),
        };
        // 90k of 100k audio tokens are cached, but no image token is cached:
        // cached audio must never discount the 100k fresh image tokens.
        let usage = RealtimeUsage {
            input_tokens: 300_000,
            input_text_tokens: 100_000,
            input_audio_tokens: 100_000,
            image_input_tokens: 100_000,
            cached_input_tokens: 100_000,
            cached_text_input_tokens: 10_000,
            cached_audio_input_tokens: 90_000,
            cached_image_input_tokens: 0,
            ..RealtimeUsage::default()
        };
        let calculated = pricing.calculate(usage);
        assert_eq!(
            calculated.cost_micro_usd,
            364_000 + 3_200_000 + 500_000,
            "10k cached text, 100k audio at audio rate, 100k fresh image at image rate"
        );
        assert_eq!(calculated.cache_savings_micro_usd, 36_000);
        assert_eq!(
            usage.to_usage(),
            Usage {
                uncached_input: 200_000,
                cache_read: 100_000,
                ..Usage::default()
            }
        );

        // Detailed cached image and text are each deducted; audio cache still
        // cannot spill into either.
        let usage = RealtimeUsage {
            input_tokens: 300_000,
            input_text_tokens: 100_000,
            input_audio_tokens: 100_000,
            image_input_tokens: 100_000,
            cached_input_tokens: 70_000,
            cached_text_input_tokens: 20_000,
            cached_audio_input_tokens: 0,
            cached_image_input_tokens: 50_000,
            ..RealtimeUsage::default()
        };
        let calculated = pricing.calculate(usage);
        assert_eq!(calculated.cost_micro_usd, 328_000 + 3_200_000 + 275_000);
        assert_eq!(calculated.cache_savings_micro_usd, 297_000);
    }

    #[test]
    fn realtime_total_only_cached_tokens_are_split_across_non_image_modalities() {
        let pricing = RealtimePricing {
            text_input_per_million: 4_000_000,
            text_output_per_million: 16_000_000,
            audio_input_per_million: 32_000_000,
            audio_output_per_million: 64_000_000,
            cached_text_input_per_million: Some(400_000),
            image_input_per_million: Some(5_000_000),
            cached_image_input_per_million: Some(500_000),
        };
        // Only a total cached count: allocate across text (300k) and audio
        // (100k) in proportion; the 500k fresh images get no cache discount.
        let usage = RealtimeUsage {
            input_tokens: 900_000,
            input_text_tokens: 300_000,
            input_audio_tokens: 100_000,
            image_input_tokens: 500_000,
            cached_input_tokens: 200_000,
            ..RealtimeUsage::default()
        };
        let calculated = pricing.calculate(usage);
        // 150k cached + 150k uncached text, 100k audio, 500k fresh image.
        assert_eq!(
            calculated.cost_micro_usd,
            600_000 + 60_000 + 3_200_000 + 2_500_000
        );
        assert_eq!(calculated.cache_savings_micro_usd, 540_000);

        // A total that exceeds the non-image tokens still never discounts
        // images.
        let usage = RealtimeUsage {
            input_tokens: 300_000,
            input_text_tokens: 0,
            input_audio_tokens: 0,
            image_input_tokens: 300_000,
            cached_input_tokens: 250_000,
            ..RealtimeUsage::default()
        };
        let calculated = pricing.calculate(usage);
        assert_eq!(calculated.cost_micro_usd, 1_500_000);
        assert_eq!(calculated.cache_savings_micro_usd, 0);
    }

    #[test]
    fn realtime_pricing_bills_unattributed_tokens_at_the_conservative_max_rate() {
        let pricing = RealtimePricing {
            text_input_per_million: 4_000_000,
            text_output_per_million: 16_000_000,
            audio_input_per_million: 32_000_000,
            audio_output_per_million: 64_000_000,
            cached_text_input_per_million: Some(400_000),
            image_input_per_million: None,
            cached_image_input_per_million: None,
        };
        // Provider reports only aggregate totals without text/audio breakdown.
        let totals_only = RealtimeUsage {
            input_tokens: 1_000_000,
            output_tokens: 500_000,
            ..RealtimeUsage::default()
        };
        let calc = pricing.calculate(totals_only);
        assert_eq!(calc.cost_micro_usd, 32_000_000 + 32_000_000);
        assert_eq!(calc.cache_savings_micro_usd, 0);

        // Provider reports partial breakdown (e.g., modality tokens not in text/audio):
        // 500k unattributed input bills at max(4M, 32M) = 32M; 250k unattributed output
        // bills at max(16M, 64M) = 64M.
        let partial = RealtimeUsage {
            input_tokens: 1_000_000,
            output_tokens: 500_000,
            input_text_tokens: 250_000,
            input_audio_tokens: 250_000,
            image_input_tokens: 0,
            output_text_tokens: 250_000,
            output_audio_tokens: 0,
            cached_input_tokens: 0,
            cached_text_input_tokens: 0,
            cached_audio_input_tokens: 0,
            cached_image_input_tokens: 0,
        };
        let partial_calc = pricing.calculate(partial);
        assert_eq!(
            partial_calc.cost_micro_usd,
            1_000_000 + 8_000_000 + 16_000_000 + 4_000_000 + 16_000_000
        );
    }

    #[test]
    fn realtime_image_tokens_bill_at_image_and_cached_image_rates() {
        let pricing = RealtimePricing {
            text_input_per_million: 4_000_000,
            text_output_per_million: 16_000_000,
            audio_input_per_million: 32_000_000,
            audio_output_per_million: 64_000_000,
            cached_text_input_per_million: Some(400_000),
            image_input_per_million: Some(5_000_000),
            cached_image_input_per_million: Some(500_000),
        };
        let model = ModelPricing {
            realtime: Some(Box::new(pricing.clone())),
            ..ModelPricing::free()
        };
        assert!(pricing.has_image_pricing());
        assert!(model.has_image_pricing());
        assert!(model.has_complete_realtime_pricing());
        let usage = RealtimeUsage {
            input_tokens: 200_000,
            image_input_tokens: 200_000,
            cached_input_tokens: 50_000,
            cached_image_input_tokens: 50_000,
            ..RealtimeUsage::default()
        };
        let calculated = model.calculate_realtime(usage);
        // 150k uncached * $5/M + 50k cached * $0.50/M.
        assert_eq!(calculated.cost_micro_usd, 750_000 + 25_000);
        // 50k cached * ($5/M - $0.50/M).
        assert_eq!(calculated.cache_savings_micro_usd, 225_000);
        assert_eq!(
            usage.to_usage(),
            Usage {
                uncached_input: 150_000,
                cache_read: 50_000,
                ..Usage::default()
            },
            "cached image input is cache_read and uncached image input stays in total input"
        );

        // With an image rate but no cached image rate, cached images bill at
        // the ordinary image rate and create no discount.
        let no_cached_image = RealtimePricing {
            cached_image_input_per_million: None,
            ..pricing
        };
        let calculated = no_cached_image.calculate(RealtimeUsage {
            input_tokens: 1_000_000,
            image_input_tokens: 1_000_000,
            cached_input_tokens: 250_000,
            ..RealtimeUsage::default()
        });
        assert_eq!(calculated.cost_micro_usd, 5_000_000);
        assert_eq!(calculated.cache_savings_micro_usd, 0);
    }

    #[test]
    fn legacy_realtime_rates_keep_working_and_fall_back_to_text_for_images() {
        let legacy: RealtimePricing = serde_json::from_value(serde_json::json!({
            "text_input_per_million": 4_000_000,
            "text_output_per_million": 16_000_000,
            "audio_input_per_million": 32_000_000,
            "audio_output_per_million": 64_000_000
        }))
        .expect("old realtime JSON without image fields");
        assert_eq!(legacy.image_input_per_million, None);
        assert_eq!(legacy.cached_image_input_per_million, None);
        assert!(!legacy.has_image_pricing());
        let legacy_model = ModelPricing {
            realtime: Some(Box::new(legacy.clone())),
            ..ModelPricing::free()
        };
        assert!(legacy_model.has_complete_realtime_pricing());
        assert!(!legacy_model.has_image_pricing());
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(serialized.get("image_input_per_million").is_none());
        assert!(serialized.get("cached_image_input_per_million").is_none());

        // Without an explicit image rate, image tokens bill at text input
        // rate (and cached images at cached text rate when present).
        let image_usage = RealtimeUsage {
            input_tokens: 1_000_000,
            image_input_tokens: 1_000_000,
            ..RealtimeUsage::default()
        };
        assert_eq!(legacy.calculate(image_usage).cost_micro_usd, 4_000_000);
        let cached_text = RealtimePricing {
            cached_text_input_per_million: Some(400_000),
            ..legacy
        };
        let cached = cached_text.calculate(RealtimeUsage {
            input_tokens: 1_000_000,
            image_input_tokens: 1_000_000,
            cached_input_tokens: 250_000,
            cached_image_input_tokens: 250_000,
            ..RealtimeUsage::default()
        });
        assert_eq!(cached.cost_micro_usd, 100_000 + 3_000_000);
        assert_eq!(cached.cache_savings_micro_usd, 900_000);
    }

    #[test]
    fn image_rates_are_additive_and_count_toward_free_and_credit_scaling() {
        let with_image: RealtimePricing = serde_json::from_value(serde_json::json!({
            "text_input_per_million": 0,
            "text_output_per_million": 0,
            "audio_input_per_million": 0,
            "audio_output_per_million": 0,
            "image_input_per_million": 5_000_000,
            "cached_image_input_per_million": 500_000
        }))
        .expect("image fields are additive");
        assert_eq!(with_image.image_input_per_million, Some(5_000_000));
        assert_eq!(with_image.cached_image_input_per_million, Some(500_000));
        assert!(with_image.has_image_pricing());
        assert!(!with_image.is_free());
        let model = ModelPricing {
            realtime: Some(Box::new(with_image)),
            ..ModelPricing::free()
        };
        assert!(!model.is_free());
        let scaled = scale_catalog_pricing_to_credits(&model, 720);
        let scaled_realtime = scaled.realtime.expect("scaled realtime rates");
        assert_eq!(scaled_realtime.image_input_per_million, Some(3_600_000));
        assert_eq!(
            scaled_realtime.cached_image_input_per_million,
            Some(360_000)
        );
        let explicit_zero_image = RealtimePricing {
            text_input_per_million: 0,
            text_output_per_million: 0,
            audio_input_per_million: 0,
            audio_output_per_million: 0,
            cached_text_input_per_million: None,
            image_input_per_million: Some(0),
            cached_image_input_per_million: Some(0),
        };
        assert!(explicit_zero_image.has_image_pricing());
        assert!(explicit_zero_image.is_free());
    }
}
