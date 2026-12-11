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

/// The hourly rate a worker-backed Hosted Computer is billed at when the
/// deployment does not configure one: free.
pub const DEFAULT_HOSTED_COMPUTE_RATE_MICRO_USD_PER_HOUR: u64 = 0;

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

    /// Whether this scope counts toward Space Member monthly quotas.
    #[must_use]
    pub const fn is_space_provided(self) -> bool {
        matches!(self, Self::Space | Self::Deployment)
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

/// Per-million-token Model pricing in integer micro-USD (`$1.00/1M = 1_000_000`).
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

        let cost_micro_usd = round_div_million(total_numerator);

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

    /// Returns whether every token counter is zero.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.uncached_input == 0
            && self.cache_read == 0
            && self.cache_write == 0
            && self.output == 0
            && self.reasoning == 0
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
        };
        let usage = Usage {
            uncached_input: 100_000, // $0.30
            cache_read: 500_000,     // $0.15 (saves $1.35 vs $1.50 full input)
            cache_write: 200_000,    // $0.75
            output: 50_000,          // $0.75 (includes 20k reasoning)
            reasoning: 20_000,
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
        };
        let usage = Usage {
            uncached_input: 1_000_000, // $1.00
            cache_read: 0,
            cache_write: 0,
            output: 1_000_000, // 400k regular ($0.80) + 600k reasoning ($3.60) = $4.40
            reasoning: 600_000,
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
        };
        let usage = Usage {
            uncached_input: 250_000, // >200k -> $6/1M = $1.50
            cache_read: 0,
            cache_write: 0,
            output: 100_000, // $22.50/1M = $2.25
            reasoning: 0,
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

        let tier: TierPricing = serde_json::from_value(serde_json::json!({
            "input": 6_000_000,
            "output": 22_500_000,
            "future_field": null,
        }))
        .expect("a later release's TierPricing field is ignored");
        assert_eq!(tier.input, 6_000_000);
        assert_eq!(tier.output, 22_500_000);
    }
}
