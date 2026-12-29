//! Immutable Model usage billing, Space Member monthly quotas, and
//! Deployment hosted credit enforcement.
//!
//! All cost calculation, quota evaluation, and usage aggregation rules live
//! here so the Space runtime, command handlers, and CLI read one authoritative
//! implementation.

pub use crate::store::rows::{
    ComputeBillingScope, ComputeUsageRecordRow, RunCostTotals, StoredMemberQuota,
    StoredQuotaPolicy, UsageRecordRow,
};

pub use neha::billing::{
    BoxMeterFuture, CallEstimate, DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE, QuotaRefusal,
    QuotaReservations, ReservationGuard, UsageMeter, estimate_call_reservation_micro_usd,
};
pub use neha::seam::{ComputeUsageDebit, DeploymentUsageDebit, UsageDebit};

mod meter;
mod ports;
mod quota;
mod reconcile;
mod summary;

pub use meter::RunUsageMeter;
pub use ports::{
    BillingNotifier, BoxFuture, DelegatedModels, DeploymentModelCatalog, DeploymentModelRuntime,
    DeploymentWebSearchRuntime, DeploymentWebSearchSupply, HostedComputePricing, SubjectResolver,
};
pub use quota::{
    ComputeCheckContext, ComputeRefusal, QuotaCheckContext, build_credit_summary,
    build_credit_summary_with_compute, check_and_reserve_quota, check_compute_allowed,
    check_quota_allowed, check_quota_allowed_for_model, resolve_member_quota_status,
};
pub use reconcile::{
    clear_space_unsynced, fill_bot_usage_costs, has_space_unsynced, mark_space_unsynced,
    reconcile_all_unsynced_deployment_usage, reconcile_unsynced_compute_usage,
    reconcile_unsynced_deployment_usage,
};
pub use summary::{
    MemberComputeTotals, UsageBotGroupAggregate, UsageComputeAggregate, UsageComputeDayAggregate,
    UsageComputerAggregate, UsageDayAggregate, UsageMemberAggregate, UsageModelAggregate,
    UsageModelGroupAggregate, UsageOriginAggregate, UsageSummaryAggregates, UsageSummaryQuery,
    aggregate_usage_summary, aggregate_usage_summary_from_sql, build_member_usage_rows,
    compute_totals_by_member, model_period_spend_by_member, provider_label, safe_provider_label,
    unpriced_space_models, visible_provider_id,
};

use neha::record::RunOrigin;
use neha::surface::UsagePeriod;
use neha::time::Timestamp;
use neha::usage::{ModelPricing, PricingStatus, ProviderScope, Usage, UsageCallKind};

/// Computes authoritative `(cost_micro_usd, cache_savings_micro_usd, pricing_status)`
/// for one Model call.
///
/// Deployment hosted Models always bill from the Operator's published pricing.
/// Personal and Space Models accept a gateway-reported exact cost when present,
/// then fall back to the resolved Model pricing, and otherwise record `Unpriced`.
#[must_use]
pub fn calculate_call_billing(
    scope: ProviderScope,
    pricing: Option<&ModelPricing>,
    usage: Usage,
    reported_cost_micro_usd: Option<u64>,
) -> (u64, u64, PricingStatus) {
    if scope != ProviderScope::Deployment
        && let Some(reported) = reported_cost_micro_usd
    {
        let savings = pricing.map_or(0, |rates| rates.calculate(usage).cache_savings_micro_usd);
        return (reported, savings, PricingStatus::Reported);
    }
    match pricing {
        Some(rates) => {
            let calc = rates.calculate(usage);
            (
                calc.cost_micro_usd,
                calc.cache_savings_micro_usd,
                PricingStatus::Priced,
            )
        }
        None => (0, 0, PricingStatus::Unpriced),
    }
}

/// Resolves the UTC start microsecond bound for a requested `UsagePeriod`.
#[must_use]
pub fn period_start_micros(period: UsagePeriod, now: Timestamp) -> Option<i64> {
    match period {
        UsagePeriod::Today => Some(now.utc_day_start().as_microseconds()),
        UsagePeriod::Days7 => Some(
            now.as_microseconds()
                .saturating_sub(7 * 24 * 60 * 60 * 1_000_000),
        ),
        UsagePeriod::Month => Some(now.utc_month_start().as_microseconds()),
        UsagePeriod::Days30 => Some(
            now.as_microseconds()
                .saturating_sub(30 * 24 * 60 * 60 * 1_000_000),
        ),
        UsagePeriod::All => None,
    }
}

/// Derives the `UsageCallKind` for a non-compaction Run step.
#[must_use]
pub const fn call_kind_for_run(origin: RunOrigin, is_group: bool) -> UsageCallKind {
    match origin {
        RunOrigin::User | RunOrigin::ProcessEvent => {
            if is_group {
                UsageCallKind::Group
            } else {
                UsageCallKind::Chat
            }
        }
        RunOrigin::Automation => UsageCallKind::Automation,
        RunOrigin::BoardTask => UsageCallKind::BoardTask,
        RunOrigin::Subagent | RunOrigin::SubagentDelivery => UsageCallKind::Subagent,
    }
}

/// Fail-closed sanitizer for Deployment hosted Model errors: only passes through
/// explicitly safe user-actionable codes, replacing all upstream auth/billing/
/// provider/transport errors with a generic message so Operator credentials,
/// upstream billing details, or vendor errors never leak to Space Users.
#[must_use]
pub fn sanitize_deployment_model_error(code: &str, detail: &str) -> String {
    if matches!(code, "context_too_large" | "quota" | "cancelled") {
        detail.to_owned()
    } else {
        DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE.to_owned()
    }
}
