use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::Id;
use crate::time::Timestamp;

/// Which audience a `usage_summary` query aggregates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(rename_all = "snake_case")]
pub enum UsageQueryScope {
    /// The signed-in User's own calls across Personal, Space, and Deployment Models.
    #[default]
    Me,
    /// All Space-provided calls (Space and Deployment Models; excludes Personal).
    Space,
}

/// Preset time window for usage reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(rename_all = "snake_case")]
pub enum UsagePeriod {
    /// Current UTC calendar day.
    Today,
    /// Trailing 7 days (168 hours).
    Days7,
    /// Current UTC calendar month.
    #[default]
    Month,
    /// Trailing 30 days.
    Days30,
    /// Every retained ledger row.
    All,
}

/// The parameters of `usage_summary`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(deny_unknown_fields)]
pub struct UsageSummaryRequest {
    /// Whether to aggregate the caller's own usage or Space-provided usage.
    #[serde(default)]
    pub scope: UsageQueryScope,
    /// The time window to aggregate.
    #[serde(default)]
    pub period: UsagePeriod,
    /// Which usage families to aggregate.
    #[serde(default, skip_serializing_if = "crate::usage::UsageKindFilter::is_all")]
    pub kind: crate::usage::UsageKindFilter,
    /// Optional Bot filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bot: Option<Id>,
}

/// How one Member's monthly Space-provided spending limit is configured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(rename_all = "snake_case")]
pub enum MemberQuotaMode {
    /// Inherits the Space's default monthly limit.
    #[default]
    Default,
    /// Explicitly exempt from monthly Space-provided spending limits.
    Unlimited,
    /// Uses an explicit per-Member monthly limit (including `$0` to disallow).
    Custom,
}

/// One User's current-month Space-provided quota status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct MemberQuotaStatus {
    /// Active UTC billing month (`YYYY-MM`).
    pub month_key: String,
    /// Current-month spend on Space-provided Models in micro-USD.
    pub spent_micro_usd: u64,
    /// Effective monthly limit in micro-USD, or `None` when unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit_micro_usd: Option<u64>,
    /// How this limit was resolved.
    pub mode: MemberQuotaMode,
    /// Next UTC monthly reset timestamp.
    pub resets_at: Timestamp,
    /// True when a finite positive limit has less than 20% remaining.
    pub low_quota: bool,
    /// True when `limit_micro_usd` is finite and `spent_micro_usd >= limit`.
    pub exhausted: bool,
}

/// One Account's Deployment hosted credit balance summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct AccountCreditSummary {
    /// Total granted Deployment credit in micro-USD.
    pub granted_micro_usd: u64,
    /// Total consumed Deployment spend in micro-USD.
    pub spent_micro_usd: u64,
    /// Consumed Deployment spend attributable to Hosted Compute in micro-USD.
    #[serde(default)]
    pub compute_spent_micro_usd: u64,
    /// Consumed Deployment spend attributable to Models in micro-USD.
    #[serde(default)]
    pub model_spent_micro_usd: u64,
    /// Remaining Deployment credit in micro-USD (`granted.saturating_sub(spent)`).
    pub remaining_micro_usd: u64,
    /// True when the Operator suspended this Account's hosted access.
    pub suspended: bool,
    /// True when the Operator globally paused hosted Models.
    pub global_paused: bool,
    /// True when granted > 0 and remaining is below 20% of granted.
    pub low_credit: bool,
    /// True when remaining is zero, suspended, or globally paused.
    pub exhausted: bool,
    /// The optional HTTPS or `mailto:` destination where a User asks the
    /// Operator for more Deployment credit or tops up. Absent keeps every
    /// client's existing wording without an action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub billing_support_url: Option<String>,
}

/// The answer to `quota_status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct QuotaStatusResult {
    /// The caller's current-month Space quota status.
    pub member: MemberQuotaStatus,
    /// The caller's Account Deployment hosted credit balance, when Deployment hosting is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deployment_credit: Option<AccountCreditSummary>,
    /// Whether the Space allows Members to configure Personal Providers.
    #[serde(default)]
    pub allow_personal_providers: bool,
    /// Whether the Operator paused Hosted Compute deployment-wide.
    #[serde(default)]
    pub hosted_compute_paused: bool,
}

/// Daily aggregated spend and token point for trend charts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct DailyUsagePoint {
    /// UTC calendar day (`YYYY-MM-DD`).
    pub day: String,
    /// Total cost on this day in micro-USD.
    pub cost_micro_usd: u64,
    /// Personal Provider cost on this day in micro-USD.
    pub personal_cost_micro_usd: u64,
    /// Space Provider cost on this day in micro-USD.
    pub space_cost_micro_usd: u64,
    /// Deployment Provider cost on this day in micro-USD.
    pub deployment_cost_micro_usd: u64,
    /// Hosted Compute cost on this day in micro-USD.
    #[serde(default)]
    pub compute_cost_micro_usd: u64,
    /// Billed Hosted Compute seconds on this day.
    #[serde(default)]
    pub compute_seconds: u64,
    /// Total budgeted tokens on this day.
    pub tokens: u64,
    /// Number of recorded Model calls on this day.
    pub calls: u64,
    /// Calls that lacked pricing and contributed zero cost.
    pub unpriced_calls: u64,
}

/// Usage aggregated by Provider scope and Model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct ModelUsageRow {
    /// Which Provider scope served these calls.
    pub provider_scope: crate::usage::ProviderScope,
    /// Provider identifier captured with the calls, when the caller may see it.
    ///
    /// A deleted Provider keeps its snapshot label here without exposing the
    /// identifier, and a Personal Provider is only named to its owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider_id: Option<Id>,
    /// Provider display label captured with the calls.
    pub provider_name: String,
    /// Model identifier captured with the calls.
    pub model_name: String,
    /// Number of recorded Model calls.
    pub calls: u64,
    /// Normalized token totals.
    pub usage: crate::usage::Usage,
    /// Total cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Cache savings in micro-USD.
    pub cache_savings_micro_usd: u64,
    /// Count of calls lacking pricing.
    pub unpriced_calls: u64,
}

/// Usage aggregated by Bot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct BotUsageRow {
    /// Bot identifier, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bot_id: Option<Id>,
    /// Current Bot name, or snapshotted name when deleted.
    pub bot_name: String,
    /// Whether the Bot no longer exists in the Space.
    pub deleted: bool,
    /// Distinct Run count.
    pub runs: u64,
    /// Total Model call count.
    pub calls: u64,
    /// Normalized token totals.
    pub usage: crate::usage::Usage,
    /// Total cost in micro-USD (Deployment + Space + Personal combined for legacy readers).
    pub cost_micro_usd: u64,
    /// Portion of cost attributable to Deployment hosted Models (in milli-credits).
    #[serde(default)]
    pub deployment_cost_micro_usd: u64,
    /// Calls that lacked pricing and contributed zero cost.
    pub unpriced_calls: u64,
}

/// Usage aggregated by call kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct OriginUsageRow {
    /// Call kind (`chat`, `group`, `automation`, `board_task`, `subagent`, `compaction`).
    pub kind: crate::usage::UsageCallKind,
    /// Total Model call count.
    pub calls: u64,
    /// Normalized token totals.
    pub usage: crate::usage::Usage,
    /// Total cost in micro-USD (Deployment + Space + Personal combined for legacy readers).
    pub cost_micro_usd: u64,
    /// Portion of cost attributable to Deployment hosted Models (in milli-credits).
    #[serde(default)]
    pub deployment_cost_micro_usd: u64,
    /// Calls that lacked pricing and contributed zero cost.
    pub unpriced_calls: u64,
}

/// Space-provided usage and quota state for one Space Member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct MemberUsageRow {
    /// Member identifier.
    pub user_id: Id,
    /// Member display name.
    pub display_name: String,
    /// Member Space role.
    pub role: crate::role::Role,
    /// Whether this User is no longer a Space Member (`Some(true)`).
    ///
    /// Absent for a current Member and when an older server answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub former: Option<bool>,
    /// Current-month Space-provided spend in micro-USD (used for quota enforcement).
    pub month_spent_micro_usd: u64,
    /// Selected-period Space-provided spend in micro-USD.
    pub period_spent_micro_usd: u64,
    /// Selected-period Space-owned Provider spend in micro-USD.
    pub space_cost_micro_usd: u64,
    /// Selected-period Deployment hosted Provider spend in micro-USD.
    pub deployment_cost_micro_usd: u64,
    /// Selected-period Hosted Compute spend charged to this Member in micro-USD.
    #[serde(default)]
    pub compute_cost_micro_usd: u64,
    /// Selected-period Hosted Compute billed seconds owned by this Member.
    #[serde(default)]
    pub compute_seconds: u64,
    /// Selected-period Hosted Compute sessions owned by this Member.
    #[serde(default)]
    pub compute_sessions: u64,
    /// Selected-period normalized token totals on Space-provided Models.
    pub usage: crate::usage::Usage,
    /// Selected-period call count on Space-provided Models.
    pub calls: u64,
    /// Selected-period calls that lacked pricing and contributed zero cost.
    pub unpriced_calls: u64,
    /// Quota override mode (`default`, `unlimited`, `custom`).
    pub mode: MemberQuotaMode,
    /// Effective monthly limit in micro-USD, or `None` when unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub effective_limit_micro_usd: Option<u64>,
    /// Whether this Member has reached their effective monthly limit.
    pub exhausted: bool,
}

/// One Space Model that lacks pricing while Member quotas are active.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct UnpricedModelHint {
    /// Model identifier.
    pub model_id: Id,
    /// Provider identifier.
    pub provider_id: Id,
    /// Provider display label.
    pub provider_name: String,
    /// Model identifier string.
    pub model_name: String,
}

/// The answer to `usage_summary`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct UsageSummaryResult {
    /// Query scope (`me` or `space`).
    pub scope: UsageQueryScope,
    /// Selected time period.
    pub period: UsagePeriod,
    /// Total cost in micro-USD for this query scope and period.
    pub total_cost_micro_usd: u64,
    /// Model cost in micro-USD for this query scope and period.
    #[serde(default)]
    pub model_cost_micro_usd: u64,
    /// Hosted Compute cost in micro-USD for this query scope and period.
    #[serde(default)]
    pub compute_cost_micro_usd: u64,
    /// Billed Hosted Compute seconds for this query scope and period.
    #[serde(default)]
    pub compute_seconds: u64,
    /// Distinct Hosted Compute sessions for this query scope and period.
    #[serde(default)]
    pub compute_sessions: u64,
    /// The Space's effective Hosted Compute hourly rate in micro-USD (`0` = Free).
    #[serde(default)]
    pub compute_rate_micro_usd_per_hour: u64,
    /// Whether the Operator paused Hosted Compute deployment-wide.
    #[serde(default)]
    pub hosted_compute_paused: bool,
    /// Whether Hosted Compute on this Space bills in Account Credits (`Some(true)` on
    /// multi-Space Hosted Deployments, `Some(false)` on single-Space Hosted / Local).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub compute_billed_in_credits: Option<bool>,
    /// Total prompt cache savings in micro-USD.
    pub cache_savings_micro_usd: u64,
    /// Prompt cache savings attributable to Deployment hosted Models (in milli-credits).
    #[serde(default)]
    pub deployment_cache_savings_micro_usd: u64,
    /// Normalized token totals.
    pub usage: crate::usage::Usage,
    /// Distinct Run count.
    pub run_count: u64,
    /// Total recorded Model call count.
    pub call_count: u64,
    /// Calls that lacked pricing and contributed zero cost.
    pub unpriced_calls: u64,
    /// Cost from Space-provided Models (Space + Deployment) in micro-USD.
    pub space_provided_cost_micro_usd: u64,
    /// Cost from Space-owned Providers in micro-USD.
    pub space_owned_cost_micro_usd: u64,
    /// Cost from Deployment hosted Providers in micro-USD.
    pub deployment_cost_micro_usd: u64,
    /// Cost from Personal Providers in micro-USD (always 0 for `space` scope).
    pub personal_cost_micro_usd: u64,
    /// Daily trend points, oldest first.
    pub daily: Vec<DailyUsagePoint>,
    /// Breakdown by Provider scope and Model, highest cost first.
    pub by_model: Vec<ModelUsageRow>,
    /// Breakdown by Bot, highest cost first.
    pub by_bot: Vec<BotUsageRow>,
    /// Breakdown by call kind.
    pub by_origin: Vec<OriginUsageRow>,
    /// Breakdown by Computer, highest cost first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_computer: Vec<crate::usage::ComputerUsageRow>,
    /// Breakdown by Member (populated for `space` scope).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_member: Vec<MemberUsageRow>,
    /// Space Models lacking pricing (populated for `space` scope).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unpriced_space_models: Vec<UnpricedModelHint>,
    /// Caller's current-month Space quota status (populated for `me` scope).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub my_quota: Option<MemberQuotaStatus>,
    /// The caller's Account Deployment credit balance (populated for `me` scope when active).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deployment_credit: Option<AccountCreditSummary>,
}

/// The answer to `space_quota_get`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct SpaceQuotaGetResult {
    /// Active UTC billing month (`YYYY-MM`).
    pub month_key: String,
    /// Next UTC monthly reset timestamp.
    pub resets_at: Timestamp,
    /// Space default monthly Member limit in micro-USD, or `None` when unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_monthly_limit_micro_usd: Option<u64>,
    /// Every current Space Member with their current-month spend and effective limit.
    pub members: Vec<MemberUsageRow>,
    /// Space Models lacking pricing (warning when a quota is configured).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unpriced_space_models: Vec<UnpricedModelHint>,
    /// Legacy optional credit slot; omitted for Space-scoped quota reads now that Deployment credit belongs to each Account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deployment_credit: Option<AccountCreditSummary>,
}

/// The parameters of `space_quota_default_set`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(deny_unknown_fields)]
pub struct SpaceQuotaDefaultSet {
    /// Default monthly limit in micro-USD, or `None` to remove the default cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub monthly_limit_micro_usd: Option<u64>,
}

/// The parameters of `space_quota_member_set`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(deny_unknown_fields)]
pub struct SpaceQuotaMemberSet {
    /// The Member whose override to update.
    pub user: Id,
    /// Target mode: `default` (clear override), `unlimited`, or `custom`.
    pub mode: MemberQuotaMode,
    /// Monthly limit in micro-USD; required when `mode == custom`, absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub monthly_limit_micro_usd: Option<u64>,
}
