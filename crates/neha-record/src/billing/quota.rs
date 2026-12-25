//! Space Member monthly quotas and Deployment hosted credit admission.

use std::sync::Arc;

use neha::billing::{DeploymentBudget, MemberBudget};
use neha::id::Id;
use neha::surface::{MemberQuotaMode, MemberQuotaStatus, SpaceCreditSummary};
use neha::time::Timestamp;
use neha::usage::{ComputePolicy, ProviderScope, format_micro_usd};

use super::{
    BillingNotifier, DelegatedModels, HostedComputePricing, QuotaRefusal, QuotaReservations,
    ReservationGuard, StoredMemberQuota, StoredQuotaPolicy, has_space_unsynced,
    reconcile_all_unsynced_deployment_usage,
};
use crate::store::RecordBackend;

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

/// Resolves one Member's effective monthly quota status from policy, override,
/// and current-month spend.
///
/// A finite limit is *low* once less than a fifth of it remains: the last
/// fifth is reserved for the Run the Member is actually waiting on.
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
            remaining_below_one_fifth(limit, limit.saturating_sub(spent_micro_usd))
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
    let low_credit =
        !exhausted && remaining_below_one_fifth(granted_micro_usd, remaining_micro_usd);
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

/// Whether less than a fifth of a finite budget remains.
///
/// A `limit` of zero is never "low": it is either unlimited (no limit at all)
/// or already exhausted, and both are decided by their own rule. The product
/// uses `u128` so that a limit near `u64::MAX` cannot overflow.
fn remaining_below_one_fifth(limit_micro_usd: u64, remaining_micro_usd: u64) -> bool {
    limit_micro_usd > 0
        && u128::from(remaining_micro_usd).saturating_mul(5) < u128::from(limit_micro_usd)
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
    /// Whether the call may be skipped instead of refused when the remaining
    /// budget has fallen below a fifth of its limit.
    ///
    /// Optional background assists opt in through
    /// [`RunUsageMeter::skipping_when_low_budget`](super::RunUsageMeter::skipping_when_low_budget)
    /// so they degrade silently and leave the last fifth of the budget to the
    /// Run a Member is waiting on; a low budget then answers
    /// [`neha::billing::QuotaRefusal::LowBudgetSkipped`] rather than a refusal
    /// the User would read. Every User-visible Model call leaves this `false`
    /// and keeps the ordinary quota refusals.
    pub skip_when_low_budget: bool,
    /// Evaluation timestamp for UTC calendar month resolution.
    pub now: Timestamp,
}

/// Checks whether a Model call is permitted right now without acquiring a
/// reservation guard (used by pre-flight gates before entering the Model loop).
pub async fn check_quota_allowed(ctx: QuotaCheckContext<'_>) -> Result<(), QuotaRefusal> {
    evaluate_quota(ctx, None, false).await.map(|_| ())
}

/// Checks whether a Model call is permitted right now and atomically acquires
/// an RAII [`ReservationGuard`] when a reservation tracker is attached.
/// An explicitly free call reserves zero and needs no Deployment credit, but
/// still obeys the Operator's global pause and Space suspension.
pub async fn check_and_reserve_quota(
    ctx: QuotaCheckContext<'_>,
    reserve_micro_usd: u64,
) -> Result<Option<ReservationGuard>, QuotaRefusal> {
    evaluate_quota(ctx, Some(reserve_micro_usd), true).await
}

async fn evaluate_quota(
    ctx: QuotaCheckContext<'_>,
    reserve_micro_usd: Option<u64>,
    allow_free: bool,
) -> Result<Option<ReservationGuard>, QuotaRefusal> {
    if ctx.scope == ProviderScope::Personal {
        return Ok(None);
    }
    let mut deployment_budget = None;
    if ctx.scope == ProviderScope::Deployment {
        let free_call = allow_free && reserve_micro_usd == Some(0) && ctx.model_priced;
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
            Ok(None) if free_call => return Ok(None),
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
        if free_call {
            return Ok(None);
        }
        let effective_spent = credit.spent_micro_usd.saturating_add(unsynced);
        let effective_remaining = credit.remaining_micro_usd.saturating_sub(unsynced);
        if effective_remaining == 0 {
            return Err(QuotaRefusal::SpaceCreditExhausted {
                granted_micro_usd: credit.granted_micro_usd,
                spent_micro_usd: effective_spent,
            });
        }
        // A skippable call stops once less than a fifth of the Deployment
        // credit remains, keeping the tail of the budget for the Runs a Member
        // is waiting on. The order is deliberate and differs from the Member
        // branch below: an exhausted Deployment credit is answered by its own
        // refusal above, because a zero balance is a fact the Deployment
        // Operator has to act on and a silent skip would hide it. The Member
        // branch folds `exhausted` into the skip because a Member's month
        // simply running out is the ordinary end of a quota, not an incident.
        if ctx.skip_when_low_budget
            && remaining_below_one_fifth(credit.granted_micro_usd, effective_remaining)
        {
            return Err(QuotaRefusal::LowBudgetSkipped);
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
    // The skippable call yields quietly once the Member's month is nearly (or
    // fully) spent. It is checked before the loud refusal below so that only
    // the calls that opted in stop silently; every other call still gets the
    // exact `MemberLimitExceeded` a Member can act on.
    if ctx.skip_when_low_budget && (status.low_quota || status.exhausted) {
        return Err(QuotaRefusal::LowBudgetSkipped);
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

#[cfg(test)]
mod tests {
    use neha::surface::MemberQuotaMode;

    use super::{
        StoredMemberQuota, StoredQuotaPolicy, build_credit_summary, remaining_below_one_fifth,
        resolve_member_quota_status,
    };

    const LIMIT: u64 = 20_000_000;

    #[test]
    fn a_budget_is_low_only_strictly_below_a_fifth_remaining() {
        // Exactly a fifth remaining is still full budget: the threshold is
        // "less than a fifth", so the boundary must not skip a call early.
        assert!(!remaining_below_one_fifth(LIMIT, LIMIT / 5));
        assert!(remaining_below_one_fifth(LIMIT, LIMIT / 5 - 1));
        assert!(!remaining_below_one_fifth(LIMIT, LIMIT));
        // Every caller decides exhaustion first, so the predicate's own answer
        // for an empty balance never decides a User-visible refusal.
        assert!(remaining_below_one_fifth(LIMIT, 0));
    }

    #[test]
    fn a_zero_limit_is_never_low() {
        // Zero is unlimited (no limit at all) or already spent, and each of
        // those is decided by its own rule.
        assert!(!remaining_below_one_fifth(0, 0));
        assert!(!remaining_below_one_fifth(0, 1_000));
    }

    #[test]
    fn a_limit_near_u64_max_cannot_overflow_the_threshold() {
        assert!(remaining_below_one_fifth(u64::MAX, u64::MAX / 5 - 1));
        assert!(!remaining_below_one_fifth(u64::MAX, u64::MAX / 5));
        assert!(!remaining_below_one_fifth(u64::MAX, u64::MAX));
    }

    #[test]
    fn the_member_status_and_the_credit_summary_share_the_threshold() {
        let now = neha::time::Timestamp::now();
        let policy = StoredQuotaPolicy {
            default_monthly_limit_micro_usd: Some(LIMIT),
            ..StoredQuotaPolicy::default()
        };
        let at_fifth = resolve_member_quota_status(now, &policy, None, LIMIT - LIMIT / 5);
        assert!(!at_fifth.low_quota, "exactly a fifth left is not low");
        let below_fifth = resolve_member_quota_status(now, &policy, None, LIMIT - LIMIT / 5 + 1);
        assert!(below_fifth.low_quota, "less than a fifth left is low");

        // A limit of zero is exhausted rather than low, and an Unlimited
        // override has no limit to fall below.
        let zero = resolve_member_quota_status(
            now,
            &StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(0),
                ..StoredQuotaPolicy::default()
            },
            None,
            0,
        );
        assert!(zero.exhausted);
        assert!(!zero.low_quota);
        let unlimited = StoredMemberQuota {
            user_id: neha::id::Id::new(),
            mode: MemberQuotaMode::Unlimited,
            monthly_limit_micro_usd: None,
            updated_at: 0,
            updated_by: neha::id::Id::new(),
        };
        let exempt = resolve_member_quota_status(now, &policy, Some(&unlimited), LIMIT * 10);
        assert!(!exempt.low_quota);
        assert!(!exempt.exhausted);

        // Deployment credit reads the same rule: no grant is not low, and
        // exactly a fifth left is not low either.
        assert!(!build_credit_summary(0, 0, false, false).low_credit);
        assert!(!build_credit_summary(LIMIT, LIMIT - LIMIT / 5, false, false).low_credit);
        assert!(build_credit_summary(LIMIT, LIMIT - LIMIT / 5 + 1, false, false).low_credit);
        let spent = build_credit_summary(LIMIT, LIMIT, false, false);
        assert!(spent.exhausted);
        assert!(!spent.low_credit);
    }
}
