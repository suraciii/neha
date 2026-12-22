//! Immutable Model usage billing, Space Member monthly quotas, and
//! Deployment hosted credit enforcement.
//!
//! All cost calculation, quota evaluation, and usage aggregation rules live
//! here so the Space runtime, command handlers, and CLI read one authoritative
//! implementation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use neha::id::Id;
use neha::record::RunOrigin;
use neha::role::Role;
use neha::surface::{
    BotUsageRow, DailyUsagePoint, MemberQuotaMode, MemberQuotaStatus, MemberUsageRow,
    ModelUsageRow, OriginUsageRow, SpaceCreditSummary, UnpricedModelHint, UsagePeriod,
    UsageQueryScope, UsageSummaryResult,
};
use neha::time::Timestamp;
use neha::usage::{
    ComputePolicy, ComputerUsageRow, ModelPricing, PricingStatus, ProviderScope, Usage,
    UsageCallKind, UsageKindFilter, format_micro_usd,
};

use crate::state::{ModelView, ProviderView, State};
use crate::store::RecordBackend;

pub use crate::store::rows::{
    ComputeBillingScope, ComputeUsageRecordRow, RunCostTotals, StoredMemberQuota,
    StoredQuotaPolicy, UsageRecordRow,
};

pub use neha::billing::{
    BoxMeterFuture, CallEstimate, DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE, QuotaRefusal,
    QuotaReservations, ReservationGuard, UsageMeter, estimate_call_reservation_micro_usd,
};
use neha::billing::{DeploymentBudget, MemberBudget};

/// Tracks Spaces whose Deployment usage debits were deferred so each Space
/// reconciles its own unsynced rows independently on its next Deployment call.
static UNSYNCED_DEPLOYMENT_SPACES: LazyLock<Mutex<HashSet<Id>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

pub fn mark_space_unsynced(space_id: Id) {
    let mut set = UNSYNCED_DEPLOYMENT_SPACES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    set.insert(space_id);
}

pub fn has_space_unsynced(space_id: Id) -> bool {
    let set = UNSYNCED_DEPLOYMENT_SPACES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    set.contains(&space_id)
}

pub fn clear_space_unsynced(space_id: Id) {
    let mut set = UNSYNCED_DEPLOYMENT_SPACES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    set.remove(&space_id);
}

/// Why a Hosted Compute admission check or a running slice refused to continue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComputeRefusal {
    /// The Operator paused Hosted Computers deployment-wide.
    Paused,
    /// The Computer owner reached their monthly Space spending limit.
    OwnerLimitExceeded {
        /// Spent so far in the active UTC month (Models + Hosted Compute).
        spent_micro_usd: u64,
        /// Effective monthly cap.
        limit_micro_usd: u64,
        /// Next UTC monthly reset timestamp.
        resets_at: Timestamp,
        /// Whether the caller is the Computer owner (only then are the amounts shown).
        for_owner: bool,
    },
    /// The Space's Deployment credit balance is exhausted.
    SpaceCreditExhausted {
        /// Total granted credit.
        granted_micro_usd: u64,
        /// Total spent credit including local unsynced debits.
        spent_micro_usd: u64,
    },
    /// The Operator suspended this Space's Deployment hosted access.
    SpaceSuspended,
    /// The Space or Control Plane store could not be read (fail-closed).
    StoreUnavailable,
}

impl ComputeRefusal {
    /// User-facing actionable message. The owner-limit wording never discloses
    /// another Member's amounts to a caller who does not own the Computer.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Paused => {
                "Hosted Computers are paused by the Deployment Operator; try again later or ask your Operator to resume them".to_owned()
            }
            Self::OwnerLimitExceeded {
                spent_micro_usd,
                limit_micro_usd,
                resets_at,
                for_owner: true,
            } => format!(
                "this Hosted Computer reached your monthly Space spending limit ({} / {}, resets {}); ask a Space Admin to raise your limit or stop the Computer",
                format_micro_usd(*spent_micro_usd),
                format_micro_usd(*limit_micro_usd),
                resets_at.date(),
            ),
            Self::OwnerLimitExceeded {
                for_owner: false, ..
            } => "this Bot's Hosted Computer has reached its owner's monthly Space spending limit; ask the Computer's owner or a Space Admin".to_owned(),
            Self::SpaceCreditExhausted {
                granted_micro_usd,
                spent_micro_usd,
            } => format!(
                "this Space's Deployment Hosted Compute credit is exhausted ({} / {}); ask your Deployment Operator for more credit or run the Bot on a Local Computer",
                format_micro_usd(*spent_micro_usd),
                format_micro_usd(*granted_micro_usd),
            ),
            Self::SpaceSuspended => {
                "this Space's Deployment Hosted Compute access is suspended by the Operator; ask your Deployment Operator or run the Bot on a Local Computer".to_owned()
            }
            Self::StoreUnavailable => {
                "cannot verify Hosted Compute spending quota right now; please try again".to_owned()
            }
        }
    }

    /// Drops any owner amounts so the refusal may be shown to another caller.
    ///
    /// The settlement tick and the Worker manager have no caller to ask: they
    /// relay a reason into a Computer's drain state and into queued Run
    /// failures that any Member using a shared Bot can read. Only an entrance
    /// that knows the acting User may show the owner's exact amounts.
    #[must_use]
    pub fn privacy_safe(self) -> Self {
        match self {
            Self::OwnerLimitExceeded {
                spent_micro_usd,
                limit_micro_usd,
                resets_at,
                ..
            } => Self::OwnerLimitExceeded {
                spent_micro_usd,
                limit_micro_usd,
                resets_at,
                for_owner: false,
            },
            other => other,
        }
    }
}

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
        RunOrigin::StandingWork => UsageCallKind::Automation,
        RunOrigin::BoardTask => UsageCallKind::BoardTask,
        RunOrigin::Subagent | RunOrigin::SubagentDelivery => UsageCallKind::Subagent,
    }
}

/// Resolves one Member's effective monthly quota status from policy, override,
/// and current-month spend.
#[must_use]
pub fn resolve_member_quota_status(
    now: Timestamp,
    policy: &StoredQuotaPolicy,
    override_row: Option<&StoredMemberQuota>,
    spent_micro_usd: u64,
) -> MemberQuotaStatus {
    let (mode, limit_micro_usd) = match override_row {
        Some(row) if row.mode == MemberQuotaMode::Unlimited => (MemberQuotaMode::Unlimited, None),
        Some(row) if row.mode == MemberQuotaMode::Custom => (
            MemberQuotaMode::Custom,
            Some(row.monthly_limit_micro_usd.unwrap_or(0)),
        ),
        _ => (
            MemberQuotaMode::Default,
            policy.default_monthly_limit_micro_usd,
        ),
    };
    let exhausted = limit_micro_usd.is_some_and(|limit| spent_micro_usd >= limit);
    let low_quota = !exhausted
        && limit_micro_usd.is_some_and(|limit| {
            limit > 0 && {
                let remaining = limit.saturating_sub(spent_micro_usd);
                u128::from(remaining).saturating_mul(5) < u128::from(limit)
            }
        });
    MemberQuotaStatus {
        month_key: now.utc_month_key(),
        spent_micro_usd,
        limit_micro_usd,
        mode,
        resets_at: now.utc_next_month_start(),
        low_quota,
        exhausted,
    }
}

/// Builds a `SpaceCreditSummary` from raw granted/spent/flag values.
#[must_use]
pub fn build_credit_summary(
    granted_micro_usd: u64,
    spent_micro_usd: u64,
    suspended: bool,
    global_paused: bool,
) -> SpaceCreditSummary {
    build_credit_summary_with_compute(
        granted_micro_usd,
        spent_micro_usd,
        0,
        suspended,
        global_paused,
    )
}

/// Builds a `SpaceCreditSummary` and splits the consumed credit into Models
/// and Hosted Compute.
#[must_use]
pub fn build_credit_summary_with_compute(
    granted_micro_usd: u64,
    spent_micro_usd: u64,
    compute_spent_micro_usd: u64,
    suspended: bool,
    global_paused: bool,
) -> SpaceCreditSummary {
    let remaining_micro_usd = granted_micro_usd.saturating_sub(spent_micro_usd);
    let exhausted = global_paused || suspended || remaining_micro_usd == 0;
    let low_credit = !exhausted
        && granted_micro_usd > 0
        && u128::from(remaining_micro_usd).saturating_mul(5) < u128::from(granted_micro_usd);
    SpaceCreditSummary {
        granted_micro_usd,
        spent_micro_usd,
        compute_spent_micro_usd: compute_spent_micro_usd.min(spent_micro_usd),
        model_spent_micro_usd: spent_micro_usd.saturating_sub(compute_spent_micro_usd),
        remaining_micro_usd,
        suspended,
        global_paused,
        low_credit,
        exhausted,
        billing_support_url: None,
    }
}

/// Inputs required to evaluate Space Member quotas, Deployment credits,
/// unpriced Space Model blocking, and active in-flight reservations.
pub struct QuotaCheckContext<'a> {
    /// Local Space store.
    pub store: &'a dyn RecordBackend,
    /// Control Plane Deployment Models seam, when hosted.
    pub delegated_models: Option<&'a Arc<dyn DelegatedModels>>,
    /// Space identifier for Control Plane Deployment credit lookups.
    pub space_id: Option<Id>,
    /// Per-Space in-flight reservation tracker, when enforced.
    pub reservations: Option<&'a Arc<QuotaReservations>>,
    /// Direct handle to this Space's Worker manager, woken when replaying
    /// deferred Deployment debits may exhaust credit for running Computers.
    pub worker_runtime: Option<&'a dyn BillingNotifier>,
    /// Ownership scope of the target Model.
    pub scope: ProviderScope,
    /// API name of the target Model, surfaced in unpriced-model refusals.
    pub model_name: &'a str,
    /// Whether the Model has configured pricing (`pricing.is_some()`, including explicit `$0`).
    pub model_priced: bool,
    /// Acting User attributed for the call.
    pub acting_user: Id,
    /// Evaluation timestamp for UTC calendar month resolution.
    pub now: Timestamp,
}

/// Checks whether a Model call is permitted right now without acquiring a
/// reservation guard (used by pre-flight gates before entering the Model loop).
pub async fn check_quota_allowed(ctx: QuotaCheckContext<'_>) -> Result<(), QuotaRefusal> {
    evaluate_quota(ctx, None).await.map(|_| ())
}

/// Checks whether a Model call is permitted right now and atomically acquires
/// an RAII [`ReservationGuard`] when a reservation tracker is attached.
pub async fn check_and_reserve_quota(
    ctx: QuotaCheckContext<'_>,
    reserve_micro_usd: u64,
) -> Result<Option<ReservationGuard>, QuotaRefusal> {
    evaluate_quota(ctx, Some(reserve_micro_usd)).await
}

async fn evaluate_quota(
    ctx: QuotaCheckContext<'_>,
    reserve_micro_usd: Option<u64>,
) -> Result<Option<ReservationGuard>, QuotaRefusal> {
    if ctx.scope == ProviderScope::Personal {
        return Ok(None);
    }
    let mut deployment_budget = None;
    if ctx.scope == ProviderScope::Deployment {
        let Some((delegated, space_id)) = ctx.delegated_models.zip(ctx.space_id) else {
            return Err(QuotaRefusal::DeploymentPaused);
        };
        let pending = ctx
            .store
            .unsynced_deployment_pending()
            .await
            .map_err(|error| {
                tracing::warn!(
                    target: "neha::billing",
                    event = "billing.unsynced_pending_read_failed",
                    %space_id,
                    error = %error,
                    "failing closed because local pending Deployment debits could not be read"
                );
                QuotaRefusal::StoreUnavailable
            })?;
        if pending || has_space_unsynced(space_id) {
            reconcile_all_unsynced_deployment_usage(
                ctx.store,
                delegated,
                space_id,
                ctx.worker_runtime,
            )
            .await;
        }
        let unsynced = ctx
            .store
            .unsynced_deployment_spend_micro_usd()
            .await
            .map_err(|error| {
                tracing::warn!(
                    target: "neha::billing",
                    event = "billing.unsynced_spend_read_failed",
                    %space_id,
                    error = %error,
                    "failing closed because local unsynced Deployment spend could not be read"
                );
                QuotaRefusal::StoreUnavailable
            })?;
        let credit = match delegated.space_credit(space_id).await {
            Ok(Some(credit)) => credit,
            Ok(None) => {
                return Err(QuotaRefusal::SpaceCreditExhausted {
                    granted_micro_usd: 0,
                    spent_micro_usd: unsynced,
                });
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::billing",
                    event = "billing.space_credit_check_failed",
                    %space_id,
                    error = %error,
                    "failing closed because Control Plane Deployment credit could not be read"
                );
                return Err(QuotaRefusal::StoreUnavailable);
            }
        };
        if credit.global_paused {
            return Err(QuotaRefusal::DeploymentPaused);
        }
        if credit.suspended {
            return Err(QuotaRefusal::SpaceCreditSuspended);
        }
        let effective_spent = credit.spent_micro_usd.saturating_add(unsynced);
        let effective_remaining = credit.remaining_micro_usd.saturating_sub(unsynced);
        if effective_remaining == 0 {
            return Err(QuotaRefusal::SpaceCreditExhausted {
                granted_micro_usd: credit.granted_micro_usd,
                spent_micro_usd: effective_spent,
            });
        }
        deployment_budget = Some(DeploymentBudget {
            granted_micro_usd: credit.granted_micro_usd,
            effective_spent_micro_usd: effective_spent,
            effective_remaining_micro_usd: effective_remaining,
        });
    }
    let policy = ctx.store.quota_policy().await.map_err(|error| {
        tracing::warn!(
            target: "neha::billing",
            event = "billing.quota_policy_read_failed",
            error = %error,
            "failing closed because Space quota policy could not be read"
        );
        QuotaRefusal::StoreUnavailable
    })?;
    let override_row = ctx
        .store
        .member_quotas()
        .await
        .map_err(|error| {
            tracing::warn!(
                target: "neha::billing",
                event = "billing.member_quotas_read_failed",
                error = %error,
                "failing closed because Space member quotas could not be read"
            );
            QuotaRefusal::StoreUnavailable
        })?
        .into_iter()
        .find(|row| row.user_id == ctx.acting_user);
    let month = ctx.now.utc_month_key();
    let spent = ctx
        .store
        .member_month_space_spend(ctx.acting_user, month.clone())
        .await
        .map_err(|error| {
            tracing::warn!(
                target: "neha::billing",
                event = "billing.member_spend_read_failed",
                error = %error,
                "failing closed because Member monthly spend could not be read"
            );
            QuotaRefusal::StoreUnavailable
        })?;
    let status = resolve_member_quota_status(ctx.now, &policy, override_row.as_ref(), spent);
    if ctx.scope == ProviderScope::Space && status.limit_micro_usd.is_some() && !ctx.model_priced {
        return Err(QuotaRefusal::UnpricedModelBlocked {
            model_name: ctx.model_name.to_owned(),
        });
    }
    if status.exhausted {
        return Err(QuotaRefusal::MemberLimitExceeded {
            spent_micro_usd: status.spent_micro_usd,
            limit_micro_usd: status.limit_micro_usd.unwrap_or(0),
            resets_at: status.resets_at,
            for_owner: true,
        });
    }
    let member_budget = status.limit_micro_usd.map(|limit| MemberBudget {
        user_id: ctx.acting_user,
        limit_micro_usd: limit,
        spent_micro_usd: status.spent_micro_usd,
        remaining_micro_usd: limit.saturating_sub(status.spent_micro_usd),
        resets_at: status.resets_at,
    });
    if let Some(tracker) = ctx.reservations {
        return tracker.check_or_reserve(deployment_budget, member_budget, reserve_micro_usd);
    }
    Ok(None)
}

/// Inputs required to admit one worker-backed Hosted Computer operation.
pub struct ComputeCheckContext<'a> {
    /// Local Space store.
    pub store: &'a dyn RecordBackend,
    /// Control Plane Deployment seam, when this Space runs under one.
    pub delegated_models: Option<&'a Arc<dyn DelegatedModels>>,
    /// Space identifier for Control Plane policy and credit lookups.
    pub space_id: Option<Id>,
    /// Owner of the Hosted Computer (whose monthly limit and credit are used).
    pub owner: Id,
    /// User whose action is being admitted.
    pub acting_user: Id,
    /// Evaluation timestamp for UTC calendar month resolution.
    pub now: Timestamp,
    /// Fixed policy for a deployment with no Control Plane seam.
    pub fixed_policy: ComputePolicy,
    /// Control Plane pricing seam of a single-Space deployment, which reads the
    /// same `host_deployment_config` as a delegated deployment but has no credit
    /// balance seam.
    pub pricing: Option<&'a dyn HostedComputePricing>,
    /// Direct handle to this Space's Worker manager, woken when replaying
    /// deferred Deployment debits may exhaust credit for running Computers.
    pub worker_runtime: Option<&'a dyn BillingNotifier>,
}

/// Checks whether a worker-backed Hosted Computer may wake or keep running.
///
/// This is the one authority every Hosted Compute entry point uses. A free
/// policy (`$0/hr`, not paused) never blocks on credit or Member limits.
pub async fn check_compute_allowed(ctx: ComputeCheckContext<'_>) -> Result<(), ComputeRefusal> {
    let policy = match ctx.delegated_models {
        Some(delegated) => {
            let Some(space_id) = ctx.space_id else {
                return Err(ComputeRefusal::StoreUnavailable);
            };
            match delegated.compute_policy(space_id).await {
                Ok(policy) => policy,
                Err(error) => {
                    tracing::warn!(
                        target: "neha::billing",
                        event = "billing.compute_policy_read_failed",
                        %space_id,
                        error = %error,
                        "failing closed because the Control Plane Hosted Compute policy could not be read"
                    );
                    return Err(ComputeRefusal::StoreUnavailable);
                }
            }
        }
        None => match ctx.pricing.zip(ctx.space_id) {
            Some((pricing, space_id)) => match pricing.compute_policy(space_id).await {
                Ok(policy) => policy,
                Err(error) => {
                    tracing::warn!(
                        target: "neha::billing",
                        event = "billing.compute_policy_read_failed",
                        %space_id,
                        error = %error,
                        "failing closed because the Control Plane Hosted Compute policy could not be read"
                    );
                    return Err(ComputeRefusal::StoreUnavailable);
                }
            },
            None => ctx.fixed_policy,
        },
    };
    if policy.paused {
        return Err(ComputeRefusal::Paused);
    }
    // A suspended Space refuses Hosted Compute even when its rate is Free: the
    // Operator's suspension governs what the Space may run, not only what it
    // pays. An absent credit summary means the Space was never suspended. A
    // Free policy still reads it here because no paid admission runs later.
    if policy.rate_micro_usd_per_hour == 0 {
        if let Some(delegated) = ctx.delegated_models {
            let Some(space_id) = ctx.space_id else {
                return Err(ComputeRefusal::StoreUnavailable);
            };
            match delegated.space_credit(space_id).await {
                Ok(Some(summary)) if summary.suspended => {
                    return Err(ComputeRefusal::SpaceSuspended);
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(
                        target: "neha::billing",
                        event = "billing.space_credit_check_failed",
                        %space_id,
                        error = %error,
                        "failing closed because Control Plane Deployment credit could not be read"
                    );
                    return Err(ComputeRefusal::StoreUnavailable);
                }
            }
        }
        return Ok(());
    }
    let member_policy = ctx.store.quota_policy().await.map_err(|error| {
        tracing::warn!(
            target: "neha::billing",
            event = "billing.quota_policy_read_failed",
            error = %error,
            "failing closed because Space quota policy could not be read for Hosted Compute"
        );
        ComputeRefusal::StoreUnavailable
    })?;
    let override_row = ctx
        .store
        .member_quotas()
        .await
        .map_err(|error| {
            tracing::warn!(
                target: "neha::billing",
                event = "billing.member_quotas_read_failed",
                error = %error,
                "failing closed because Space Member quotas could not be read for Hosted Compute"
            );
            ComputeRefusal::StoreUnavailable
        })?
        .into_iter()
        .find(|row| row.user_id == ctx.owner);
    let month = ctx.now.utc_month_key();
    let spent = ctx
        .store
        .member_month_space_spend(ctx.owner, month.clone())
        .await
        .map_err(|error| {
            tracing::warn!(
                target: "neha::billing",
                event = "billing.member_spend_read_failed",
                error = %error,
                "failing closed because Member monthly spend could not be read for Hosted Compute"
            );
            ComputeRefusal::StoreUnavailable
        })?;
    let status = resolve_member_quota_status(ctx.now, &member_policy, override_row.as_ref(), spent);
    if status.exhausted {
        return Err(ComputeRefusal::OwnerLimitExceeded {
            spent_micro_usd: status.spent_micro_usd,
            limit_micro_usd: status.limit_micro_usd.unwrap_or(0),
            resets_at: status.resets_at,
            for_owner: ctx.acting_user == ctx.owner,
        });
    }
    let Some(delegated) = ctx.delegated_models else {
        return Ok(());
    };
    let Some(space_id) = ctx.space_id else {
        return Err(ComputeRefusal::StoreUnavailable);
    };
    // Match `evaluate_quota`'s fail-closed order: replay deferred debits, read
    // the local unsynced spend, and read the Control Plane credit last. An
    // early credit snapshot would let a concurrent replay that exhausts the
    // balance still admit the Computer.
    let pending = ctx
        .store
        .unsynced_deployment_pending()
        .await
        .map_err(|error| {
            tracing::warn!(
                target: "neha::billing",
                event = "billing.unsynced_pending_read_failed",
                %space_id,
                error = %error,
                "failing closed because local pending Deployment debits could not be read"
            );
            ComputeRefusal::StoreUnavailable
        })?;
    if pending || has_space_unsynced(space_id) {
        reconcile_all_unsynced_deployment_usage(ctx.store, delegated, space_id, ctx.worker_runtime)
            .await;
    }
    let unsynced = ctx
        .store
        .unsynced_deployment_spend_micro_usd()
        .await
        .map_err(|error| {
            tracing::warn!(
                target: "neha::billing",
                event = "billing.unsynced_spend_read_failed",
                %space_id,
                error = %error,
                "failing closed because local unsynced Deployment spend could not be read"
            );
            ComputeRefusal::StoreUnavailable
        })?;
    let credit = match delegated.space_credit(space_id).await {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(
                target: "neha::billing",
                event = "billing.space_credit_check_failed",
                %space_id,
                error = %error,
                "failing closed because Control Plane Deployment credit could not be read"
            );
            return Err(ComputeRefusal::StoreUnavailable);
        }
    };
    if credit.as_ref().is_some_and(|summary| summary.suspended) {
        return Err(ComputeRefusal::SpaceSuspended);
    }
    let Some(credit) = credit else {
        // A Deployment that governs Hosted Compute prices has an
        // authoritative zero balance until credit is granted.
        return Err(ComputeRefusal::SpaceCreditExhausted {
            granted_micro_usd: 0,
            spent_micro_usd: unsynced,
        });
    };
    let effective_spent = credit.spent_micro_usd.saturating_add(unsynced);
    let effective_remaining = credit.remaining_micro_usd.saturating_sub(unsynced);
    if effective_remaining == 0 {
        return Err(ComputeRefusal::SpaceCreditExhausted {
            granted_micro_usd: credit.granted_micro_usd,
            spent_micro_usd: effective_spent,
        });
    }
    Ok(())
}

/// Finds runnable Space-owned Models (`tools == true`) that currently have no pricing configured.
#[must_use]
pub fn unpriced_space_models(state: &State) -> Vec<UnpricedModelHint> {
    let mut hints = Vec::new();
    for model in state.models.values() {
        if !model.tools {
            continue;
        }
        let Some(provider) = state.providers.get(&model.provider) else {
            continue;
        };
        if provider.owner.is_some() {
            continue;
        }
        if model.pricing.is_none() {
            hints.push(UnpricedModelHint {
                model_id: model.id,
                provider_id: provider.id,
                provider_name: provider_label(provider),
                model_name: model.name.clone(),
            });
        }
    }
    hints.sort_by(|a, b| {
        a.provider_name
            .cmp(&b.provider_name)
            .then_with(|| a.model_name.cmp(&b.model_name))
    });
    hints
}

/// Readable, credential-free display label for a Space or Personal Provider.
///
/// A friendly name wins over a catalog vendor, and an unnamed Provider
/// contributes its endpoint's host. The ledger snapshots this label, so it
/// must never carry URL credentials.
#[must_use]
pub fn provider_label(provider: &crate::state::ProviderView) -> String {
    let label = provider
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .or_else(|| {
            provider
                .vendor
                .as_deref()
                .filter(|vendor| !vendor.is_empty())
        })
        .or_else(|| {
            provider
                .metadata_vendor
                .as_deref()
                .filter(|vendor| !vendor.is_empty())
        })
        .unwrap_or(provider.base_url.as_str());
    safe_provider_label(label)
}

/// Returns a Provider label that is safe to snapshot, report, and print.
///
/// A URL or bare endpoint label (an unnamed Provider falls back to its
/// address) reduces to its host and port, so userinfo, path, query, and
/// fragment never reach the immutable ledger, a usage report, or a terminal.
/// Any other label is kept, with a recognized credential masked. Reports pass
/// historical snapshots through the same rule because those rows predate it.
#[must_use]
pub fn safe_provider_label(label: &str) -> String {
    let label = label.trim();
    // A slash in a friendly name (AC/DC) is not by itself an endpoint.
    let authority = label
        .split(['/', '\\', '?', '#'])
        .next()
        .unwrap_or_default();
    let acronym_pair = label.split_once('/').is_some_and(|(left, right)| {
        !left.is_empty()
            && !right.is_empty()
            && left
                .bytes()
                .chain(right.bytes())
                .all(|b| b.is_ascii_uppercase())
    });
    let address = label.contains("://")
        || label.starts_with("//")
        || (authority.contains(':') && authority.contains('@'))
        || (authority != label
            && (authority.contains(['.', ':', '['])
                || authority.eq_ignore_ascii_case("localhost")
                || label.contains('=')
                || (!label.contains(char::is_whitespace) && !acronym_pair)));
    if !address {
        return neha::redact::mask(label);
    }
    // Intranet authorities need not be dotted. An invalid address must not
    // fall back to the original string: its query may still be a credential.
    let candidate = if label.contains("://") {
        label.to_owned()
    } else {
        format!("https://{}", label.trim_start_matches("//"))
    };
    url::Url::parse(&candidate)
        .ok()
        .and_then(|url| {
            let host = url.host_str()?;
            Some(
                url.port()
                    .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}")),
            )
        })
        .unwrap_or_else(|| "Provider".to_owned())
}

/// Returns the Provider id a usage report may name for one ledger row.
///
/// The ledger snapshots the label with every call, while the id is a live
/// reference: it is only reported for a source the caller can still see in
/// the Space directory. A removed Personal or Space Provider keeps its
/// snapshot label, usage, and cost in history without naming an identifier
/// that no longer resolves, and a Personal Provider is never named to anyone
/// but its owner. Only Deployment Providers in the current catalog qualify.
#[must_use]
pub fn visible_provider_id(
    row: &UsageRecordRow,
    caller_id: Id,
    state: &State,
    hosted: &[crate::state::ProviderView],
) -> Option<Id> {
    visible_provider_id_for(
        row.provider_scope,
        row.provider_id,
        caller_id,
        state,
        hosted,
    )
}

fn visible_provider_id_for(
    provider_scope: ProviderScope,
    provider_id: Id,
    caller_id: Id,
    state: &State,
    hosted: &[crate::state::ProviderView],
) -> Option<Id> {
    match provider_scope {
        ProviderScope::Personal => state
            .providers
            .get(&provider_id)
            .filter(|provider| provider.owner == Some(caller_id))
            .map(|_| provider_id),
        ProviderScope::Space => state
            .providers
            .get(&provider_id)
            .filter(|provider| provider.owner.is_none())
            .map(|_| provider_id),
        ProviderScope::Deployment => hosted.iter().find(|p| p.id == provider_id).map(|p| p.id),
    }
}

/// One Member's Hosted Compute usage over a query window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemberComputeTotals {
    /// Recorded cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Billed seconds.
    pub seconds: u64,
    /// Distinct billed sessions.
    pub sessions: u64,
}

/// Filters for one SQL-aggregated `usage_summary` read.
///
/// `include_model` and `include_compute` follow the requested usage family;
/// `include_member_breakdown` is set for the Space-wide view, whose report
/// carries each Member's Model period spend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageSummaryQuery {
    /// Restrict Model rows to one Acting User (`Me` scope).
    pub acting_user: Option<Id>,
    /// Lower bound on ledger creation time, in Unix microseconds.
    pub since_micros: Option<i64>,
    /// Exclude Personal Provider rows (`Space` scope).
    pub exclude_personal: bool,
    /// Restrict Model rows to one Bot (`usage_summary` Bot filter).
    pub bot: Option<Id>,
    /// Include the Model usage family.
    pub include_model: bool,
    /// Include the Hosted Compute usage family.
    pub include_compute: bool,
    /// Include each Member's Model period spend.
    pub include_member_breakdown: bool,
}

/// SQL-aggregated Model usage for one `usage_summary` query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageModelAggregate {
    /// Model call rows in the period.
    pub calls: u64,
    /// Sum of every Model row's normalized usage.
    pub usage: Usage,
    /// Total Model cost, in micro-USD.
    pub cost_micro_usd: u64,
    /// Total prompt cache savings, in micro-USD.
    pub cache_savings_micro_usd: u64,
    /// Calls whose cost is unpriced.
    pub unpriced_calls: u64,
    /// Distinct non-null Run ids across the Model rows.
    pub runs: u64,
    /// Model calls answered by a Deployment Provider (used to decide whether
    /// the Deployment catalog is needed to resolve visible Provider ids).
    pub deployment_calls: u64,
    /// Model cost charged to Personal Providers.
    pub personal_cost_micro_usd: u64,
    /// Model cost charged to Space Providers.
    pub space_cost_micro_usd: u64,
    /// Model cost charged to Deployment Providers.
    pub deployment_cost_micro_usd: u64,
    /// Per-day Model aggregates, ordered by day key.
    pub daily: Vec<UsageDayAggregate>,
    /// Per-call-kind Model aggregates.
    pub by_origin: Vec<UsageOriginAggregate>,
    /// Per-`(provider_scope, provider_id, provider_name, model_name)` groups;
    /// the report cleans and merges Provider labels in Rust.
    pub by_model: Vec<UsageModelGroupAggregate>,
    /// Per-`(bot_id, acting_user_id)` groups for Bot folding in Rust.
    pub by_bot: Vec<UsageBotGroupAggregate>,
    /// Per-Acting-User Model period aggregates for the Space-wide view.
    pub by_member: Vec<UsageMemberAggregate>,
}

/// SQL-aggregated Model usage for one UTC day.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageDayAggregate {
    /// UTC day key (`YYYY-MM-DD`).
    pub day: String,
    /// Model calls made that day.
    pub calls: u64,
    /// Sum of `uncached_input + cache_read + cache_write + output`.
    pub tokens: u64,
    /// Calls that day whose cost is unpriced.
    pub unpriced_calls: u64,
    /// Total Model cost that day.
    pub cost_micro_usd: u64,
    /// Model cost charged to Personal Providers that day.
    pub personal_cost_micro_usd: u64,
    /// Model cost charged to Space Providers that day.
    pub space_cost_micro_usd: u64,
    /// Model cost charged to Deployment Providers that day.
    pub deployment_cost_micro_usd: u64,
}

/// SQL-aggregated Model usage for one call kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageOriginAggregate {
    /// The call kind (chat, group, automation, board task, subagent, compaction).
    pub call_kind: UsageCallKind,
    /// Calls of this kind.
    pub calls: u64,
    /// Sum of normalized usage.
    pub usage: Usage,
    /// Total cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Calls whose cost is unpriced.
    pub unpriced_calls: u64,
}

/// SQL-aggregated Model usage for one Provider snapshot and Model name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageModelGroupAggregate {
    /// Provider ownership scope.
    pub provider_scope: ProviderScope,
    /// Provider identifier.
    pub provider_id: Id,
    /// Provider label snapshot as stored on the ledger row.
    pub provider_name: String,
    /// Model API name snapshot.
    pub model_name: String,
    /// Calls in this group.
    pub calls: u64,
    /// Sum of normalized usage.
    pub usage: Usage,
    /// Total cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Total cache savings in micro-USD.
    pub cache_savings_micro_usd: u64,
    /// Calls whose cost is unpriced.
    pub unpriced_calls: u64,
}

/// SQL-aggregated Model usage for one `(bot_id, acting_user_id)` group.
///
/// Rows meet here so Rust can apply the live Bot visibility policy and fold
/// private Bots into one anonymous bucket without loading individual calls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageBotGroupAggregate {
    /// Bot identifier, if the calls belonged to a Bot.
    pub bot_id: Option<Id>,
    /// Acting User attributed to the calls.
    pub acting_user_id: Id,
    /// Earliest Bot name snapshot in this group.
    pub bot_name: Option<String>,
    /// Calls in this group.
    pub calls: u64,
    /// Sum of normalized usage.
    pub usage: Usage,
    /// Total cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Calls whose cost is unpriced.
    pub unpriced_calls: u64,
    /// Distinct non-null Run ids in this group.
    pub runs: u64,
}

/// SQL-aggregated Model period spend for one Acting User.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageMemberAggregate {
    /// The Acting User.
    pub acting_user_id: Id,
    /// Total Model cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Model cost charged to Space Providers.
    pub space_cost_micro_usd: u64,
    /// Model cost charged to Deployment Providers.
    pub deployment_cost_micro_usd: u64,
    /// Sum of normalized usage.
    pub usage: Usage,
    /// Calls in the period.
    pub calls: u64,
    /// Calls whose cost is unpriced.
    pub unpriced_calls: u64,
}

/// SQL-aggregated Hosted Compute usage for one `usage_summary` query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageComputeAggregate {
    /// Total Hosted Compute cost, in micro-USD.
    pub cost_micro_usd: u64,
    /// Total billed seconds.
    pub seconds: u64,
    /// Distinct live session identifiers across the filtered slices.
    pub sessions: u64,
    /// Per-day Hosted Compute aggregates.
    pub daily: Vec<UsageComputeDayAggregate>,
    /// Per-Compute-owner totals, including each owner's distinct sessions.
    pub by_member: HashMap<Id, MemberComputeTotals>,
    /// Per-Computer totals with the latest billing snapshot.
    pub by_computer: Vec<UsageComputerAggregate>,
}

/// SQL-aggregated Hosted Compute usage for one UTC day.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageComputeDayAggregate {
    /// UTC day key (`YYYY-MM-DD`).
    pub day: String,
    /// Hosted Compute cost that day.
    pub cost_micro_usd: u64,
    /// Billed seconds that day.
    pub seconds: u64,
}

/// SQL-aggregated Hosted Compute usage for one Computer with its latest
/// `(created_at, id)` snapshot and OR of `is_default` across the period.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageComputerAggregate {
    /// The Computer.
    pub computer_id: Id,
    /// Snapshot name from the latest billing row.
    pub computer_name: String,
    /// Snapshot owner from the latest billing row.
    pub owner_user_id: Id,
    /// Whether any billing row in the period marked a Default Computer.
    pub is_default: bool,
    /// Distinct session identifiers.
    pub sessions: u64,
    /// Total billed seconds.
    pub seconds: u64,
    /// Total cost in micro-USD.
    pub cost_micro_usd: u64,
}

/// The SQL-aggregated inputs of one `usage_summary` query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageSummaryAggregates {
    /// The Model family, present when the query included Models.
    pub model: Option<UsageModelAggregate>,
    /// The Hosted Compute family, present when the query included Compute.
    pub compute: Option<UsageComputeAggregate>,
}

/// Aggregates Hosted Compute ledger rows by Computer owner.
#[must_use]
pub fn compute_totals_by_member(
    rows: &[ComputeUsageRecordRow],
) -> HashMap<Id, MemberComputeTotals> {
    let mut totals: HashMap<Id, MemberComputeTotals> = HashMap::new();
    let mut sessions: HashMap<Id, HashSet<&str>> = HashMap::new();
    for row in rows {
        let total = totals.entry(row.owner_user_id).or_default();
        total.cost_micro_usd = total.cost_micro_usd.saturating_add(row.cost_micro_usd);
        total.seconds = total.seconds.saturating_add(row.duration_seconds);
        sessions
            .entry(row.owner_user_id)
            .or_default()
            .insert(row.session_id.as_str());
    }
    for (user, sessions) in sessions {
        if let Some(total) = totals.get_mut(&user) {
            total.sessions = sessions.len() as u64;
        }
    }
    totals
}

/// Builds the Model-only period totals consumed by [`build_member_usage_rows`].
///
/// `month_spend_by_member` already counts Hosted Compute (it is the Member
/// quota authority for both families), while the row builder adds the Compute
/// total back to the period figure. Subtracting the Compute share here keeps
/// each Member's reported period spend equal to Model + Compute.
#[must_use]
pub fn model_period_spend_by_member(
    month_spend_by_member: &HashMap<Id, u64>,
    compute_by_member: &HashMap<Id, MemberComputeTotals>,
) -> HashMap<Id, (u64, u64, u64, Usage, u64, u64)> {
    month_spend_by_member
        .iter()
        .map(|(user, spent)| {
            let compute = compute_by_member.get(user).copied().unwrap_or_default();
            (
                *user,
                (
                    spent.saturating_sub(compute.cost_micro_usd),
                    0,
                    0,
                    Usage::default(),
                    0,
                    0,
                ),
            )
        })
        .collect()
}

struct BotAccumulator {
    name: String,
    deleted: bool,
    runs: u64,
    calls: u64,
    usage: Usage,
    cost_micro_usd: u64,
    unpriced_calls: u64,
}

struct ComputerAccumulator {
    name: String,
    owner_user_id: Id,
    is_default: bool,
    sessions: u64,
    seconds: u64,
    cost_micro_usd: u64,
}

struct UsageSummaryTotals {
    model_cost_micro_usd: u64,
    cache_savings_micro_usd: u64,
    usage: Usage,
    distinct_runs: u64,
    call_count: u64,
    unpriced_calls: u64,
    space_owned_cost_micro_usd: u64,
    deployment_cost_micro_usd: u64,
    personal_cost_micro_usd: u64,
    compute_cost_micro_usd: u64,
    compute_seconds: u64,
    compute_sessions: u64,
}

struct UsageSummaryContext<'a> {
    scope: UsageQueryScope,
    period: UsagePeriod,
    state: &'a State,
    policy: &'a StoredQuotaPolicy,
    member_overrides: &'a [StoredMemberQuota],
    month_spend_by_member: &'a HashMap<Id, u64>,
    my_quota: Option<MemberQuotaStatus>,
    deployment_credit: Option<SpaceCreditSummary>,
    compute_policy: ComputePolicy,
    now: Timestamp,
}

struct UsageSummaryMaps {
    totals: UsageSummaryTotals,
    daily_map: BTreeMap<String, DailyUsagePoint>,
    model_map: HashMap<(ProviderScope, Id, String, String), ModelUsageRow>,
    bot_map: HashMap<Option<Id>, BotAccumulator>,
    origin_map: HashMap<UsageCallKind, OriginUsageRow>,
    member_period_map: HashMap<Id, (u64, u64, u64, Usage, u64, u64)>,
    compute_by_member: HashMap<Id, MemberComputeTotals>,
    computer_map: HashMap<Id, ComputerAccumulator>,
}

fn finish_usage_summary(
    context: UsageSummaryContext<'_>,
    maps: UsageSummaryMaps,
) -> UsageSummaryResult {
    let UsageSummaryContext {
        scope,
        period,
        state,
        policy,
        member_overrides,
        month_spend_by_member,
        my_quota,
        deployment_credit,
        compute_policy,
        now,
    } = context;
    let UsageSummaryMaps {
        totals,
        daily_map,
        model_map,
        bot_map,
        origin_map,
        member_period_map,
        compute_by_member,
        computer_map,
    } = maps;
    let mut by_computer: Vec<(Id, ComputerUsageRow)> = computer_map
        .into_iter()
        .map(|(computer_id, agg)| {
            let view = state.computers.get(&computer_id);
            // Only a Space-wide view needs to attribute a Computer to its
            // owner; the caller's own usage already identifies them.
            let owner = (scope == UsageQueryScope::Space)
                .then(|| state.users.get(&agg.owner_user_id))
                .flatten()
                .map(|user| (user.id, user.display_name.clone()));
            (
                computer_id,
                ComputerUsageRow {
                    computer_id: view.is_some().then_some(computer_id),
                    computer_name: view.map_or(agg.name, |view| view.name.clone()),
                    is_default: view.map_or(agg.is_default, |view| view.space),
                    deleted: view.is_none(),
                    sessions: agg.sessions,
                    seconds: agg.seconds,
                    cost_micro_usd: agg.cost_micro_usd,
                    owner_user_id: owner.as_ref().map(|(user, _)| *user),
                    owner_name: owner.map(|(_, name)| name),
                },
            )
        })
        .collect();
    // A deleted Computer hides its id but still sorts by it, so two same-named
    // deleted Computers keep one stable order.
    by_computer.sort_by(|(a_id, a), (b_id, b)| {
        b.cost_micro_usd
            .cmp(&a.cost_micro_usd)
            .then_with(|| b.seconds.cmp(&a.seconds))
            .then_with(|| a.computer_name.cmp(&b.computer_name))
            .then_with(|| a_id.cmp(b_id))
    });
    let by_computer: Vec<ComputerUsageRow> = by_computer.into_iter().map(|(_, row)| row).collect();
    let model_cost_micro_usd = totals.model_cost_micro_usd;
    let total_cost_micro_usd = model_cost_micro_usd.saturating_add(totals.compute_cost_micro_usd);

    let mut by_model: Vec<(Id, ModelUsageRow)> = model_map
        .into_iter()
        .map(|((_, provider_id, _, _), row)| (provider_id, row))
        .collect();
    // A withheld Provider id still sorts by the real one, so same-named
    // removed sources keep one stable order without exposing the id.
    by_model.sort_by(|(a_id, a), (b_id, b)| {
        b.cost_micro_usd
            .cmp(&a.cost_micro_usd)
            .then_with(|| b.usage.budgeted().cmp(&a.usage.budgeted()))
            .then_with(|| a.model_name.cmp(&b.model_name))
            .then_with(|| a.provider_name.cmp(&b.provider_name))
            .then_with(|| a.provider_scope.as_str().cmp(b.provider_scope.as_str()))
            .then_with(|| a_id.cmp(b_id))
    });
    let by_model: Vec<ModelUsageRow> = by_model.into_iter().map(|(_, row)| row).collect();

    let mut by_bot: Vec<BotUsageRow> = bot_map
        .into_iter()
        .map(|(bot_id, agg)| BotUsageRow {
            bot_id,
            bot_name: agg.name,
            deleted: agg.deleted,
            runs: agg.runs,
            calls: agg.calls,
            usage: agg.usage,
            cost_micro_usd: agg.cost_micro_usd,
            unpriced_calls: agg.unpriced_calls,
        })
        .collect();
    by_bot.sort_by(|a, b| {
        b.cost_micro_usd
            .cmp(&a.cost_micro_usd)
            .then_with(|| b.usage.budgeted().cmp(&a.usage.budgeted()))
            .then_with(|| a.bot_name.cmp(&b.bot_name))
            .then_with(|| a.bot_id.cmp(&b.bot_id))
    });

    let mut by_origin: Vec<OriginUsageRow> = origin_map.into_values().collect();
    by_origin.sort_by(|a, b| {
        b.cost_micro_usd
            .cmp(&a.cost_micro_usd)
            .then_with(|| b.calls.cmp(&a.calls))
            .then_with(|| a.kind.as_str().cmp(b.kind.as_str()))
    });

    let by_member = if scope == UsageQueryScope::Space {
        build_member_usage_rows(
            state,
            policy,
            member_overrides,
            month_spend_by_member,
            &compute_by_member,
            &member_period_map,
            now,
        )
    } else {
        Vec::new()
    };

    let unpriced = if scope == UsageQueryScope::Space {
        unpriced_space_models(state)
    } else {
        Vec::new()
    };

    UsageSummaryResult {
        scope,
        period,
        total_cost_micro_usd,
        model_cost_micro_usd,
        compute_cost_micro_usd: totals.compute_cost_micro_usd,
        compute_seconds: totals.compute_seconds,
        compute_sessions: totals.compute_sessions,
        compute_rate_micro_usd_per_hour: compute_policy.rate_micro_usd_per_hour,
        hosted_compute_paused: compute_policy.paused,
        cache_savings_micro_usd: totals.cache_savings_micro_usd,
        usage: totals.usage,
        run_count: totals.distinct_runs,
        call_count: totals.call_count,
        unpriced_calls: totals.unpriced_calls,
        space_provided_cost_micro_usd: totals
            .space_owned_cost_micro_usd
            .saturating_add(totals.deployment_cost_micro_usd),
        space_owned_cost_micro_usd: totals.space_owned_cost_micro_usd,
        deployment_cost_micro_usd: totals.deployment_cost_micro_usd,
        personal_cost_micro_usd: totals.personal_cost_micro_usd,
        daily: daily_map.into_values().collect(),
        by_model,
        by_bot,
        by_origin,
        by_computer,
        by_member,
        unpriced_space_models: unpriced,
        my_quota,
        deployment_credit,
    }
}

/// Aggregates ledger rows into a `UsageSummaryResult`.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn aggregate_usage_summary(
    scope: UsageQueryScope,
    period: UsagePeriod,
    kind: UsageKindFilter,
    caller_id: Id,
    rows: &[UsageRecordRow],
    compute_rows: &[ComputeUsageRecordRow],
    state: &State,
    hosted: &[crate::state::ProviderView],
    policy: &StoredQuotaPolicy,
    member_overrides: &[StoredMemberQuota],
    month_spend_by_member: &HashMap<Id, u64>,
    my_quota: Option<MemberQuotaStatus>,
    deployment_credit: Option<SpaceCreditSummary>,
    compute_policy: ComputePolicy,
    now: Timestamp,
) -> UsageSummaryResult {
    let mut total_cost_micro_usd = 0u64;
    let mut cache_savings_micro_usd = 0u64;
    let mut usage = Usage::default();
    let mut distinct_runs: HashSet<Id> = HashSet::new();
    let mut call_count = 0u64;
    let mut unpriced_calls = 0u64;
    let mut space_owned_cost_micro_usd = 0u64;
    let mut deployment_cost_micro_usd = 0u64;
    let mut personal_cost_micro_usd = 0u64;

    struct BotAggregate {
        name: String,
        deleted: bool,
        runs: HashSet<Id>,
        calls: u64,
        usage: Usage,
        cost_micro_usd: u64,
        unpriced_calls: u64,
    }

    let mut daily_map: BTreeMap<String, DailyUsagePoint> = BTreeMap::new();
    // The id keeps two Providers that share a name and Model apart, while the
    // snapshotted label and Model name keep each row faithful to the ledger
    // as it was written (including across a rename).
    let mut model_map: HashMap<(ProviderScope, Id, String, String), ModelUsageRow> = HashMap::new();
    let mut bot_map: HashMap<Option<Id>, BotAggregate> = HashMap::new();
    let mut origin_map: HashMap<UsageCallKind, OriginUsageRow> = HashMap::new();
    let mut member_period_map: HashMap<Id, (u64, u64, u64, Usage, u64, u64)> = HashMap::new();

    let model_rows: &[UsageRecordRow] = if kind.includes_model() { rows } else { &[] };
    for row in model_rows {
        if scope == UsageQueryScope::Space && row.provider_scope == ProviderScope::Personal {
            continue;
        }
        call_count = call_count.saturating_add(1);
        usage += row.usage;
        total_cost_micro_usd = total_cost_micro_usd.saturating_add(row.cost_micro_usd);
        cache_savings_micro_usd =
            cache_savings_micro_usd.saturating_add(row.cache_savings_micro_usd);
        if row.pricing_status == PricingStatus::Unpriced {
            unpriced_calls = unpriced_calls.saturating_add(1);
        }
        if let Some(run_id) = row.run_id {
            distinct_runs.insert(run_id);
        }
        match row.provider_scope {
            ProviderScope::Personal => {
                personal_cost_micro_usd =
                    personal_cost_micro_usd.saturating_add(row.cost_micro_usd);
            }
            ProviderScope::Space => {
                space_owned_cost_micro_usd =
                    space_owned_cost_micro_usd.saturating_add(row.cost_micro_usd);
            }
            ProviderScope::Deployment => {
                deployment_cost_micro_usd =
                    deployment_cost_micro_usd.saturating_add(row.cost_micro_usd);
            }
        }

        let day = daily_map
            .entry(row.day_key.clone())
            .or_insert_with(|| DailyUsagePoint {
                day: row.day_key.clone(),
                cost_micro_usd: 0,
                personal_cost_micro_usd: 0,
                space_cost_micro_usd: 0,
                deployment_cost_micro_usd: 0,
                compute_cost_micro_usd: 0,
                compute_seconds: 0,
                tokens: 0,
                calls: 0,
                unpriced_calls: 0,
            });
        day.cost_micro_usd = day.cost_micro_usd.saturating_add(row.cost_micro_usd);
        day.tokens = day.tokens.saturating_add(row.usage.budgeted());
        day.calls = day.calls.saturating_add(1);
        if row.pricing_status == PricingStatus::Unpriced {
            day.unpriced_calls = day.unpriced_calls.saturating_add(1);
        }
        match row.provider_scope {
            ProviderScope::Personal => {
                day.personal_cost_micro_usd = day
                    .personal_cost_micro_usd
                    .saturating_add(row.cost_micro_usd);
            }
            ProviderScope::Space => {
                day.space_cost_micro_usd =
                    day.space_cost_micro_usd.saturating_add(row.cost_micro_usd);
            }
            ProviderScope::Deployment => {
                day.deployment_cost_micro_usd = day
                    .deployment_cost_micro_usd
                    .saturating_add(row.cost_micro_usd);
            }
        }

        // A snapshot written before labels were credential-free may carry a
        // URL with userinfo or query tokens; reports scrub it on read too.
        let provider_name = safe_provider_label(&row.provider_name);
        let model_entry = model_map
            .entry((
                row.provider_scope,
                row.provider_id,
                provider_name.clone(),
                row.model_name.clone(),
            ))
            .or_insert_with(|| ModelUsageRow {
                provider_scope: row.provider_scope,
                provider_id: visible_provider_id(row, caller_id, state, hosted),
                provider_name,
                model_name: row.model_name.clone(),
                calls: 0,
                usage: Usage::default(),
                cost_micro_usd: 0,
                cache_savings_micro_usd: 0,
                unpriced_calls: 0,
            });
        model_entry.calls = model_entry.calls.saturating_add(1);
        model_entry.usage += row.usage;
        model_entry.cost_micro_usd = model_entry
            .cost_micro_usd
            .saturating_add(row.cost_micro_usd);
        model_entry.cache_savings_micro_usd = model_entry
            .cache_savings_micro_usd
            .saturating_add(row.cache_savings_micro_usd);
        if row.pricing_status == PricingStatus::Unpriced {
            model_entry.unpriced_calls = model_entry.unpriced_calls.saturating_add(1);
        }

        // In Space-wide views, never disclose the name or ID of another
        // Member's Bot that the calling Admin cannot see (`OwnerOnly` or
        // `Named` without the caller); fold those calls into one anonymous
        // aggregate bucket so totals stay exact without leaking Bot names.
        let (bot_key, fallback_label, is_deleted) = match row.bot_id {
            Some(bot_id) => match state.bots.get(&bot_id) {
                Some(bot) => {
                    if scope == UsageQueryScope::Space && !bot.access.allows(bot.owner, caller_id) {
                        (None, "Private Bots".to_owned(), false)
                    } else {
                        (Some(bot_id), bot.name.clone(), false)
                    }
                }
                None => {
                    if scope == UsageQueryScope::Space && row.acting_user_id != caller_id {
                        (None, "Private Bots".to_owned(), false)
                    } else {
                        (
                            Some(bot_id),
                            row.bot_name
                                .clone()
                                .unwrap_or_else(|| "Deleted Bot".to_owned()),
                            true,
                        )
                    }
                }
            },
            None => (None, "Unknown".to_owned(), true),
        };
        let bot_entry = bot_map.entry(bot_key).or_insert_with(|| BotAggregate {
            name: fallback_label,
            deleted: is_deleted,
            runs: HashSet::new(),
            calls: 0,
            usage: Usage::default(),
            cost_micro_usd: 0,
            unpriced_calls: 0,
        });
        if let Some(run_id) = row.run_id {
            bot_entry.runs.insert(run_id);
        }
        bot_entry.calls = bot_entry.calls.saturating_add(1);
        bot_entry.usage += row.usage;
        bot_entry.cost_micro_usd = bot_entry.cost_micro_usd.saturating_add(row.cost_micro_usd);
        if row.pricing_status == PricingStatus::Unpriced {
            bot_entry.unpriced_calls = bot_entry.unpriced_calls.saturating_add(1);
        }

        let origin_entry = origin_map
            .entry(row.call_kind)
            .or_insert_with(|| OriginUsageRow {
                kind: row.call_kind,
                calls: 0,
                usage: Usage::default(),
                cost_micro_usd: 0,
                unpriced_calls: 0,
            });
        origin_entry.calls = origin_entry.calls.saturating_add(1);
        origin_entry.usage += row.usage;
        origin_entry.cost_micro_usd = origin_entry
            .cost_micro_usd
            .saturating_add(row.cost_micro_usd);
        if row.pricing_status == PricingStatus::Unpriced {
            origin_entry.unpriced_calls = origin_entry.unpriced_calls.saturating_add(1);
        }

        if scope == UsageQueryScope::Space {
            let member = member_period_map
                .entry(row.acting_user_id)
                .or_insert_with(|| (0, 0, 0, Usage::default(), 0, 0));
            member.0 = member.0.saturating_add(row.cost_micro_usd);
            match row.provider_scope {
                ProviderScope::Space => member.1 = member.1.saturating_add(row.cost_micro_usd),
                ProviderScope::Deployment => member.2 = member.2.saturating_add(row.cost_micro_usd),
                ProviderScope::Personal => {}
            }
            member.3 += row.usage;
            member.4 = member.4.saturating_add(1);
            if row.pricing_status == PricingStatus::Unpriced {
                member.5 = member.5.saturating_add(1);
            }
        }
    }

    // Hosted Compute counts either as its own family (`Compute`) or together
    // with Models (`All`). The Model-only view keeps every compute field zero.
    let compute_rows: &[ComputeUsageRecordRow] = if kind.includes_compute() {
        compute_rows
    } else {
        &[]
    };
    let mut compute_cost_micro_usd = 0u64;
    let mut compute_seconds = 0u64;
    let mut compute_session_ids: HashSet<&str> = HashSet::new();
    let mut compute_by_member: HashMap<Id, MemberComputeTotals> = HashMap::new();
    let mut compute_member_sessions: HashMap<Id, HashSet<&str>> = HashMap::new();
    struct ComputerAggregate {
        name: String,
        snapshot_created_at: i64,
        owner_user_id: Id,
        is_default: bool,
        sessions: HashSet<String>,
        seconds: u64,
        cost_micro_usd: u64,
    }
    let mut computer_map: HashMap<Id, ComputerAggregate> = HashMap::new();
    for row in compute_rows {
        compute_cost_micro_usd = compute_cost_micro_usd.saturating_add(row.cost_micro_usd);
        compute_seconds = compute_seconds.saturating_add(row.duration_seconds);
        compute_session_ids.insert(row.session_id.as_str());
        let member = compute_by_member.entry(row.owner_user_id).or_default();
        member.cost_micro_usd = member.cost_micro_usd.saturating_add(row.cost_micro_usd);
        member.seconds = member.seconds.saturating_add(row.duration_seconds);
        compute_member_sessions
            .entry(row.owner_user_id)
            .or_default()
            .insert(row.session_id.as_str());

        let day = daily_map
            .entry(row.day_key.clone())
            .or_insert_with(|| DailyUsagePoint {
                day: row.day_key.clone(),
                cost_micro_usd: 0,
                personal_cost_micro_usd: 0,
                space_cost_micro_usd: 0,
                deployment_cost_micro_usd: 0,
                compute_cost_micro_usd: 0,
                compute_seconds: 0,
                tokens: 0,
                calls: 0,
                unpriced_calls: 0,
            });
        day.cost_micro_usd = day.cost_micro_usd.saturating_add(row.cost_micro_usd);
        day.compute_cost_micro_usd = day
            .compute_cost_micro_usd
            .saturating_add(row.cost_micro_usd);
        day.compute_seconds = day.compute_seconds.saturating_add(row.duration_seconds);

        let computer = computer_map
            .entry(row.computer_id)
            .or_insert_with(|| ComputerAggregate {
                name: row.computer_name.clone(),
                snapshot_created_at: row.created_at,
                owner_user_id: row.owner_user_id,
                is_default: row.is_default,
                sessions: HashSet::new(),
                seconds: 0,
                cost_micro_usd: 0,
            });
        if row.created_at >= computer.snapshot_created_at {
            computer.name.clone_from(&row.computer_name);
            computer.owner_user_id = row.owner_user_id;
            computer.snapshot_created_at = row.created_at;
        }
        computer.is_default = computer.is_default || row.is_default;
        computer.sessions.insert(row.session_id.clone());
        computer.seconds = computer.seconds.saturating_add(row.duration_seconds);
        computer.cost_micro_usd = computer.cost_micro_usd.saturating_add(row.cost_micro_usd);
    }
    for (user, sessions) in compute_member_sessions {
        if let Some(totals) = compute_by_member.get_mut(&user) {
            totals.sessions = sessions.len() as u64;
        }
    }
    let totals = UsageSummaryTotals {
        model_cost_micro_usd: total_cost_micro_usd,
        cache_savings_micro_usd,
        usage,
        distinct_runs: distinct_runs.len() as u64,
        call_count,
        unpriced_calls,
        space_owned_cost_micro_usd,
        deployment_cost_micro_usd,
        personal_cost_micro_usd,
        compute_cost_micro_usd,
        compute_seconds,
        compute_sessions: compute_session_ids.len() as u64,
    };
    let bot_map = bot_map
        .into_iter()
        .map(|(bot_id, agg)| {
            (
                bot_id,
                BotAccumulator {
                    name: agg.name,
                    deleted: agg.deleted,
                    runs: agg.runs.len() as u64,
                    calls: agg.calls,
                    usage: agg.usage,
                    cost_micro_usd: agg.cost_micro_usd,
                    unpriced_calls: agg.unpriced_calls,
                },
            )
        })
        .collect();
    let computer_map = computer_map
        .into_iter()
        .map(|(computer_id, agg)| {
            (
                computer_id,
                ComputerAccumulator {
                    name: agg.name,
                    owner_user_id: agg.owner_user_id,
                    is_default: agg.is_default,
                    sessions: agg.sessions.len() as u64,
                    seconds: agg.seconds,
                    cost_micro_usd: agg.cost_micro_usd,
                },
            )
        })
        .collect();
    finish_usage_summary(
        UsageSummaryContext {
            scope,
            period,
            state,
            policy,
            member_overrides,
            month_spend_by_member,
            my_quota,
            deployment_credit,
            compute_policy,
            now,
        },
        UsageSummaryMaps {
            totals,
            daily_map,
            model_map,
            bot_map,
            origin_map,
            member_period_map,
            compute_by_member,
            computer_map,
        },
    )
}

/// Aggregates SQL-pushed `usage_summary` groups into a `UsageSummaryResult`.
///
/// The SQL layer has summed every dimension; this function only cleans and
/// merges Provider labels, folds private Bots through live Hot visibility, and
/// finishes the Member, Computer, and ordering rules.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn aggregate_usage_summary_from_sql(
    scope: UsageQueryScope,
    period: UsagePeriod,
    kind: UsageKindFilter,
    caller_id: Id,
    aggregates: &UsageSummaryAggregates,
    state: &State,
    hosted: &[crate::state::ProviderView],
    policy: &StoredQuotaPolicy,
    member_overrides: &[StoredMemberQuota],
    month_spend_by_member: &HashMap<Id, u64>,
    my_quota: Option<MemberQuotaStatus>,
    deployment_credit: Option<SpaceCreditSummary>,
    compute_policy: ComputePolicy,
    now: Timestamp,
) -> UsageSummaryResult {
    let model = if kind.includes_model() {
        aggregates.model.as_ref()
    } else {
        None
    };
    let compute = if kind.includes_compute() {
        aggregates.compute.as_ref()
    } else {
        None
    };

    let mut daily_map: BTreeMap<String, DailyUsagePoint> = BTreeMap::new();
    let mut model_map: HashMap<(ProviderScope, Id, String, String), ModelUsageRow> = HashMap::new();
    let mut bot_map: HashMap<Option<Id>, BotAccumulator> = HashMap::new();
    let mut origin_map: HashMap<UsageCallKind, OriginUsageRow> = HashMap::new();
    let mut member_period_map: HashMap<Id, (u64, u64, u64, Usage, u64, u64)> = HashMap::new();
    let mut compute_by_member: HashMap<Id, MemberComputeTotals> = HashMap::new();
    let mut computer_map: HashMap<Id, ComputerAccumulator> = HashMap::new();
    let mut totals = UsageSummaryTotals {
        model_cost_micro_usd: 0,
        cache_savings_micro_usd: 0,
        usage: Usage::default(),
        distinct_runs: 0,
        call_count: 0,
        unpriced_calls: 0,
        space_owned_cost_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        personal_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
    };

    if let Some(model) = model {
        totals.model_cost_micro_usd = model.cost_micro_usd;
        totals.cache_savings_micro_usd = model.cache_savings_micro_usd;
        totals.usage = model.usage;
        totals.distinct_runs = model.runs;
        totals.call_count = model.calls;
        totals.unpriced_calls = model.unpriced_calls;
        totals.personal_cost_micro_usd = model.personal_cost_micro_usd;
        totals.space_owned_cost_micro_usd = model.space_cost_micro_usd;
        totals.deployment_cost_micro_usd = model.deployment_cost_micro_usd;

        for point in &model.daily {
            daily_map.insert(
                point.day.clone(),
                DailyUsagePoint {
                    day: point.day.clone(),
                    cost_micro_usd: point.cost_micro_usd,
                    personal_cost_micro_usd: point.personal_cost_micro_usd,
                    space_cost_micro_usd: point.space_cost_micro_usd,
                    deployment_cost_micro_usd: point.deployment_cost_micro_usd,
                    compute_cost_micro_usd: 0,
                    compute_seconds: 0,
                    tokens: point.tokens,
                    calls: point.calls,
                    unpriced_calls: point.unpriced_calls,
                },
            );
        }

        for group in &model.by_origin {
            origin_map.insert(
                group.call_kind,
                OriginUsageRow {
                    kind: group.call_kind,
                    calls: group.calls,
                    usage: group.usage,
                    cost_micro_usd: group.cost_micro_usd,
                    unpriced_calls: group.unpriced_calls,
                },
            );
        }

        for group in &model.by_model {
            let provider_name = safe_provider_label(&group.provider_name);
            let model_entry = model_map
                .entry((
                    group.provider_scope,
                    group.provider_id,
                    provider_name.clone(),
                    group.model_name.clone(),
                ))
                .or_insert_with(|| ModelUsageRow {
                    provider_scope: group.provider_scope,
                    provider_id: visible_provider_id_for(
                        group.provider_scope,
                        group.provider_id,
                        caller_id,
                        state,
                        hosted,
                    ),
                    provider_name,
                    model_name: group.model_name.clone(),
                    calls: 0,
                    usage: Usage::default(),
                    cost_micro_usd: 0,
                    cache_savings_micro_usd: 0,
                    unpriced_calls: 0,
                });
            model_entry.calls = model_entry.calls.saturating_add(group.calls);
            model_entry.usage += group.usage;
            model_entry.cost_micro_usd = model_entry
                .cost_micro_usd
                .saturating_add(group.cost_micro_usd);
            model_entry.cache_savings_micro_usd = model_entry
                .cache_savings_micro_usd
                .saturating_add(group.cache_savings_micro_usd);
            model_entry.unpriced_calls = model_entry
                .unpriced_calls
                .saturating_add(group.unpriced_calls);
        }

        for group in &model.by_bot {
            let (bot_key, fallback_label, is_deleted) = match group.bot_id {
                Some(bot_id) => match state.bots.get(&bot_id) {
                    Some(bot) => {
                        if scope == UsageQueryScope::Space
                            && !bot.access.allows(bot.owner, caller_id)
                        {
                            (None, "Private Bots".to_owned(), false)
                        } else {
                            (Some(bot_id), bot.name.clone(), false)
                        }
                    }
                    None => {
                        if scope == UsageQueryScope::Space && group.acting_user_id != caller_id {
                            (None, "Private Bots".to_owned(), false)
                        } else {
                            (
                                Some(bot_id),
                                group
                                    .bot_name
                                    .clone()
                                    .unwrap_or_else(|| "Deleted Bot".to_owned()),
                                true,
                            )
                        }
                    }
                },
                None => (None, "Unknown".to_owned(), true),
            };
            let bot_entry = bot_map.entry(bot_key).or_insert_with(|| BotAccumulator {
                name: fallback_label,
                deleted: is_deleted,
                runs: 0,
                calls: 0,
                usage: Usage::default(),
                cost_micro_usd: 0,
                unpriced_calls: 0,
            });
            bot_entry.runs = bot_entry.runs.saturating_add(group.runs);
            bot_entry.calls = bot_entry.calls.saturating_add(group.calls);
            bot_entry.usage += group.usage;
            bot_entry.cost_micro_usd = bot_entry
                .cost_micro_usd
                .saturating_add(group.cost_micro_usd);
            bot_entry.unpriced_calls = bot_entry
                .unpriced_calls
                .saturating_add(group.unpriced_calls);
        }

        if scope == UsageQueryScope::Space {
            for group in &model.by_member {
                member_period_map.insert(
                    group.acting_user_id,
                    (
                        group.cost_micro_usd,
                        group.space_cost_micro_usd,
                        group.deployment_cost_micro_usd,
                        group.usage,
                        group.calls,
                        group.unpriced_calls,
                    ),
                );
            }
        }
    }

    if let Some(compute) = compute {
        totals.compute_cost_micro_usd = compute.cost_micro_usd;
        totals.compute_seconds = compute.seconds;
        totals.compute_sessions = compute.sessions;
        compute_by_member = compute.by_member.clone();
        for point in &compute.daily {
            let day = daily_map
                .entry(point.day.clone())
                .or_insert_with(|| DailyUsagePoint {
                    day: point.day.clone(),
                    cost_micro_usd: 0,
                    personal_cost_micro_usd: 0,
                    space_cost_micro_usd: 0,
                    deployment_cost_micro_usd: 0,
                    compute_cost_micro_usd: 0,
                    compute_seconds: 0,
                    tokens: 0,
                    calls: 0,
                    unpriced_calls: 0,
                });
            day.cost_micro_usd = day.cost_micro_usd.saturating_add(point.cost_micro_usd);
            day.compute_cost_micro_usd = day
                .compute_cost_micro_usd
                .saturating_add(point.cost_micro_usd);
            day.compute_seconds = day.compute_seconds.saturating_add(point.seconds);
        }
        for computer in &compute.by_computer {
            computer_map.insert(
                computer.computer_id,
                ComputerAccumulator {
                    name: computer.computer_name.clone(),
                    owner_user_id: computer.owner_user_id,
                    is_default: computer.is_default,
                    sessions: computer.sessions,
                    seconds: computer.seconds,
                    cost_micro_usd: computer.cost_micro_usd,
                },
            );
        }
    }

    finish_usage_summary(
        UsageSummaryContext {
            scope,
            period,
            state,
            policy,
            member_overrides,
            month_spend_by_member,
            my_quota,
            deployment_credit,
            compute_policy,
            now,
        },
        UsageSummaryMaps {
            totals,
            daily_map,
            model_map,
            bot_map,
            origin_map,
            member_period_map,
            compute_by_member,
            computer_map,
        },
    )
}

/// Builds Space Member usage + quota rows for both `usage_summary(space)` and `space_quota_get`.
#[must_use]
pub fn build_member_usage_rows(
    state: &State,
    policy: &StoredQuotaPolicy,
    member_overrides: &[StoredMemberQuota],
    month_spend_by_member: &HashMap<Id, u64>,
    compute_by_member: &HashMap<Id, MemberComputeTotals>,
    period_by_member: &HashMap<Id, (u64, u64, u64, Usage, u64, u64)>,
    now: Timestamp,
) -> Vec<MemberUsageRow> {
    let overrides: HashMap<Id, &StoredMemberQuota> = member_overrides
        .iter()
        .map(|row| (row.user_id, row))
        .collect();
    let mut rows = Vec::new();
    for user in state.users.values() {
        let month_spent = month_spend_by_member.get(&user.id).copied().unwrap_or(0);
        let (period_spent, space_cost, dep_cost, member_usage, calls, unpriced_calls) =
            period_by_member
                .get(&user.id)
                .copied()
                .unwrap_or((0, 0, 0, Usage::default(), 0, 0));
        let compute = compute_by_member.get(&user.id).copied().unwrap_or_default();
        let status =
            resolve_member_quota_status(now, policy, overrides.get(&user.id).copied(), month_spent);
        rows.push(MemberUsageRow {
            user_id: user.id,
            display_name: user.display_name.clone(),
            role: user.role,
            former: None,
            month_spent_micro_usd: month_spent,
            period_spent_micro_usd: period_spent.saturating_add(compute.cost_micro_usd),
            space_cost_micro_usd: space_cost,
            deployment_cost_micro_usd: dep_cost,
            compute_cost_micro_usd: compute.cost_micro_usd,
            compute_seconds: compute.seconds,
            compute_sessions: compute.sessions,
            usage: member_usage,
            calls,
            unpriced_calls,
            mode: status.mode,
            effective_limit_micro_usd: status.limit_micro_usd,
            exhausted: status.exhausted,
        });
    }
    // Also surface former members who had spend in the selected period so totals reconcile.
    let mut former_members: Vec<Id> = period_by_member.keys().copied().collect();
    for uid in compute_by_member.keys() {
        if !period_by_member.contains_key(uid) {
            former_members.push(*uid);
        }
    }
    for uid in former_members {
        if state.users.contains_key(&uid) {
            continue;
        }
        let month_spent = month_spend_by_member.get(&uid).copied().unwrap_or(0);
        let (period_spent, space_cost, dep_cost, member_usage, calls, unpriced_calls) =
            period_by_member
                .get(&uid)
                .copied()
                .unwrap_or((0, 0, 0, Usage::default(), 0, 0));
        let compute = compute_by_member.get(&uid).copied().unwrap_or_default();
        rows.push(MemberUsageRow {
            user_id: uid,
            display_name: "Former member".to_owned(),
            role: Role::Member,
            former: Some(true),
            month_spent_micro_usd: month_spent,
            period_spent_micro_usd: period_spent.saturating_add(compute.cost_micro_usd),
            space_cost_micro_usd: space_cost,
            deployment_cost_micro_usd: dep_cost,
            compute_cost_micro_usd: compute.cost_micro_usd,
            compute_seconds: compute.seconds,
            compute_sessions: compute.sessions,
            usage: member_usage,
            calls,
            unpriced_calls,
            mode: MemberQuotaMode::Default,
            effective_limit_micro_usd: None,
            exhausted: false,
        });
    }
    rows.sort_by(|a, b| {
        b.month_spent_micro_usd
            .cmp(&a.month_spent_micro_usd)
            .then_with(|| a.display_name.cmp(&b.display_name))
            .then_with(|| a.user_id.cmp(&b.user_id))
    });
    rows
}

/// Concrete `UsageMeter` bound to one Run, review call, compaction context, or
/// lightweight assist call.
pub struct RunUsageMeter {
    store: Arc<dyn RecordBackend>,
    clock: Arc<dyn crate::clock::Clock>,
    delegated_models: Option<Arc<dyn DelegatedModels>>,
    space_id: Option<Id>,
    reservations: Option<Arc<QuotaReservations>>,
    worker_runtime: Option<Weak<dyn BillingNotifier>>,
    acting_user_id: Id,
    bot_id: Option<Id>,
    bot_name: Option<String>,
    run_id: Option<Id>,
    call_kind: UsageCallKind,
    scope: ProviderScope,
    provider_id: Id,
    provider_name: String,
    model_id: Id,
    model_name: String,
    pricing: Option<ModelPricing>,
    sequence: Arc<AtomicU64>,
}

impl RunUsageMeter {
    /// Builds a meter for one Run's Model calls.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        store: Arc<dyn RecordBackend>,
        clock: Arc<dyn crate::clock::Clock>,
        delegated_models: Option<Arc<dyn DelegatedModels>>,
        space_id: Option<Id>,
        acting_user_id: Id,
        bot_id: Id,
        bot_name: String,
        run_id: Id,
        call_kind: UsageCallKind,
        scope: ProviderScope,
        provider_id: Id,
        provider_name: String,
        model_id: Id,
        model_name: String,
        pricing: Option<ModelPricing>,
    ) -> Self {
        Self {
            store,
            clock,
            delegated_models,
            space_id,
            reservations: None,
            worker_runtime: None,
            acting_user_id,
            bot_id: Some(bot_id),
            bot_name: Some(bot_name),
            run_id: Some(run_id),
            call_kind,
            scope,
            provider_id,
            provider_name,
            model_id,
            model_name,
            pricing,
            sequence: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Builds a meter for one lightweight assist call outside a Run.
    ///
    /// `bot` carries the acting User's Primary Bot attribution when one exists,
    /// and the ledger row has no `run_id`. The call uses the existing
    /// `UsageCallKind::Review` kind and the same quota admission, cost
    /// calculation, and ledger row as a Run Model call.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn assist(
        store: Arc<dyn RecordBackend>,
        clock: Arc<dyn crate::clock::Clock>,
        delegated_models: Option<Arc<dyn DelegatedModels>>,
        space_id: Option<Id>,
        acting_user_id: Id,
        bot: Option<(Id, String)>,
        scope: ProviderScope,
        provider_id: Id,
        provider_name: String,
        model_id: Id,
        model_name: String,
        pricing: Option<ModelPricing>,
    ) -> Self {
        let (bot_id, bot_name) = match bot {
            Some((id, name)) => (Some(id), Some(name)),
            None => (None, None),
        };
        Self {
            store,
            clock,
            delegated_models,
            space_id,
            reservations: None,
            worker_runtime: None,
            acting_user_id,
            bot_id,
            bot_name,
            run_id: None,
            call_kind: UsageCallKind::Review,
            scope,
            provider_id,
            provider_name,
            model_id,
            model_name,
            pricing,
            sequence: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Attaches the Space runtime's in-flight reservation tracker.
    #[must_use]
    pub fn with_reservations(mut self, reservations: Arc<QuotaReservations>) -> Self {
        self.reservations = Some(reservations);
        self
    }

    /// Attaches this Space's Worker manager so Model debits wake running
    /// Hosted Computers directly without a global registry.
    #[must_use]
    pub fn with_billing_notifier(mut self, worker_runtime: Weak<dyn BillingNotifier>) -> Self {
        self.worker_runtime = Some(worker_runtime);
        self
    }

    fn worker_runtime(&self) -> Option<Arc<dyn BillingNotifier>> {
        self.worker_runtime.as_ref().and_then(Weak::upgrade)
    }

    /// Clones this meter for one Auto review call, priced as the reviewer
    /// Model and Provider rather than the Run's own.
    #[must_use]
    pub fn for_review(
        &self,
        scope: ProviderScope,
        provider_id: Id,
        provider_name: String,
        model_id: Id,
        model_name: String,
        pricing: Option<ModelPricing>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store: Arc::clone(&self.store),
            clock: Arc::clone(&self.clock),
            delegated_models: self.delegated_models.clone(),
            space_id: self.space_id,
            reservations: self.reservations.clone(),
            worker_runtime: self.worker_runtime.clone(),
            acting_user_id: self.acting_user_id,
            bot_id: self.bot_id,
            bot_name: self.bot_name.clone(),
            run_id: self.run_id,
            call_kind: UsageCallKind::Review,
            scope,
            provider_id,
            provider_name,
            model_id,
            model_name,
            pricing,
            sequence: Arc::clone(&self.sequence),
        })
    }

    /// Clones this meter with `UsageCallKind::Compaction` for silent compaction calls.
    #[must_use]
    pub fn for_compaction(&self) -> Arc<Self> {
        Arc::new(Self {
            store: Arc::clone(&self.store),
            clock: Arc::clone(&self.clock),
            delegated_models: self.delegated_models.clone(),
            space_id: self.space_id,
            reservations: self.reservations.clone(),
            worker_runtime: self.worker_runtime.clone(),
            acting_user_id: self.acting_user_id,
            bot_id: self.bot_id,
            bot_name: self.bot_name.clone(),
            run_id: self.run_id,
            call_kind: UsageCallKind::Compaction,
            scope: self.scope,
            provider_id: self.provider_id,
            provider_name: self.provider_name.clone(),
            model_id: self.model_id,
            model_name: self.model_name.clone(),
            pricing: self.pricing.clone(),
            sequence: Arc::clone(&self.sequence),
        })
    }

    /// Builds a meter for one lightweight audio transcription call outside a Run.
    ///
    /// The ledger row uses `UsageCallKind::Transcribe`, attributes the acting
    /// User only, and carries no `run_id` or Bot. The caller records the
    /// outcome with [`Self::record_transcription_attempt`].
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn transcribe(
        store: Arc<dyn RecordBackend>,
        clock: Arc<dyn crate::clock::Clock>,
        delegated_models: Option<Arc<dyn DelegatedModels>>,
        space_id: Option<Id>,
        acting_user_id: Id,
        scope: ProviderScope,
        provider_id: Id,
        provider_name: String,
        model_id: Id,
        model_name: String,
        pricing: Option<ModelPricing>,
    ) -> Self {
        Self {
            store,
            clock,
            delegated_models,
            space_id,
            reservations: None,
            worker_runtime: None,
            acting_user_id,
            bot_id: None,
            bot_name: None,
            run_id: None,
            call_kind: UsageCallKind::Transcribe,
            scope,
            provider_id,
            provider_name,
            model_id,
            model_name,
            pricing,
            sequence: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Builds a meter for one lightweight speech synthesis call outside a Run.
    ///
    /// The ledger row uses `UsageCallKind::Speech`, attributes the acting
    /// User, and carries no `run_id`; [`Self::with_bot`] names the Bot whose
    /// reply is read aloud. The caller records the outcome with
    /// [`Self::record_speech_attempt`].
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn speech(
        store: Arc<dyn RecordBackend>,
        clock: Arc<dyn crate::clock::Clock>,
        delegated_models: Option<Arc<dyn DelegatedModels>>,
        space_id: Option<Id>,
        acting_user_id: Id,
        scope: ProviderScope,
        provider_id: Id,
        provider_name: String,
        model_id: Id,
        model_name: String,
        pricing: Option<ModelPricing>,
    ) -> Self {
        Self {
            store,
            clock,
            delegated_models,
            space_id,
            reservations: None,
            worker_runtime: None,
            acting_user_id,
            bot_id: None,
            bot_name: None,
            run_id: None,
            call_kind: UsageCallKind::Speech,
            scope,
            provider_id,
            provider_name,
            model_id,
            model_name,
            pricing,
            sequence: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Attributes this meter's ledger rows to one Bot, such as the Bot whose
    /// reply a speech synthesis call reads aloud.
    #[must_use]
    pub fn with_bot(mut self, bot_id: Id, bot_name: String) -> Self {
        self.bot_id = Some(bot_id);
        self.bot_name = Some(bot_name);
        self
    }

    /// Records one transcription attempt, always writing a ledger row.
    ///
    /// Unlike chat calls, a transcription can bill nothing (an unpriced Model,
    /// or a Provider that reported neither tokens nor duration) and still has
    /// to leave evidence of the attempt in the ledger. The audio duration is
    /// billed at [`ModelPricing::audio_input_per_minute`] on top of any token
    /// cost; a gateway-reported exact cost replaces both, and Deployment
    /// Models always bill from the Operator's published pricing.
    pub async fn record_transcription_attempt(
        &self,
        attempt: u32,
        usage: Usage,
        audio_milliseconds: u64,
        reported_cost_micro_usd: Option<u64>,
    ) {
        let (cost_micro_usd, cache_savings_micro_usd, pricing_status) =
            calculate_transcription_billing(
                self.scope,
                self.pricing.as_ref(),
                usage,
                audio_milliseconds,
                reported_cost_micro_usd,
            );
        self.write_usage_row(
            attempt,
            usage,
            cost_micro_usd,
            cache_savings_micro_usd,
            pricing_status,
        )
        .await;
    }

    /// Records one speech synthesis attempt, always writing a ledger row.
    ///
    /// A streaming reply is written to the ledger as soon as it starts, so the
    /// call has no token usage to report yet: the input `text_chars` bill at
    /// [`ModelPricing::tts_per_million_chars`] on top of any token cost, and a
    /// row is written even when both cost nothing. A gateway-reported exact
    /// cost replaces both, and Deployment Models always bill from the
    /// Operator's published pricing.
    pub async fn record_speech_attempt(
        &self,
        attempt: u32,
        text_chars: u64,
        usage: Usage,
        reported_cost_micro_usd: Option<u64>,
    ) {
        let (cost_micro_usd, cache_savings_micro_usd, pricing_status) = calculate_speech_billing(
            self.scope,
            self.pricing.as_ref(),
            usage,
            text_chars,
            reported_cost_micro_usd,
        );
        self.write_usage_row(
            attempt,
            usage,
            cost_micro_usd,
            cache_savings_micro_usd,
            pricing_status,
        )
        .await;
    }

    /// Writes one immutable ledger row and runs its notifications and
    /// Deployment debit.
    async fn write_usage_row(
        &self,
        attempt: u32,
        usage: Usage,
        cost_micro_usd: u64,
        cache_savings_micro_usd: u64,
        pricing_status: PricingStatus,
    ) {
        let seq = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let now = self.clock.now();
        // Include the retry attempt index and a fresh per-attempt UUID
        // alongside the Run id (or the stable `assist` prefix for a call
        // outside a Run), call_kind, and sequence so every upstream attempt
        // (including retries, resumed Runs, mid-run compactions, assist calls,
        // and transcriptions) persists its own immutable row without
        // colliding, while Control Plane reconciliation reuses this exact key.
        let attempt_id = Id::new();
        let idempotency_key = match self.run_id {
            Some(run_id) => format!(
                "{}:{}:{}:a{}:{}",
                run_id,
                self.call_kind.as_str(),
                seq,
                attempt,
                attempt_id
            ),
            None => format!(
                "assist:{}:{}:a{}:{}",
                self.call_kind.as_str(),
                seq,
                attempt,
                attempt_id
            ),
        };
        let row_id = Id::new();
        let is_deployment = self.scope == ProviderScope::Deployment;
        let row = UsageRecordRow {
            id: row_id,
            idempotency_key: idempotency_key.clone(),
            created_at: now.as_microseconds(),
            month_key: now.utc_month_key(),
            day_key: now.date(),
            acting_user_id: self.acting_user_id,
            bot_id: self.bot_id,
            bot_name: self.bot_name.clone(),
            run_id: self.run_id,
            call_kind: self.call_kind,
            provider_scope: self.scope,
            provider_id: self.provider_id,
            provider_name: self.provider_name.clone(),
            model_name: self.model_name.clone(),
            usage,
            cost_micro_usd,
            cache_savings_micro_usd,
            pricing_status,
            deployment_synced: !is_deployment,
        };
        // Persist the Space ledger row FIRST so a crash or transient Control
        // Plane debit failure leaves an unsynced durable row that reconciles
        // idempotently with the same idempotency_key. If local Space storage
        // fails transiently, still debit the Control Plane so real upstream
        // Operator spend is not lost while subsequent pre-flight checks fail
        // closed until local storage recovers.
        let persisted = match self.store.record_usage(row.clone()).await {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(
                    target: "neha::billing",
                    event = "billing.usage_record_failed",
                    run_id = ?self.run_id,
                    attempt,
                    error = %error,
                    "failed to persist local Space usage ledger row"
                );
                false
            }
        };
        // A Space-provided Model call also spends the owner's monthly limit,
        // and a Space Model never reaches a Control Plane debit. Wake the
        // owner's running Hosted Computers even when this call leaves the
        // shared credit untouched.
        if persisted
            && self.scope == ProviderScope::Space
            && let Some(worker) = self.worker_runtime()
        {
            worker.notify_owner_billing_change(self.acting_user_id);
        }
        if is_deployment
            && let (Some(delegated), Some(space_id)) =
                (self.delegated_models.as_ref(), self.space_id)
        {
            let host_key = format!("{space_id}:{idempotency_key}");
            let debit = DeploymentUsageDebit {
                idempotency_key: host_key,
                space_id,
                provider_id: self.provider_id,
                model_id: Some(self.model_id),
                model_name: self.model_name.clone(),
                usage,
                cost_micro_usd,
                cache_savings_micro_usd,
                created_at: now.as_microseconds(),
                month_key: now.utc_month_key(),
                day_key: now.date(),
            };
            match delegated.record_debit(debit).await {
                Ok(()) => {
                    if persisted
                        && let Err(error) = self.store.mark_deployment_usage_synced(row_id).await
                    {
                        mark_space_unsynced(space_id);
                        tracing::warn!(
                            target: "neha::billing",
                            event = "billing.deployment_mark_synced_failed",
                            %space_id,
                            run_id = ?self.run_id,
                            error = %error,
                            "Control Plane debit committed, but marking local row synced failed"
                        );
                    }
                    let worker = self.worker_runtime();
                    if has_space_unsynced(space_id) {
                        reconcile_unsynced_deployment_usage(
                            self.store.as_ref(),
                            delegated,
                            space_id,
                            worker.as_deref(),
                        )
                        .await;
                    }
                    // A Model debit can exhaust the shared Deployment credit
                    // or the owner's monthly limit; wake the worker manager so
                    // running Hosted Computers re-check without waiting for
                    // their next 60-second slice.
                    if let Some(worker) = worker {
                        worker.notify_billing_change();
                    }
                }
                Err(error) => {
                    mark_space_unsynced(space_id);
                    // The local row still counts against the owner's monthly
                    // limit and the shared credit, so every running Hosted
                    // Computer re-checks rather than waiting for its next slice.
                    if persisted && let Some(worker) = self.worker_runtime() {
                        worker.notify_billing_change();
                    }
                    tracing::warn!(
                        target: "neha::billing",
                        event = "billing.deployment_debit_deferred",
                        %space_id,
                        run_id = ?self.run_id,
                        attempt,
                        error = %error,
                        "deferred Deployment credit debit; will reconcile idempotently"
                    );
                }
            }
        }
    }
}

impl UsageMeter for RunUsageMeter {
    fn scope(&self) -> ProviderScope {
        self.scope
    }

    fn begin_attempt(
        &self,
        estimate: CallEstimate,
    ) -> BoxMeterFuture<'_, Result<Option<ReservationGuard>, String>> {
        Box::pin(async move {
            let reserve = estimate_call_reservation_micro_usd(self.pricing.as_ref(), estimate);
            let worker = self.worker_runtime();
            check_and_reserve_quota(
                QuotaCheckContext {
                    store: self.store.as_ref(),
                    delegated_models: self.delegated_models.as_ref(),
                    space_id: self.space_id,
                    reservations: self.reservations.as_ref(),
                    worker_runtime: worker.as_deref(),
                    scope: self.scope,
                    model_name: &self.model_name,
                    model_priced: self.pricing.is_some(),
                    acting_user: self.acting_user_id,
                    now: self.clock.now(),
                },
                reserve,
            )
            .await
            .map_err(|refusal| {
                // A Group conversation is read by every Member, so the acting
                // Member's exact monthly amounts must stay out of its refusal.
                if self.call_kind == UsageCallKind::Group {
                    refusal.privacy_safe().message()
                } else {
                    refusal.message()
                }
            })
        })
    }

    fn record_attempt(
        &self,
        attempt: u32,
        usage: Usage,
        reported_cost_micro_usd: Option<u64>,
    ) -> BoxMeterFuture<'_, ()> {
        Box::pin(async move {
            if usage.is_empty() && reported_cost_micro_usd.unwrap_or(0) == 0 {
                return;
            }
            let (cost_micro_usd, cache_savings_micro_usd, pricing_status) = calculate_call_billing(
                self.scope,
                self.pricing.as_ref(),
                usage,
                reported_cost_micro_usd,
            );
            self.write_usage_row(
                attempt,
                usage,
                cost_micro_usd,
                cache_savings_micro_usd,
                pricing_status,
            )
            .await;
        })
    }
}

/// Computes `(cost_micro_usd, cache_savings_micro_usd, pricing_status)` for one
/// transcription attempt.
///
/// Token billing follows [`calculate_call_billing`]. An audio duration adds
/// [`ModelPricing::calculate_audio_input`] on top only when the call was
/// priced: a gateway-reported exact cost already covers the whole call, and
/// Deployment Models ignore reported costs in favour of published pricing.
#[must_use]
fn calculate_transcription_billing(
    scope: ProviderScope,
    pricing: Option<&ModelPricing>,
    usage: Usage,
    audio_milliseconds: u64,
    reported_cost_micro_usd: Option<u64>,
) -> (u64, u64, PricingStatus) {
    calculate_call_billing_with_surcharge(scope, pricing, usage, reported_cost_micro_usd, |rates| {
        rates.calculate_audio_input(audio_milliseconds)
    })
}

/// Computes `(cost_micro_usd, cache_savings_micro_usd, pricing_status)` for one
/// speech synthesis attempt.
///
/// Token billing follows [`calculate_call_billing`]. The input text adds
/// [`ModelPricing::calculate_tts_characters`] on top under the same rule an
/// audio duration follows for a transcription.
#[must_use]
fn calculate_speech_billing(
    scope: ProviderScope,
    pricing: Option<&ModelPricing>,
    usage: Usage,
    text_chars: u64,
    reported_cost_micro_usd: Option<u64>,
) -> (u64, u64, PricingStatus) {
    calculate_call_billing_with_surcharge(scope, pricing, usage, reported_cost_micro_usd, |rates| {
        rates.calculate_tts_characters(text_chars)
    })
}

/// Bills one call by token usage plus a surcharge its measured quantity adds.
///
/// The surcharge is added only when the call was priced from the rate table:
/// a gateway-reported exact cost already covers the whole call, an unpriced
/// Model has no rate to apply, and Deployment Models ignore reported costs in
/// favour of published pricing (which [`calculate_call_billing`] settles first).
fn calculate_call_billing_with_surcharge(
    scope: ProviderScope,
    pricing: Option<&ModelPricing>,
    usage: Usage,
    reported_cost_micro_usd: Option<u64>,
    surcharge: impl FnOnce(&ModelPricing) -> u64,
) -> (u64, u64, PricingStatus) {
    let (base_cost_micro_usd, cache_savings_micro_usd, pricing_status) =
        calculate_call_billing(scope, pricing, usage, reported_cost_micro_usd);
    let surcharge_micro_usd = if pricing_status == PricingStatus::Priced {
        pricing.map_or(0, surcharge)
    } else {
        0
    };
    (
        base_cost_micro_usd.saturating_add(surcharge_micro_usd),
        cache_savings_micro_usd,
        pricing_status,
    )
}

/// Replays every deferred Deployment debit for one Space: both the Model usage
/// ledger and the Hosted Compute usage ledger.
///
/// A Space restarts with its in-memory deferred markers empty, so each seam
/// (Model quota admission, Hosted Compute admission) must replay whichever
/// family it did not write itself. Both replays are idempotent.
pub async fn reconcile_all_unsynced_deployment_usage(
    store: &dyn RecordBackend,
    delegated: &Arc<dyn DelegatedModels>,
    space_id: Id,
    worker_runtime: Option<&dyn BillingNotifier>,
) {
    reconcile_unsynced_deployment_usage(store, delegated, space_id, worker_runtime).await;
    reconcile_unsynced_compute_usage(store, delegated, space_id).await;
}

/// Replays any Deployment usage ledger rows whose Control Plane debit had to be deferred.
pub async fn reconcile_unsynced_deployment_usage(
    store: &dyn RecordBackend,
    delegated: &Arc<dyn DelegatedModels>,
    space_id: Id,
    worker_runtime: Option<&dyn BillingNotifier>,
) {
    let rows = match store.unsynced_deployment_usage().await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                target: "neha::billing",
                event = "billing.reconcile_read_failed",
                %space_id,
                error = %error,
                "cannot read unsynced Deployment usage rows"
            );
            return;
        }
    };
    if rows.is_empty() {
        clear_space_unsynced(space_id);
        return;
    }
    let catalog_models: HashMap<(Id, String), Id> = delegated
        .catalog(space_id)
        .await
        .ok()
        .map(|catalog| {
            catalog
                .models
                .into_iter()
                .map(|model| ((model.provider, model.name), model.id))
                .collect()
        })
        .unwrap_or_default();
    let mut all_synced = true;
    for row in rows {
        let model_id = catalog_models
            .get(&(row.provider_id, row.model_name.clone()))
            .copied();
        let debit = DeploymentUsageDebit {
            idempotency_key: format!("{space_id}:{}", row.idempotency_key),
            space_id,
            provider_id: row.provider_id,
            model_id,
            model_name: row.model_name,
            usage: row.usage,
            cost_micro_usd: row.cost_micro_usd,
            cache_savings_micro_usd: row.cache_savings_micro_usd,
            created_at: row.created_at,
            month_key: row.month_key,
            day_key: row.day_key,
        };
        if delegated.record_debit(debit).await.is_ok() {
            if store.mark_deployment_usage_synced(row.id).await.is_err() {
                all_synced = false;
            }
            // The replay may be the debit that exhausts the Space credit, so
            // the running Hosted Computers must re-check immediately.
            if let Some(worker) = worker_runtime {
                worker.notify_billing_change();
            }
        } else {
            all_synced = false;
        }
    }
    if all_synced {
        clear_space_unsynced(space_id);
    }
}

/// Replays Hosted Compute ledger rows whose Control Plane debit was deferred.
pub async fn reconcile_unsynced_compute_usage(
    store: &dyn RecordBackend,
    delegated: &Arc<dyn DelegatedModels>,
    space_id: Id,
) {
    let rows = match store.unsynced_compute_usage().await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                target: "neha::billing",
                event = "billing.compute_reconcile_read_failed",
                %space_id,
                error = %error,
                "cannot read unsynced Hosted Compute usage rows"
            );
            return;
        }
    };
    for row in rows {
        if row.billing_scope != ComputeBillingScope::Deployment {
            continue;
        }
        let debit = ComputeUsageDebit {
            idempotency_key: row.idempotency_key,
            space_id,
            computer_id: row.computer_id,
            session_id: row.session_id,
            slice_index: row.slice_index,
            duration_seconds: row.duration_seconds,
            rate_micro_usd_per_hour: row.rate_micro_usd_per_hour,
            cost_micro_usd: row.cost_micro_usd,
            created_at: row.created_at,
            month_key: row.month_key,
            day_key: row.day_key,
        };
        match delegated.record_compute_debit(debit).await {
            Ok(_) => {
                if let Err(error) = store.mark_compute_usage_synced(row.id).await {
                    tracing::warn!(
                        target: "neha::billing",
                        event = "billing.compute_reconcile_mark_failed",
                        %space_id,
                        error = %error,
                        "cannot mark a reconciled Hosted Compute row as synced"
                    );
                }
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::billing",
                    event = "billing.compute_debit_deferred",
                    %space_id,
                    error = %error,
                    "deferred Hosted Compute credit debit; will reconcile idempotently"
                );
            }
        }
    }
}

/// Fills caller-scoped cost totals on one or more `BotUsage` summaries from `usage_records`.
pub async fn fill_bot_usage_costs(
    store: &dyn RecordBackend,
    acting_user: Id,
    bot_filter: Option<Id>,
    now: Timestamp,
    usages: &mut HashMap<Id, crate::state::BotUsage>,
) {
    let Ok(costs) = store
        .bot_usage_costs(acting_user, bot_filter, now.as_microseconds())
        .await
    else {
        return;
    };
    for (bot_id, totals) in costs {
        let entry = usages.entry(bot_id).or_default();
        entry.total_cost_micro_usd = entry
            .total_cost_micro_usd
            .saturating_add(totals.total_cost_micro_usd);
        entry.cache_savings_micro_usd = entry
            .cache_savings_micro_usd
            .saturating_add(totals.cache_savings_micro_usd);
        entry.last_30_days_cost_micro_usd = entry
            .last_30_days_cost_micro_usd
            .saturating_add(totals.last_30_days_cost_micro_usd);
        entry.last_7_days_cost_micro_usd = entry
            .last_7_days_cost_micro_usd
            .saturating_add(totals.last_7_days_cost_micro_usd);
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

/// A boxed, sendable future returned by Control Plane seam calls.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// The narrow billing port a Space runtime implements so Model debits can
/// wake running Hosted Computers without coupling the domain to the Worker
/// manager.
pub trait BillingNotifier: Send + Sync {
    /// Wakes the manager to re-check every running Hosted Computer.
    fn notify_billing_change(&self);

    /// Wakes the manager to re-check one owner's running Hosted Computers.
    fn notify_owner_billing_change(&self, owner: Id);
}

/// Read-only Deployment hosted Provider and Model catalog visible to one Space.
#[derive(Clone, Debug, Default)]
pub struct DeploymentModelCatalog {
    /// Enabled Deployment Providers with at least one published Model.
    pub providers: Vec<ProviderView>,
    /// Published Deployment Models available to this Space.
    pub models: Vec<ModelView>,
    /// Operator's recommended default Deployment Model, when configured and usable.
    pub default_model_id: Option<Id>,
    /// Whether this Space currently has positive, unsuspended, unpaused Deployment credit
    /// (gates automatic fallback to `default_model_id` when no Space default exists).
    pub funded: bool,
    /// Whether this Space has ever received Deployment credit or been explicitly suspended
    /// (so an exhausted, suspended, or paused hosted Space still surfaces its quota refusal
    /// rather than claiming the Space has no default Model).
    pub ever_funded: bool,
}

/// Resolved Deployment hosted Model runtime bundle held only in memory for one Run.
#[derive(Clone, Debug)]
pub struct DeploymentModelRuntime {
    /// Synthetic Provider view (`scope == Deployment`).
    pub provider: ProviderView,
    /// Resolved Model view (`scope == Deployment`, with Operator pricing).
    pub model: ModelView,
    /// Unsealed upstream API key held transiently in memory and never stored in Space DB.
    pub api_key: String,
}

pub use neha::seam::{ComputeUsageDebit, DeploymentUsageDebit, UsageDebit};

/// The Control Plane's authoritative Hosted Compute policy for one Space.
///
/// A Hosting process reads the same `host_deployment_config` row for a
/// single-Space and a multi-Space deployment; the Space's meter asks this seam
/// instead of guessing from a local environment value, so an Operator's rate
/// change and global pause reach every Hosted Computer the same way.
pub trait HostedComputePricing: Send + Sync {
    /// Returns this Space's effective hourly rate and global pause state.
    fn compute_policy(&self, space_id: Id) -> BoxFuture<'_, Result<ComputePolicy, String>>;
}

/// Control Plane seam for Deployment hosted Models and Space credit balances.
pub trait DelegatedModels: Send + Sync {
    /// Returns published Deployment Providers, Models, and the recommended default.
    fn catalog(&self, space_id: Id) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>>;

    /// Resolves one published Deployment Model with its unsealed upstream key for a Run.
    fn resolve_runtime(
        &self,
        space_id: Id,
        model_id: Id,
    ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>>;

    /// Reads this Space's current Deployment credit balance, or `None` when
    /// Deployment hosted Models are not configured on this Deployment.
    fn space_credit(
        &self,
        space_id: Id,
    ) -> BoxFuture<'_, Result<Option<SpaceCreditSummary>, String>>;

    /// Records one Deployment Model call idempotently and debits the Space balance.
    fn record_debit(&self, debit: DeploymentUsageDebit) -> BoxFuture<'_, Result<(), String>>;

    /// Reads this Space's effective Hosted Compute rate and global pause state.
    ///
    /// The default answers Free for a deployment seam that predates Hosted
    /// Compute; a real Control Plane overrides it.
    fn compute_policy(&self, _space_id: Id) -> BoxFuture<'_, Result<ComputePolicy, String>> {
        Box::pin(async { Ok(ComputePolicy::free()) })
    }

    /// Records one Hosted Compute slice idempotently, debits the Space
    /// balance, and returns the balance after the debit.
    fn record_compute_debit(
        &self,
        _debit: ComputeUsageDebit,
    ) -> BoxFuture<'_, Result<SpaceCreditSummary, String>> {
        Box::pin(async { Err("this Deployment does not account Hosted Compute".to_owned()) })
    }
}

#[cfg(test)]
mod tests {
    use neha::usage::{ModelPricing, PricingStatus, ProviderScope, Usage};

    use super::{calculate_speech_billing, calculate_transcription_billing};

    fn pricing(input: u64, output: u64, audio: Option<u64>) -> ModelPricing {
        ModelPricing {
            input,
            output,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            context_over_200k: None,
            audio_input_per_minute: audio,
            tts_per_million_chars: None,
        }
    }

    fn speech_pricing(input: u64, output: u64, per_million_chars: Option<u64>) -> ModelPricing {
        ModelPricing {
            tts_per_million_chars: per_million_chars,
            ..pricing(input, output, None)
        }
    }

    fn usage() -> Usage {
        Usage {
            uncached_input: 1_000_000,
            output: 500_000,
            ..Usage::default()
        }
    }

    #[test]
    fn transcription_billing_adds_audio_duration_to_token_cost() {
        let rates = pricing(1_000_000, 2_000_000, Some(6_000));
        // $1.00 input + $1.00 output + $0.006 for one minute of audio.
        let (cost, savings, status) = calculate_transcription_billing(
            ProviderScope::Space,
            Some(&rates),
            usage(),
            60_000,
            None,
        );
        assert_eq!(cost, 2_006_000);
        assert_eq!(savings, 0);
        assert_eq!(status, PricingStatus::Priced);
    }

    #[test]
    fn transcription_billing_prefers_a_reported_cost_without_adding_audio() {
        let rates = pricing(1_000_000, 2_000_000, Some(6_000));
        let (cost, savings, status) = calculate_transcription_billing(
            ProviderScope::Personal,
            Some(&rates),
            usage(),
            60_000,
            Some(42_000),
        );
        assert_eq!(cost, 42_000);
        assert_eq!(savings, 0);
        assert_eq!(status, PricingStatus::Reported);

        // Cache savings still reflect the pricing table beside a reported cost.
        let cached = ModelPricing {
            cache_read: Some(100_000),
            ..rates.clone()
        };
        let cached_usage = Usage {
            uncached_input: 0,
            cache_read: 1_000_000,
            ..Usage::default()
        };
        let (cost, savings, status) = calculate_transcription_billing(
            ProviderScope::Space,
            Some(&cached),
            cached_usage,
            60_000,
            Some(42_000),
        );
        assert_eq!(cost, 42_000);
        assert_eq!(savings, 900_000);
        assert_eq!(status, PricingStatus::Reported);
    }

    #[test]
    fn deployment_transcription_billing_ignores_reported_cost() {
        let rates = pricing(1_000_000, 2_000_000, Some(6_000));
        let (cost, savings, status) = calculate_transcription_billing(
            ProviderScope::Deployment,
            Some(&rates),
            usage(),
            60_000,
            Some(999_999),
        );
        assert_eq!(cost, 2_006_000);
        assert_eq!(savings, 0);
        assert_eq!(status, PricingStatus::Priced);

        let (cost, savings, status) = calculate_transcription_billing(
            ProviderScope::Deployment,
            None,
            usage(),
            60_000,
            Some(999_999),
        );
        assert_eq!(cost, 0);
        assert_eq!(savings, 0);
        assert_eq!(status, PricingStatus::Unpriced);
    }

    #[test]
    fn zero_usage_transcription_billing_still_classifies_cost() {
        let rates = pricing(1_000_000, 2_000_000, Some(6_000));
        assert_eq!(
            calculate_transcription_billing(ProviderScope::Space, None, Usage::default(), 0, None,),
            (0, 0, PricingStatus::Unpriced)
        );
        assert_eq!(
            calculate_transcription_billing(
                ProviderScope::Space,
                Some(&rates),
                Usage::default(),
                0,
                None,
            ),
            (0, 0, PricingStatus::Priced)
        );
        assert_eq!(
            calculate_transcription_billing(
                ProviderScope::Space,
                Some(&rates),
                Usage::default(),
                60_000,
                None,
            ),
            (6_000, 0, PricingStatus::Priced)
        );
        assert_eq!(
            calculate_transcription_billing(
                ProviderScope::Personal,
                Some(&rates),
                Usage::default(),
                60_000,
                Some(0),
            ),
            (0, 0, PricingStatus::Reported)
        );
    }

    #[test]
    fn speech_billing_adds_input_characters_to_token_cost() {
        // $0.60/1M text input tokens, $12/1M audio output tokens, and the
        // ~$16 per 1M input characters that audio output works out to.
        let rates = speech_pricing(600_000, 12_000_000, Some(16_000_000));
        let (cost, savings, status) = calculate_speech_billing(
            ProviderScope::Space,
            Some(&rates),
            Usage {
                uncached_input: 1_000_000,
                output: 500_000,
                ..Usage::default()
            },
            4_096,
            None,
        );
        // $0.60 input + $6.00 output + $0.065536 for the text.
        assert_eq!(cost, 6_665_536);
        assert_eq!(savings, 0);
        assert_eq!(status, PricingStatus::Priced);

        // A streaming reply is billed before any token usage is known, so the
        // text alone carries the charge.
        let chars_only = speech_pricing(0, 0, Some(15_000_000));
        assert_eq!(
            calculate_speech_billing(
                ProviderScope::Space,
                Some(&chars_only),
                Usage::default(),
                4_096,
                None,
            ),
            (61_440, 0, PricingStatus::Priced)
        );
    }

    #[test]
    fn speech_billing_prefers_a_reported_cost_and_ignores_it_for_deployment() {
        let rates = speech_pricing(600_000, 12_000_000, Some(16_000_000));
        let usage = Usage {
            uncached_input: 1_000_000,
            output: 500_000,
            ..Usage::default()
        };
        // A gateway-reported exact cost covers the whole call: no text add-on.
        assert_eq!(
            calculate_speech_billing(
                ProviderScope::Personal,
                Some(&rates),
                usage,
                4_096,
                Some(42_000),
            ),
            (42_000, 0, PricingStatus::Reported)
        );
        // Deployment Models bill from the Operator's pricing, text included.
        assert_eq!(
            calculate_speech_billing(
                ProviderScope::Deployment,
                Some(&rates),
                usage,
                4_096,
                Some(999_999),
            ),
            (6_665_536, 0, PricingStatus::Priced)
        );
    }

    #[test]
    fn unpriced_or_free_speech_bills_no_characters() {
        assert_eq!(
            calculate_speech_billing(ProviderScope::Space, None, Usage::default(), 4_096, None),
            (0, 0, PricingStatus::Unpriced)
        );
        assert_eq!(
            calculate_speech_billing(
                ProviderScope::Space,
                Some(&ModelPricing::free()),
                Usage::default(),
                4_096,
                None,
            ),
            (0, 0, PricingStatus::Priced)
        );
        // An explicit free rate stays a priced Model for quota admission.
        let free = speech_pricing(0, 0, Some(0));
        assert_eq!(
            calculate_speech_billing(
                ProviderScope::Space,
                Some(&free),
                Usage::default(),
                4_096,
                None,
            ),
            (0, 0, PricingStatus::Priced)
        );
        // A transcription-only rate never charges a synthesis call.
        let transcription_only = speech_pricing(1_000_000, 2_000_000, None);
        assert_eq!(
            calculate_speech_billing(
                ProviderScope::Space,
                Some(&transcription_only),
                Usage::default(),
                4_096,
                None,
            ),
            (0, 0, PricingStatus::Priced)
        );
    }
}
