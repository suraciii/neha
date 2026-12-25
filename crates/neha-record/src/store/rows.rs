//! Record-row value types shared by the storage seam and its backends.

use neha::id::Id;
use neha::surface::MemberQuotaMode;
use neha::usage::{PricingStatus, ProviderScope, Usage, UsageCallKind};

/// One persisted row of the immutable Space `usage_records` ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageRecordRow {
    /// Row identifier.
    pub id: Id,
    /// Deterministic idempotency key (`{run}:{step}:{kind}:{seq}`).
    pub idempotency_key: String,
    /// UTC timestamp in microseconds since the Unix epoch.
    pub created_at: i64,
    /// UTC calendar month key (`YYYY-MM`).
    pub month_key: String,
    /// UTC calendar day key (`YYYY-MM-DD`).
    pub day_key: String,
    /// Acting User attributed for this Model call.
    pub acting_user_id: Id,
    /// Bot that made the call, if any.
    pub bot_id: Option<Id>,
    /// Snapshot of the Bot's name at call time.
    pub bot_name: Option<String>,
    /// Run identifier, if any.
    pub run_id: Option<Id>,
    /// Call kind (`chat`, `group`, `automation`, `board_task`, `subagent`, `compaction`).
    pub call_kind: UsageCallKind,
    /// Provider ownership scope (`personal`, `space`, `deployment`).
    pub provider_scope: ProviderScope,
    /// Provider identifier.
    pub provider_id: Id,
    /// Snapshot of the Provider's label at call time.
    pub provider_name: String,
    /// Snapshot of the Model's API name at call time.
    pub model_name: String,
    /// Normalized token usage.
    pub usage: Usage,
    /// Authoritative or estimated cost in integer micro-USD.
    pub cost_micro_usd: u64,
    /// Estimated prompt cache savings in integer micro-USD.
    pub cache_savings_micro_usd: u64,
    /// How `cost_micro_usd` was determined.
    pub pricing_status: PricingStatus,
    /// Whether a Deployment call's Control Plane debit has been confirmed.
    pub deployment_synced: bool,
}

/// Which credit pool one Hosted Compute ledger row was charged to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComputeBillingScope {
    /// Charged to the Deployment's Space credit through the Control Plane.
    Deployment,
    /// Recorded by a deployment with no credit balance (Local or single-Space).
    Space,
}

impl ComputeBillingScope {
    /// Stable lowercase database name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deployment => "deployment",
            Self::Space => "space",
        }
    }

    /// Parses a stored billing-scope string.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "deployment" => Some(Self::Deployment),
            "space" => Some(Self::Space),
            _ => None,
        }
    }
}

/// One persisted row of the immutable Space `compute_usage_records` ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputeUsageRecordRow {
    /// Row identifier.
    pub id: Id,
    /// Deterministic idempotency key (`compute:{space}:{session}:{slice}`).
    pub idempotency_key: String,
    /// UTC timestamp in microseconds since the Unix epoch.
    pub created_at: i64,
    /// UTC calendar month key (`YYYY-MM`).
    pub month_key: String,
    /// UTC calendar day key (`YYYY-MM-DD`).
    pub day_key: String,
    /// Owner of the Hosted Computer the session billed to.
    pub owner_user_id: Id,
    /// Hosted Computer identifier.
    pub computer_id: Id,
    /// Snapshot of the Computer's name at billing time.
    pub computer_name: String,
    /// Whether the Computer was its owner's Default Computer.
    pub is_default: bool,
    /// One live Worker control-channel session.
    pub session_id: String,
    /// Zero-based slice index inside the session.
    pub slice_index: u64,
    /// Billed seconds in this slice.
    pub duration_seconds: u64,
    /// Credit pool this row was charged to.
    pub billing_scope: ComputeBillingScope,
    /// Hourly rate the slice was billed at in micro-USD.
    pub rate_micro_usd_per_hour: u64,
    /// Authoritative charge in micro-USD.
    pub cost_micro_usd: u64,
    /// Whether the Control Plane debit for a Deployment row is confirmed.
    pub deployment_synced: bool,
}

/// Stored Space-level monthly quota policy and optional Deployment default Model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredQuotaPolicy {
    /// Default monthly Member limit on Space-provided Models (`None` = unlimited).
    pub default_monthly_limit_micro_usd: Option<u64>,
    /// Explicit Deployment hosted Model chosen as the Space default, if any.
    pub default_deployment_model: Option<Id>,
    /// Last update timestamp in microseconds.
    pub updated_at: i64,
    /// Account that last updated the policy.
    pub updated_by: Option<Id>,
}

/// Stored per-Member monthly quota override.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredMemberQuota {
    /// Target Space Member.
    pub user_id: Id,
    /// Override mode (`unlimited` or `custom`).
    pub mode: MemberQuotaMode,
    /// Explicit monthly cap when `mode == MemberQuotaMode::Custom`.
    pub monthly_limit_micro_usd: Option<u64>,
    /// Last update timestamp in microseconds.
    pub updated_at: i64,
    /// Account that last updated the override.
    pub updated_by: Id,
}

/// Aggregated ledger cost summary for one Run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunCostTotals {
    /// Sum of recorded call costs in micro-USD.
    pub cost_micro_usd: u64,
    /// Sum of recorded cache savings in micro-USD.
    pub cache_savings_micro_usd: u64,
    /// Number of unpriced calls in the Run.
    pub unpriced_calls: u64,
    /// Provider scope of the Run's calls, when recorded.
    pub provider_scope: Option<ProviderScope>,
}

/// Caller-scoped aggregated ledger cost summary for one Bot across all time,
/// the trailing 30 days, and the trailing 7 days.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BotCostTotals {
    /// Total recorded call costs in micro-USD.
    pub total_cost_micro_usd: u64,
    /// Trailing 7-day call costs in micro-USD.
    pub last_7_days_cost_micro_usd: u64,
    /// Trailing 30-day call costs in micro-USD.
    pub last_30_days_cost_micro_usd: u64,
    /// Total recorded Deployment hosted Model costs in milli-credits.
    pub total_deployment_cost_micro_usd: u64,
    /// Trailing 7-day Deployment hosted Model costs in milli-credits.
    pub last_7_days_deployment_cost_micro_usd: u64,
    /// Trailing 30-day Deployment hosted Model costs in milli-credits.
    pub last_30_days_deployment_cost_micro_usd: u64,
    /// Total recorded cache savings in micro-USD.
    pub cache_savings_micro_usd: u64,
}
