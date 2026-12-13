//! Immutable Model usage billing, Space Member monthly quotas, and
//! Deployment hosted credit enforcement.
//!
//! All cost calculation, quota evaluation, and usage aggregation rules live
//! here so the Space runtime, command handlers, and CLI read one authoritative
//! implementation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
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

use crate::seam::{DelegatedModels, HostedComputePricing};
use crate::state::State;
use crate::store::Store;
use crate::workers::WorkerRuntime;

/// Boxed `Send` future used by the async usage meter seam.
pub type BoxMeterFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub use crate::store::rows::{
    ComputeBillingScope, ComputeUsageRecordRow, RunCostTotals, StoredMemberQuota,
    StoredQuotaPolicy, UsageRecordRow,
};

/// Generic user-facing message for upstream Deployment Model failures.
pub const DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE: &str = "the Deployment's hosted Model service is temporarily unavailable; ask your Deployment Operator to check upstream status";

/// Tracks Spaces whose Deployment usage debits were deferred so each Space
/// reconciles its own unsynced rows independently on its next Deployment call.
static UNSYNCED_DEPLOYMENT_SPACES: LazyLock<Mutex<HashSet<Id>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

fn mark_space_unsynced(space_id: Id) {
    let mut set = UNSYNCED_DEPLOYMENT_SPACES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    set.insert(space_id);
}

fn has_space_unsynced(space_id: Id) -> bool {
    let set = UNSYNCED_DEPLOYMENT_SPACES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    set.contains(&space_id)
}

fn clear_space_unsynced(space_id: Id) {
    let mut set = UNSYNCED_DEPLOYMENT_SPACES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    set.remove(&space_id);
}

/// Conservative token estimate for one upstream Model attempt, used to compute
/// an in-flight quota reservation before calling the Provider.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallEstimate {
    /// Conservative input token count estimated from the request payload.
    pub estimated_input_tokens: u64,
    /// Maximum output tokens the request permits the Model to generate.
    pub max_output_tokens: u32,
}

/// Fallback token counts used to estimate a reservation when a caller supplies
/// no request context.
const FALLBACK_ESTIMATE_INPUT_TOKENS: u64 = 4_000;
const FALLBACK_ESTIMATE_OUTPUT_TOKENS: u64 = 4_096;

/// Estimates a conservative micro-USD reservation for one upstream Model attempt.
///
/// Explicit Free (`$0`) Models reserve `0`. Unpriced Models reserve `0` (they
/// are refused up front under finite Member limits and cannot be published as
/// Deployment Models). Non-free priced Models always reserve at least `1`
/// micro-USD so concurrent calls against a tiny balance cannot bypass gating.
#[must_use]
pub fn estimate_call_reservation_micro_usd(
    pricing: Option<&ModelPricing>,
    estimate: CallEstimate,
) -> u64 {
    let Some(rates) = pricing else {
        return 0;
    };
    if rates.is_free() {
        return 0;
    }
    let input = if estimate.estimated_input_tokens == 0 {
        FALLBACK_ESTIMATE_INPUT_TOKENS
    } else {
        estimate.estimated_input_tokens
    };
    let output = if estimate.max_output_tokens == 0 {
        FALLBACK_ESTIMATE_OUTPUT_TOKENS
    } else {
        u64::from(estimate.max_output_tokens)
    };
    let cost = rates
        .calculate(Usage {
            uncached_input: input,
            output,
            ..Usage::default()
        })
        .cost_micro_usd;
    cost.max(1)
}

#[derive(Debug, Default)]
struct ReservationState {
    deployment_reserved: u64,
    deployment_active: usize,
    members: HashMap<Id, (u64, usize)>,
}

/// Per-Space in-memory tracker for active in-flight Model call reservations.
///
/// Because each Space has one authoritative single-writer runtime process,
/// tracking active reservations in memory closes concurrent over-spend across
/// Subagents, Automations, parallel Bots, and concurrent Members without
/// adding database lock contention or schema changes.
///
/// Admission rule: when `remaining > 0` and no call is currently in-flight for
/// that scope, the first call is always admitted (so a small remaining balance
/// can still send a short message). Concurrent 2nd/Nth calls are refused once
/// `remaining.saturating_sub(reserved) == 0`.
#[derive(Debug, Default)]
pub struct QuotaReservations {
    inner: Mutex<ReservationState>,
}

/// RAII guard holding one in-flight quota reservation until the Model attempt
/// finishes and settles (or drops on error/cancellation).
#[derive(Debug)]
pub struct ReservationGuard {
    tracker: Arc<QuotaReservations>,
    deployment_amount: Option<u64>,
    member: Option<(Id, u64)>,
}

impl Drop for ReservationGuard {
    fn drop(&mut self) {
        let mut state = self
            .tracker
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(amount) = self.deployment_amount.take() {
            state.deployment_reserved = state.deployment_reserved.saturating_sub(amount);
            state.deployment_active = state.deployment_active.saturating_sub(1);
        }
        if let Some((user_id, amount)) = self.member.take()
            && let Some(entry) = state.members.get_mut(&user_id)
        {
            entry.0 = entry.0.saturating_sub(amount);
            entry.1 = entry.1.saturating_sub(1);
            if entry.1 == 0 {
                state.members.remove(&user_id);
            }
        }
    }
}

/// Snapshot of Deployment credit remaining budget passed to `QuotaReservations`.
#[derive(Clone, Copy)]
struct DeploymentBudget {
    granted_micro_usd: u64,
    effective_spent_micro_usd: u64,
    effective_remaining_micro_usd: u64,
}

/// Snapshot of a Member's monthly quota remaining budget passed to `QuotaReservations`.
#[derive(Clone, Copy)]
struct MemberBudget {
    user_id: Id,
    limit_micro_usd: u64,
    spent_micro_usd: u64,
    remaining_micro_usd: u64,
    resets_at: Timestamp,
}

impl QuotaReservations {
    /// Atomically checks active reservations against `deployment` and `member`
    /// budgets and, when `reserve_micro_usd` is `Some`, acquires an RAII
    /// [`ReservationGuard`] covering both scopes.
    fn check_or_reserve(
        self: &Arc<Self>,
        deployment: Option<DeploymentBudget>,
        member: Option<MemberBudget>,
        reserve_micro_usd: Option<u64>,
    ) -> Result<Option<ReservationGuard>, QuotaRefusal> {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(dep) = deployment
            && state.deployment_active > 0
            && dep
                .effective_remaining_micro_usd
                .saturating_sub(state.deployment_reserved)
                == 0
        {
            return Err(QuotaRefusal::SpaceCreditExhausted {
                granted_micro_usd: dep.granted_micro_usd,
                spent_micro_usd: dep
                    .effective_spent_micro_usd
                    .saturating_add(state.deployment_reserved)
                    .min(dep.granted_micro_usd),
            });
        }
        if let Some(mem) = member {
            let (reserved, active) = state.members.get(&mem.user_id).copied().unwrap_or((0, 0));
            if active > 0 && mem.remaining_micro_usd.saturating_sub(reserved) == 0 {
                return Err(QuotaRefusal::MemberLimitExceeded {
                    spent_micro_usd: mem
                        .spent_micro_usd
                        .saturating_add(reserved)
                        .min(mem.limit_micro_usd),
                    limit_micro_usd: mem.limit_micro_usd,
                    resets_at: mem.resets_at,
                    for_owner: true,
                });
            }
        }
        let Some(amount) = reserve_micro_usd else {
            return Ok(None);
        };
        if deployment.is_none() && member.is_none() {
            return Ok(None);
        }
        let deployment_amount = if deployment.is_some() {
            state.deployment_reserved = state.deployment_reserved.saturating_add(amount);
            state.deployment_active = state.deployment_active.saturating_add(1);
            Some(amount)
        } else {
            None
        };
        let member_entry = if let Some(mem) = member {
            let entry = state.members.entry(mem.user_id).or_default();
            entry.0 = entry.0.saturating_add(amount);
            entry.1 = entry.1.saturating_add(1);
            Some((mem.user_id, amount))
        } else {
            None
        };
        Ok(Some(ReservationGuard {
            tracker: Arc::clone(self),
            deployment_amount,
            member: member_entry,
        }))
    }

    /// Returns `(deployment_reserved, deployment_active)` for tests.
    #[cfg(test)]
    fn deployment_snapshot(&self) -> (u64, usize) {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (state.deployment_reserved, state.deployment_active)
    }

    /// Returns `(member_reserved, member_active)` for tests.
    #[cfg(test)]
    fn member_snapshot(&self, user_id: Id) -> (u64, usize) {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.members.get(&user_id).copied().unwrap_or((0, 0))
    }
}

/// Why a quota check refused a Model call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuotaRefusal {
    /// The Member reached their monthly Space-provided spending limit.
    MemberLimitExceeded {
        /// Spent so far in the active UTC month.
        spent_micro_usd: u64,
        /// Effective monthly cap.
        limit_micro_usd: u64,
        /// Next UTC monthly reset timestamp.
        resets_at: Timestamp,
        /// Whether the caller is the Member whose limit was reached (only then
        /// are the exact amounts shown).
        for_owner: bool,
    },
    /// The Space enforces a finite monthly Member limit, and this Space Model
    /// has no pricing configured (`None` rather than explicit `$0` Free).
    UnpricedModelBlocked {
        /// API name of the unpriced Space Model.
        model_name: String,
    },
    /// The Space's Deployment hosted credit balance is exhausted.
    SpaceCreditExhausted {
        /// Total granted credit.
        granted_micro_usd: u64,
        /// Total spent credit.
        spent_micro_usd: u64,
    },
    /// The Operator suspended this Space's Deployment hosted access.
    SpaceCreditSuspended,
    /// The Operator globally paused Deployment hosted Models.
    DeploymentPaused,
    /// The Space or Control Plane store could not be read to verify quotas (fail-closed).
    StoreUnavailable,
}

impl QuotaRefusal {
    /// User-facing actionable error message naming which limit triggered.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::MemberLimitExceeded {
                spent_micro_usd,
                limit_micro_usd,
                resets_at,
                for_owner: true,
            } => format!(
                "your monthly Space Model spending limit is reached ({} / {}, resets {}); ask a Space Admin to adjust your limit or switch a private Bot to a Personal Model",
                format_micro_usd(*spent_micro_usd),
                format_micro_usd(*limit_micro_usd),
                resets_at.date(),
            ),
            Self::MemberLimitExceeded {
                resets_at,
                for_owner: false,
                ..
            } => format!(
                "the monthly Space Model spending limit was reached (resets {}); ask a Space Admin to adjust the limit or switch a private Bot to a Personal Model",
                resets_at.date(),
            ),
            Self::UnpricedModelBlocked { model_name } => format!(
                "this Space enforces monthly spending limits, and Model \"{model_name}\" has no configured price; ask a Space Admin to set its price or mark it Free ($0) in Settings -> Models"
            ),
            Self::SpaceCreditExhausted {
                granted_micro_usd,
                spent_micro_usd,
            } => format!(
                "this Space's Deployment hosted Model credit is exhausted ({} / {}); ask your Deployment Operator for more credit or switch to a Space or Personal Model",
                format_micro_usd(*spent_micro_usd),
                format_micro_usd(*granted_micro_usd),
            ),
            Self::SpaceCreditSuspended => {
                "this Space's Deployment hosted Model access is suspended by the Operator; switch to a Space or Personal Model or contact your Operator".to_owned()
            }
            Self::DeploymentPaused => {
                "Deployment hosted Models are paused by the Operator; switch to a Space or Personal Model or try again later".to_owned()
            }
            Self::StoreUnavailable => {
                "cannot verify Space spending quota right now; please try again".to_owned()
            }
        }
    }

    /// Drops the Member's exact monthly amounts so the refusal may be shown in
    /// a Group conversation every Member can read.
    #[must_use]
    pub fn privacy_safe(self) -> Self {
        match self {
            Self::MemberLimitExceeded {
                spent_micro_usd,
                limit_micro_usd,
                resets_at,
                ..
            } => Self::MemberLimitExceeded {
                spent_micro_usd,
                limit_micro_usd,
                resets_at,
                for_owner: false,
            },
            other => other,
        }
    }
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
    }
}

/// Inputs required to evaluate Space Member quotas, Deployment credits,
/// unpriced Space Model blocking, and active in-flight reservations.
pub struct QuotaCheckContext<'a> {
    /// Local Space store.
    pub store: &'a Store,
    /// Control Plane Deployment Models seam, when hosted.
    pub delegated_models: Option<&'a Arc<dyn DelegatedModels>>,
    /// Space identifier for Control Plane Deployment credit lookups.
    pub space_id: Option<Id>,
    /// Per-Space in-flight reservation tracker, when enforced.
    pub reservations: Option<&'a Arc<QuotaReservations>>,
    /// Direct handle to this Space's Worker manager, woken when replaying
    /// deferred Deployment debits may exhaust credit for running Computers.
    pub worker_runtime: Option<&'a WorkerRuntime>,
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
        .member_month_space_spend(ctx.acting_user, &month)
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
    pub store: &'a Store,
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
    pub worker_runtime: Option<&'a WorkerRuntime>,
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
        .member_month_space_spend(ctx.owner, &month)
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
        return crate::redaction::mask(label);
    }
    // Intranet authorities need not be dotted. An invalid address must not
    // fall back to the original string: its query may still be a credential.
    let candidate = if label.contains("://") {
        label.to_owned()
    } else {
        format!("https://{}", label.trim_start_matches("//"))
    };
    reqwest::Url::parse(&candidate)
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
fn visible_provider_id(
    row: &UsageRecordRow,
    caller_id: Id,
    state: &State,
    hosted: &[crate::state::ProviderView],
) -> Option<Id> {
    match row.provider_scope {
        ProviderScope::Personal => state
            .providers
            .get(&row.provider_id)
            .filter(|provider| provider.owner == Some(caller_id))
            .map(|_| row.provider_id),
        ProviderScope::Space => state
            .providers
            .get(&row.provider_id)
            .filter(|provider| provider.owner.is_none())
            .map(|_| row.provider_id),
        ProviderScope::Deployment => hosted
            .iter()
            .find(|p| p.id == row.provider_id)
            .map(|p| p.id),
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
    let compute_sessions = compute_session_ids.len() as u64;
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
                    sessions: agg.sessions.len() as u64,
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
    let model_cost_micro_usd = total_cost_micro_usd;
    let total_cost_micro_usd = model_cost_micro_usd.saturating_add(compute_cost_micro_usd);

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
            runs: agg.runs.len() as u64,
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
        compute_cost_micro_usd,
        compute_seconds,
        compute_sessions,
        compute_rate_micro_usd_per_hour: compute_policy.rate_micro_usd_per_hour,
        hosted_compute_paused: compute_policy.paused,
        cache_savings_micro_usd,
        usage,
        run_count: distinct_runs.len() as u64,
        call_count,
        unpriced_calls,
        space_provided_cost_micro_usd: space_owned_cost_micro_usd
            .saturating_add(deployment_cost_micro_usd),
        space_owned_cost_micro_usd,
        deployment_cost_micro_usd,
        personal_cost_micro_usd,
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

/// Async metering seam plugged into `SpaceModel` and `Compactor` so every
/// upstream Model attempt runs one authoritative pre-attempt quota gate, holds
/// an in-flight reservation across the Provider request, and writes one
/// immutable ledger row immediately after the attempt finishes.
pub trait UsageMeter: Send + Sync {
    /// Provider scope of this metered Model.
    fn scope(&self) -> ProviderScope;

    /// Verifies quotas before sending one Provider attempt and acquires an
    /// optional RAII in-flight reservation guard that releases on drop.
    fn begin_attempt(
        &self,
        estimate: CallEstimate,
    ) -> BoxMeterFuture<'_, Result<Option<ReservationGuard>, String>>;

    /// Persists one upstream Model attempt's usage and cost immediately after
    /// the Provider answers (or fails with reported tokens/cost).
    fn record_attempt(
        &self,
        attempt: u32,
        usage: Usage,
        reported_cost_micro_usd: Option<u64>,
    ) -> BoxMeterFuture<'_, ()>;
}

/// Concrete `UsageMeter` bound to one Run (or one Compaction context).
pub struct RunUsageMeter {
    store: Arc<Store>,
    clock: Arc<dyn crate::clock::Clock>,
    delegated_models: Option<Arc<dyn DelegatedModels>>,
    space_id: Option<Id>,
    reservations: Option<Arc<QuotaReservations>>,
    worker_runtime: Option<Weak<WorkerRuntime>>,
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
    sequence: Arc<AtomicU64>,
}

impl RunUsageMeter {
    /// Builds a meter for one Run's Model calls.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        store: Arc<Store>,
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
            bot_id,
            bot_name,
            run_id,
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

    /// Attaches the Space runtime's in-flight reservation tracker.
    #[must_use]
    pub fn with_reservations(mut self, reservations: Arc<QuotaReservations>) -> Self {
        self.reservations = Some(reservations);
        self
    }

    /// Attaches this Space's Worker manager so Model debits wake running
    /// Hosted Computers directly without a global registry.
    #[must_use]
    pub fn with_worker_runtime(mut self, worker_runtime: Weak<WorkerRuntime>) -> Self {
        self.worker_runtime = Some(worker_runtime);
        self
    }

    fn worker_runtime(&self) -> Option<Arc<WorkerRuntime>> {
        self.worker_runtime.as_ref().and_then(Weak::upgrade)
    }

    /// Clones this meter for one Auto review call, priced as the reviewer
    /// Model and Provider rather than the Run's own.
    #[must_use]
    pub(crate) fn for_review(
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
                    store: &self.store,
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
            let seq = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
            let now = self.clock.now();
            let (cost_micro_usd, cache_savings_micro_usd, pricing_status) = calculate_call_billing(
                self.scope,
                self.pricing.as_ref(),
                usage,
                reported_cost_micro_usd,
            );
            // Include the retry attempt index and a fresh per-attempt UUID
            // alongside run_id, call_kind, and sequence so every upstream
            // attempt (including retries, resumed Runs, and mid-run
            // compactions) persists its own immutable row without colliding,
            // while Control Plane reconciliation reuses this exact key.
            let attempt_id = Id::new();
            let idempotency_key = format!(
                "{}:{}:{}:a{}:{}",
                self.run_id,
                self.call_kind.as_str(),
                seq,
                attempt,
                attempt_id
            );
            let row_id = Id::new();
            let is_deployment = self.scope == ProviderScope::Deployment;
            let row = UsageRecordRow {
                id: row_id,
                idempotency_key: idempotency_key.clone(),
                created_at: now.as_microseconds(),
                month_key: now.utc_month_key(),
                day_key: now.date(),
                acting_user_id: self.acting_user_id,
                bot_id: Some(self.bot_id),
                bot_name: Some(self.bot_name.clone()),
                run_id: Some(self.run_id),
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
            let persisted = match self.store.record_usage(&row).await {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!(
                        target: "neha::billing",
                        event = "billing.usage_record_failed",
                        run_id = %self.run_id,
                        attempt,
                        error = %error,
                        "failed to persist local Space usage ledger row"
                    );
                    false
                }
            };
            // A Space-provided Model call also spends the owner's monthly
            // limit, and a Space Model never reaches a Control Plane debit.
            // Wake the owner's running Hosted Computers even when this call
            // leaves the shared credit untouched.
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
                let debit = crate::seam::DeploymentUsageDebit {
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
                            && let Err(error) =
                                self.store.mark_deployment_usage_synced(row_id).await
                        {
                            mark_space_unsynced(space_id);
                            tracing::warn!(
                                target: "neha::billing",
                                event = "billing.deployment_mark_synced_failed",
                                %space_id,
                                run_id = %self.run_id,
                                error = %error,
                                "Control Plane debit committed, but marking local row synced failed"
                            );
                        }
                        let worker = self.worker_runtime();
                        if has_space_unsynced(space_id) {
                            reconcile_unsynced_deployment_usage(
                                &self.store,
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
                        // The local row still counts against the owner's
                        // monthly limit and the shared credit, so every
                        // running Hosted Computer re-checks rather than waiting
                        // for its next slice.
                        if persisted && let Some(worker) = self.worker_runtime() {
                            worker.notify_billing_change();
                        }
                        tracing::warn!(
                            target: "neha::billing",
                            event = "billing.deployment_debit_deferred",
                            %space_id,
                            run_id = %self.run_id,
                            attempt,
                            error = %error,
                            "deferred Deployment credit debit; will reconcile idempotently"
                        );
                    }
                }
            }
        })
    }
}

/// Replays every deferred Deployment debit for one Space: both the Model usage
/// ledger and the Hosted Compute usage ledger.
///
/// A Space restarts with its in-memory deferred markers empty, so each seam
/// (Model quota admission, Hosted Compute admission) must replay whichever
/// family it did not write itself. Both replays are idempotent.
pub async fn reconcile_all_unsynced_deployment_usage(
    store: &Store,
    delegated: &Arc<dyn DelegatedModels>,
    space_id: Id,
    worker_runtime: Option<&WorkerRuntime>,
) {
    reconcile_unsynced_deployment_usage(store, delegated, space_id, worker_runtime).await;
    reconcile_unsynced_compute_usage(store, delegated, space_id).await;
}

/// Replays any Deployment usage ledger rows whose Control Plane debit had to be deferred.
pub async fn reconcile_unsynced_deployment_usage(
    store: &Store,
    delegated: &Arc<dyn DelegatedModels>,
    space_id: Id,
    worker_runtime: Option<&WorkerRuntime>,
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
        let debit = crate::seam::DeploymentUsageDebit {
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
    store: &Store,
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
        let debit = crate::seam::ComputeUsageDebit {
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
    store: &Store,
    acting_user: Id,
    bot_filter: Option<Id>,
    now: Timestamp,
    usages: &mut HashMap<Id, crate::state::BotUsage>,
) {
    let Ok(rows) = store.usage_records(Some(acting_user), None, false).await else {
        return;
    };
    let now_micros = now.as_microseconds();
    let week_cutoff = now_micros.saturating_sub(7 * 24 * 60 * 60 * 1_000_000);
    let month_cutoff = now_micros.saturating_sub(30 * 24 * 60 * 60 * 1_000_000);
    for row in rows {
        let Some(bot_id) = row.bot_id else {
            continue;
        };
        if bot_filter.is_some_and(|filter| filter != bot_id) {
            continue;
        }
        let entry = usages.entry(bot_id).or_default();
        entry.total_cost_micro_usd = entry
            .total_cost_micro_usd
            .saturating_add(row.cost_micro_usd);
        entry.cache_savings_micro_usd = entry
            .cache_savings_micro_usd
            .saturating_add(row.cache_savings_micro_usd);
        if row.created_at <= now_micros && row.created_at >= month_cutoff {
            entry.last_30_days_cost_micro_usd = entry
                .last_30_days_cost_micro_usd
                .saturating_add(row.cost_micro_usd);
            if row.created_at >= week_cutoff {
                entry.last_7_days_cost_micro_usd = entry
                    .last_7_days_cost_micro_usd
                    .saturating_add(row.cost_micro_usd);
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deployment_scope_ignores_upstream_reported_cost() {
        let pricing = ModelPricing {
            input: 2_000_000,
            output: 4_000_000,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            context_over_200k: None,
        };
        let usage = Usage {
            uncached_input: 500_000,
            output: 250_000,
            ..Usage::default()
        };
        let (cost, _, status) =
            calculate_call_billing(ProviderScope::Deployment, Some(&pricing), usage, Some(999));
        assert_eq!(cost, 2_000_000);
        assert_eq!(status, PricingStatus::Priced);

        let (space_cost, _, space_status) =
            calculate_call_billing(ProviderScope::Space, Some(&pricing), usage, Some(999));
        assert_eq!(space_cost, 999);
        assert_eq!(space_status, PricingStatus::Reported);
    }

    #[test]
    fn quota_status_detects_low_and_exhausted_boundaries() {
        let now = Timestamp::now();
        let policy = StoredQuotaPolicy {
            default_monthly_limit_micro_usd: Some(20_000_000),
            ..StoredQuotaPolicy::default()
        };
        let ok = resolve_member_quota_status(now, &policy, None, 15_000_000);
        assert!(!ok.low_quota);
        assert!(!ok.exhausted);

        let low = resolve_member_quota_status(now, &policy, None, 16_500_000);
        assert!(low.low_quota);
        assert!(!low.exhausted);

        let full = resolve_member_quota_status(now, &policy, None, 20_000_000);
        assert!(!full.low_quota);
        assert!(full.exhausted);

        let unlimited = StoredMemberQuota {
            user_id: Id::new(),
            mode: MemberQuotaMode::Unlimited,
            monthly_limit_micro_usd: None,
            updated_at: 0,
            updated_by: Id::new(),
        };
        let exempt = resolve_member_quota_status(now, &policy, Some(&unlimited), 500_000_000);
        assert!(exempt.limit_micro_usd.is_none());
        assert!(!exempt.exhausted);
    }

    #[test]
    fn deployment_error_sanitizer_is_fail_closed() {
        assert_eq!(
            sanitize_deployment_model_error("invalid_argument", "Insufficient Balance"),
            DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE
        );
        assert_eq!(
            sanitize_deployment_model_error("invalid_argument", "invalid x-api-key: sk-123"),
            DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE
        );
        assert_eq!(
            sanitize_deployment_model_error("unavailable", "organization org-abc suspended"),
            DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE
        );
        assert_eq!(
            sanitize_deployment_model_error("context_too_large", "prompt exceeds context window"),
            "prompt exceeds context window"
        );
    }

    #[tokio::test]
    async fn resumed_run_and_repeated_compaction_meters_never_collide() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = crate::home::Home::open(dir.path()).expect("open home");
        let store = Arc::new(
            crate::store::Store::open(&home)
                .await
                .expect("sqlite store"),
        );
        let clock: Arc<dyn crate::clock::Clock> = Arc::new(crate::clock::SystemClock);
        let user_id = Id::new();
        let bot_id = Id::new();
        let run_id = Id::new();
        let provider_id = Id::new();
        let model_id = Id::new();
        let pricing = ModelPricing {
            input: 10_000_000, // $10/1M
            output: 20_000_000,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            context_over_200k: None,
        };
        let call_usage = Usage {
            uncached_input: 1_000, // $0.01 = 10_000 micro-USD
            ..Usage::default()
        };

        let meter_before_pause = RunUsageMeter::new(
            Arc::clone(&store),
            Arc::clone(&clock),
            None,
            None,
            user_id,
            bot_id,
            "Bot".to_owned(),
            run_id,
            UsageCallKind::Chat,
            ProviderScope::Space,
            provider_id,
            "Space Provider".to_owned(),
            model_id,
            "gpt-test".to_owned(),
            Some(pricing.clone()),
        );
        meter_before_pause.record_attempt(0, call_usage, None).await;
        // Pre-run and mid-run compaction meters derived from the same Run must not collide.
        let compact_a = meter_before_pause.for_compaction();
        let compact_b = meter_before_pause.for_compaction();
        compact_a.record_attempt(0, call_usage, None).await;
        compact_b.record_attempt(0, call_usage, None).await;

        // Fresh meter created on Run resume (after Approval/Question/recovery) for the same run_id.
        let meter_after_resume = RunUsageMeter::new(
            Arc::clone(&store),
            clock,
            None,
            None,
            user_id,
            bot_id,
            "Bot".to_owned(),
            run_id,
            UsageCallKind::Chat,
            ProviderScope::Space,
            provider_id,
            "Space Provider".to_owned(),
            model_id,
            "gpt-test".to_owned(),
            Some(pricing),
        );
        meter_after_resume.record_attempt(0, call_usage, None).await;

        let rows = store
            .usage_records(Some(user_id), None, false)
            .await
            .expect("read usage_records");
        assert_eq!(
            rows.len(),
            4,
            "all 4 calls must persist without key collision"
        );
        let unique_keys: HashSet<&str> = rows.iter().map(|r| r.idempotency_key.as_str()).collect();
        assert_eq!(unique_keys.len(), 4);
        let month = Timestamp::now().utc_month_key();
        let spent = store
            .member_month_space_spend(user_id, &month)
            .await
            .expect("month spend");
        assert_eq!(spent, 40_000, "all 4 calls ($0.01 each) must accumulate");
    }

    #[tokio::test]
    async fn a_group_mid_run_limit_refusal_hides_the_members_amounts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = crate::home::Home::open(dir.path()).expect("open home");
        let store = Arc::new(
            crate::store::Store::open(&home)
                .await
                .expect("sqlite store"),
        );
        let clock: Arc<dyn crate::clock::Clock> = Arc::new(crate::clock::SystemClock);
        let user_id = Id::new();
        let now = Timestamp::now();
        store
            .set_quota_policy(&StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(10_000),
                ..StoredQuotaPolicy::default()
            })
            .await
            .expect("the quota policy");
        store
            .record_usage(&summary_model_row(user_id, &now.date(), 10_000))
            .await
            .expect("the month already spent its limit");
        let pricing = ModelPricing {
            input: 1_000_000,
            output: 2_000_000,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            context_over_200k: None,
        };
        let meter = |call_kind| {
            RunUsageMeter::new(
                Arc::clone(&store),
                Arc::clone(&clock),
                None,
                None,
                user_id,
                Id::new(),
                "Bot".to_owned(),
                Id::new(),
                call_kind,
                ProviderScope::Space,
                Id::new(),
                "Space Provider".to_owned(),
                Id::new(),
                "priced-model".to_owned(),
                Some(pricing.clone()),
            )
        };

        let chat = meter(UsageCallKind::Chat);
        let private = chat
            .begin_attempt(CallEstimate::default())
            .await
            .expect_err("the monthly limit is exhausted");
        assert!(
            private.contains("$0.01"),
            "a private Chat may show the Member's amounts: {private}"
        );

        let group = meter(UsageCallKind::Group);
        let hidden = group
            .begin_attempt(CallEstimate::default())
            .await
            .expect_err("the monthly limit is exhausted");
        assert!(
            !hidden.contains('$'),
            "a Group refusal must not carry the Member's amounts: {hidden}"
        );
        assert!(hidden.contains("limit was reached"), "{hidden}");
    }

    #[test]
    fn unsynced_deployment_tracking_is_scoped_per_space() {
        let space_a = Id::new();
        let space_b = Id::new();
        mark_space_unsynced(space_a);
        mark_space_unsynced(space_b);
        assert!(has_space_unsynced(space_a));
        assert!(has_space_unsynced(space_b));

        clear_space_unsynced(space_b);
        assert!(
            has_space_unsynced(space_a),
            "reconciling Space B must not clear Space A's deferred debit flag"
        );
        assert!(!has_space_unsynced(space_b));

        clear_space_unsynced(space_a);
        assert!(!has_space_unsynced(space_a));
    }

    struct StubDelegatedModels {
        credit: Mutex<Result<Option<SpaceCreditSummary>, String>>,
        /// The credit this seam reports after one Hosted Compute debit lands.
        credit_after_compute_debit: Mutex<Option<SpaceCreditSummary>>,
        compute_policy: Mutex<ComputePolicy>,
        debit_ok: Mutex<bool>,
        catalog: Mutex<crate::seam::DeploymentModelCatalog>,
        recorded_debits: Mutex<Vec<crate::seam::DeploymentUsageDebit>>,
        recorded_compute_debits: Mutex<Vec<crate::seam::ComputeUsageDebit>>,
    }

    impl DelegatedModels for StubDelegatedModels {
        fn catalog(
            &self,
            _space_id: Id,
        ) -> crate::seam::BoxFuture<'_, Result<crate::seam::DeploymentModelCatalog, String>>
        {
            let catalog = self.catalog.lock().unwrap().clone();
            Box::pin(async move { Ok(catalog) })
        }

        fn resolve_runtime(
            &self,
            _space_id: Id,
            _model_id: Id,
        ) -> crate::seam::BoxFuture<'_, Result<Option<crate::seam::DeploymentModelRuntime>, String>>
        {
            Box::pin(async { Ok(None) })
        }

        fn space_credit(
            &self,
            _space_id: Id,
        ) -> crate::seam::BoxFuture<'_, Result<Option<SpaceCreditSummary>, String>> {
            let result = self.credit.lock().unwrap().clone();
            Box::pin(async move { result })
        }

        fn record_debit(
            &self,
            debit: crate::seam::DeploymentUsageDebit,
        ) -> crate::seam::BoxFuture<'_, Result<(), String>> {
            let ok = *self.debit_ok.lock().unwrap();
            if ok {
                self.recorded_debits.lock().unwrap().push(debit);
                Box::pin(async { Ok(()) })
            } else {
                Box::pin(async { Err("host db unreachable".to_owned()) })
            }
        }

        fn compute_policy(
            &self,
            _space_id: Id,
        ) -> crate::seam::BoxFuture<'_, Result<ComputePolicy, String>> {
            let policy = *self.compute_policy.lock().unwrap();
            Box::pin(async move { Ok(policy) })
        }

        fn record_compute_debit(
            &self,
            debit: crate::seam::ComputeUsageDebit,
        ) -> crate::seam::BoxFuture<'_, Result<SpaceCreditSummary, String>> {
            self.recorded_compute_debits.lock().unwrap().push(debit);
            let updated = self.credit_after_compute_debit.lock().unwrap().clone();
            match updated {
                Some(summary) => {
                    *self.credit.lock().unwrap() = Ok(Some(summary.clone()));
                    Box::pin(async move { Ok(summary) })
                }
                None => Box::pin(async { Err("host db unreachable".to_owned()) }),
            }
        }
    }

    #[tokio::test]
    async fn unsynced_deployment_spend_deducted_reconciles_model_id_and_separates_store_unavailable()
     {
        let dir = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(dir.path()).unwrap();
        let store = Arc::new(crate::store::Store::open(&home).await.unwrap());
        let space_id = Id::new();
        let provider_id = Id::new();
        let model_id = Id::new();
        let user_id = Id::new();
        let now = Timestamp::now();

        let catalog = crate::seam::DeploymentModelCatalog {
            providers: Vec::new(),
            models: vec![crate::state::ModelView {
                id: model_id,
                provider: provider_id,
                name: "hosted-pro".to_owned(),
                context_limit: 128_000,
                max_output: 8_192,
                reads_images: false,
                thinks: false,
                tools: true,
                thinking: None,
                thinking_levels: Vec::new(),
                source: None,
                overrides: None,
                display_name: None,
                status: None,
                release_date: None,
                metadata_unavailable: None,
                field_sources: None,
                pricing: Some(ModelPricing::free()),
                scope: ProviderScope::Deployment,
                is_default: true,
            }],
            default_model_id: Some(model_id),
            funded: true,
            ever_funded: true,
        };
        let stub = Arc::new(StubDelegatedModels {
            credit: Mutex::new(Ok(Some(build_credit_summary(1_000_000, 0, false, false)))),
            credit_after_compute_debit: Mutex::new(None),
            compute_policy: Mutex::new(ComputePolicy::free()),
            debit_ok: Mutex::new(false),
            catalog: Mutex::new(catalog),
            recorded_debits: Mutex::new(Vec::new()),
            recorded_compute_debits: Mutex::new(Vec::new()),
        });
        let delegated: Arc<dyn DelegatedModels> = stub.clone();

        // Persist an unsynced $1.00 Deployment row locally (simulating a deferred Host debit).
        let row_id = Id::new();
        store
            .record_usage(&UsageRecordRow {
                id: row_id,
                idempotency_key: format!("run:chat:1:a0:{row_id}"),
                created_at: now.as_microseconds(),
                month_key: now.utc_month_key(),
                day_key: now.date(),
                acting_user_id: user_id,
                bot_id: None,
                bot_name: None,
                run_id: None,
                call_kind: UsageCallKind::Chat,
                provider_scope: ProviderScope::Deployment,
                provider_id,
                provider_name: "Hosted".to_owned(),
                model_name: "hosted-pro".to_owned(),
                usage: Usage {
                    uncached_input: 500_000,
                    ..Usage::default()
                },
                cost_micro_usd: 1_000_000,
                cache_savings_micro_usd: 0,
                pricing_status: PricingStatus::Priced,
                deployment_synced: false,
            })
            .await
            .unwrap();

        // Even though Host DB still reports $1.00 remaining, check_quota_allowed subtracts
        // the unsynced local $1.00 spend and refuses with SpaceCreditExhausted.
        let refusal = check_quota_allowed(QuotaCheckContext {
            store: store.as_ref(),
            delegated_models: Some(&delegated),
            space_id: Some(space_id),
            reservations: None,
            worker_runtime: None,
            scope: ProviderScope::Deployment,
            model_name: "hosted-pro",
            model_priced: true,
            acting_user: user_id,
            now,
        })
        .await
        .unwrap_err();
        assert_eq!(
            refusal,
            QuotaRefusal::SpaceCreditExhausted {
                granted_micro_usd: 1_000_000,
                spent_micro_usd: 1_000_000,
            }
        );

        // Transient Control Plane credit read error maps to StoreUnavailable, NOT DeploymentPaused.
        *stub.credit.lock().unwrap() = Err("postgres connection reset".to_owned());
        let transient = check_quota_allowed(QuotaCheckContext {
            store: store.as_ref(),
            delegated_models: Some(&delegated),
            space_id: Some(space_id),
            reservations: None,
            worker_runtime: None,
            scope: ProviderScope::Deployment,
            model_name: "hosted-pro",
            model_priced: true,
            acting_user: user_id,
            now,
        })
        .await
        .unwrap_err();
        assert_eq!(transient, QuotaRefusal::StoreUnavailable);

        // Once Host DB recovers, reconciliation replays the debit with model_id resolved
        // from the catalog and clears unsynced local spend to zero.
        *stub.debit_ok.lock().unwrap() = true;
        reconcile_unsynced_deployment_usage(store.as_ref(), &delegated, space_id, None).await;
        assert_eq!(
            store.unsynced_deployment_spend_micro_usd().await.unwrap(),
            0
        );
        let debits = stub.recorded_debits.lock().unwrap();
        assert_eq!(debits.len(), 1);
        assert_eq!(debits[0].model_id, Some(model_id));
    }

    fn app_credit(granted_micro_usd: u64, spent_micro_usd: u64) -> SpaceCreditSummary {
        build_credit_summary(granted_micro_usd, spent_micro_usd, false, false)
    }

    #[tokio::test]
    async fn compute_admission_reconciles_both_ledgers_and_rereads_credit() {
        let dir = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(dir.path()).unwrap();
        let store = Arc::new(crate::store::Store::open(&home).await.unwrap());
        let space_id = Id::new();
        let owner = Id::new();
        let now = Timestamp::now();
        let unsynced_compute = || ComputeUsageRecordRow {
            id: Id::new(),
            idempotency_key: format!("compute:{space_id}:{}", Id::new()),
            created_at: now.as_microseconds(),
            month_key: now.utc_month_key(),
            day_key: now.date(),
            owner_user_id: owner,
            computer_id: Id::new(),
            computer_name: "Computer".to_owned(),
            is_default: true,
            session_id: "session".to_owned(),
            slice_index: 0,
            duration_seconds: 60,
            billing_scope: ComputeBillingScope::Deployment,
            rate_micro_usd_per_hour: 60_000,
            cost_micro_usd: 60_000,
            deployment_synced: false,
        };
        store
            .record_compute_usage(unsynced_compute())
            .await
            .unwrap();
        assert!(store.unsynced_deployment_pending().await.unwrap());

        let stub = Arc::new(StubDelegatedModels {
            credit: Mutex::new(Ok(Some(app_credit(1_000_000, 0)))),
            // The replay itself exhausts the balance: a stale pre-reconcile
            // snapshot would still admit the Computer owner.
            credit_after_compute_debit: Mutex::new(Some(app_credit(1_000_000, 1_000_000))),
            compute_policy: Mutex::new(ComputePolicy {
                rate_micro_usd_per_hour: 60_000,
                paused: false,
            }),
            debit_ok: Mutex::new(true),
            catalog: Mutex::new(crate::seam::DeploymentModelCatalog::default()),
            recorded_debits: Mutex::new(Vec::new()),
            recorded_compute_debits: Mutex::new(Vec::new()),
        });
        let delegated: Arc<dyn DelegatedModels> = stub.clone();
        let compute_ctx = || ComputeCheckContext {
            store: store.as_ref(),
            delegated_models: Some(&delegated),
            space_id: Some(space_id),
            owner,
            acting_user: owner,
            now,
            fixed_policy: ComputePolicy::free(),
            pricing: None,
            worker_runtime: None,
        };
        let refusal = check_compute_allowed(compute_ctx()).await.unwrap_err();
        assert_eq!(
            refusal,
            ComputeRefusal::SpaceCreditExhausted {
                granted_micro_usd: 1_000_000,
                spent_micro_usd: 1_000_000,
            },
            "admission must read the credit after the replayed debit lands"
        );
        assert_eq!(stub.recorded_compute_debits.lock().unwrap().len(), 1);
        assert!(
            store.unsynced_compute_usage().await.unwrap().is_empty(),
            "reconciled Compute rows are marked synced"
        );

        // The reverse direction: a Model quota check replays a deferred Compute
        // row it did not write itself.
        *stub.credit.lock().unwrap() = Ok(Some(app_credit(2_000_000, 0)));
        *stub.credit_after_compute_debit.lock().unwrap() = Some(app_credit(2_000_000, 60_000));
        store
            .record_compute_usage(unsynced_compute())
            .await
            .unwrap();
        check_quota_allowed(QuotaCheckContext {
            store: store.as_ref(),
            delegated_models: Some(&delegated),
            space_id: Some(space_id),
            reservations: None,
            worker_runtime: None,
            scope: ProviderScope::Deployment,
            model_name: "hosted-pro",
            model_priced: true,
            acting_user: owner,
            now,
        })
        .await
        .expect("a funded Space admits the Model call");
        assert!(
            store.unsynced_compute_usage().await.unwrap().is_empty(),
            "evaluate_quota must replay deferred Compute slices"
        );

        // And the Compute admission seam replays a deferred Model row.
        store
            .record_usage(&UsageRecordRow {
                id: Id::new(),
                idempotency_key: format!("{space_id}:run:chat:0"),
                created_at: now.as_microseconds(),
                month_key: now.utc_month_key(),
                day_key: now.date(),
                acting_user_id: owner,
                bot_id: None,
                bot_name: None,
                run_id: None,
                call_kind: UsageCallKind::Chat,
                provider_scope: ProviderScope::Deployment,
                provider_id: Id::new(),
                provider_name: "Hosted".to_owned(),
                model_name: "hosted-pro".to_owned(),
                usage: Usage::default(),
                cost_micro_usd: 1_000,
                cache_savings_micro_usd: 0,
                pricing_status: PricingStatus::Priced,
                deployment_synced: false,
            })
            .await
            .unwrap();
        *stub.credit.lock().unwrap() = Ok(Some(app_credit(2_000_000, 0)));
        check_compute_allowed(compute_ctx())
            .await
            .expect("the funded Space admits the Computer");
        assert_eq!(stub.recorded_debits.lock().unwrap().len(), 1);
        assert_eq!(
            store.unsynced_deployment_spend_micro_usd().await.unwrap(),
            0,
            "check_compute_allowed must replay deferred Model rows"
        );
    }

    #[test]
    fn model_only_period_spend_does_not_double_count_compute() {
        let user = Id::new();
        // The quota authority counts Model + Hosted Compute together.
        let month_spend = HashMap::from([(user, 400_000)]);
        let compute = HashMap::from([(
            user,
            MemberComputeTotals {
                cost_micro_usd: 100_000,
                seconds: 3_600,
                sessions: 1,
            },
        )]);
        let period = model_period_spend_by_member(&month_spend, &compute);
        assert_eq!(period[&user].0, 300_000);

        let mut state = State::default();
        state.users.insert(
            user,
            crate::state::UserView {
                id: user,
                display_name: "Member".to_owned(),
                role: Role::Member,
                authenticator: false,
            },
        );
        let rows = build_member_usage_rows(
            &state,
            &StoredQuotaPolicy::default(),
            &[],
            &month_spend,
            &compute,
            &period,
            Timestamp::now(),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].period_spent_micro_usd, rows[0].month_spent_micro_usd,
            "reported period spend must equal the quota month spend"
        );
        assert_eq!(rows[0].period_spent_micro_usd, 400_000);
        assert_eq!(rows[0].compute_cost_micro_usd, 100_000);
    }

    #[tokio::test]
    async fn concurrent_quota_reservations_admit_one_block_second_and_release_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(dir.path()).unwrap();
        let store = Arc::new(crate::store::Store::open(&home).await.unwrap());
        let reservations = Arc::new(QuotaReservations::default());
        let user_id = Id::new();
        let now = Timestamp::now();

        // Member has $0.15 remaining; a single call estimates $0.20.
        store
            .set_quota_policy(&StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(150_000),
                ..StoredQuotaPolicy::default()
            })
            .await
            .unwrap();

        let make_ctx = || QuotaCheckContext {
            store: store.as_ref(),
            delegated_models: None,
            space_id: None,
            reservations: Some(&reservations),
            worker_runtime: None,
            scope: ProviderScope::Space,
            model_name: "priced-model",
            model_priced: true,
            acting_user: user_id,
            now,
        };

        // Call 1: remaining > 0 and active == 0 -> admitted!
        let guard1 = check_and_reserve_quota(make_ctx(), 200_000)
            .await
            .expect("first in-flight call must be admitted")
            .expect("guard acquired");
        assert_eq!(reservations.member_snapshot(user_id), (200_000, 1));

        // Call 2 concurrently: reservation covers remaining -> refused!
        let blocked = check_and_reserve_quota(make_ctx(), 200_000)
            .await
            .unwrap_err();
        assert!(matches!(blocked, QuotaRefusal::MemberLimitExceeded { .. }));
        // Preflight check also sees active reservation.
        assert!(matches!(
            check_quota_allowed(make_ctx()).await.unwrap_err(),
            QuotaRefusal::MemberLimitExceeded { .. }
        ));

        // Drop guard1 -> reservation releases immediately and Call 3 is admitted!
        drop(guard1);
        assert_eq!(reservations.member_snapshot(user_id), (0, 0));
        let guard3 = check_and_reserve_quota(make_ctx(), 200_000)
            .await
            .expect("admitted again after guard dropped");
        drop(guard3);

        // Same invariant holds for Deployment credit balance across concurrent Members.
        let space_id = Id::new();
        let stub = Arc::new(StubDelegatedModels {
            credit: Mutex::new(Ok(Some(build_credit_summary(150_000, 0, false, false)))),
            credit_after_compute_debit: Mutex::new(None),
            compute_policy: Mutex::new(ComputePolicy::free()),
            debit_ok: Mutex::new(true),
            catalog: Mutex::new(crate::seam::DeploymentModelCatalog::default()),
            recorded_debits: Mutex::new(Vec::new()),
            recorded_compute_debits: Mutex::new(Vec::new()),
        });
        let delegated: Arc<dyn DelegatedModels> = stub;
        store
            .set_quota_policy(&StoredQuotaPolicy::default())
            .await
            .unwrap();
        let dep_ctx = |uid| QuotaCheckContext {
            store: store.as_ref(),
            delegated_models: Some(&delegated),
            space_id: Some(space_id),
            reservations: Some(&reservations),
            worker_runtime: None,
            scope: ProviderScope::Deployment,
            model_name: "hosted-pro",
            model_priced: true,
            acting_user: uid,
            now,
        };
        let dep_guard1 = check_and_reserve_quota(dep_ctx(Id::new()), 200_000)
            .await
            .expect("first Deployment call admitted")
            .expect("deployment guard");
        assert_eq!(reservations.deployment_snapshot(), (200_000, 1));
        let dep_blocked = check_and_reserve_quota(dep_ctx(Id::new()), 200_000)
            .await
            .unwrap_err();
        assert!(matches!(
            dep_blocked,
            QuotaRefusal::SpaceCreditExhausted { .. }
        ));
        drop(dep_guard1);
        assert_eq!(reservations.deployment_snapshot(), (0, 0));
    }

    #[tokio::test]
    async fn unpriced_space_model_rule_and_runnable_filter() {
        let dir = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(dir.path()).unwrap();
        let store = Arc::new(crate::store::Store::open(&home).await.unwrap());
        let user_id = Id::new();
        let now = Timestamp::now();

        let check = |model_priced| {
            check_quota_allowed(QuotaCheckContext {
                store: store.as_ref(),
                delegated_models: None,
                space_id: None,
                reservations: None,
                worker_runtime: None,
                scope: ProviderScope::Space,
                model_name: "custom-llm",
                model_priced,
                acting_user: user_id,
                now,
            })
        };

        // No limit (unlimited) -> unpriced Space Model is allowed.
        assert!(check(false).await.is_ok());

        // Finite limit ($20) -> unpriced Space Model is refused with UnpricedModelBlocked.
        store
            .set_quota_policy(&StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(20_000_000),
                ..StoredQuotaPolicy::default()
            })
            .await
            .unwrap();
        let refusal = check(false).await.unwrap_err();
        assert_eq!(
            refusal,
            QuotaRefusal::UnpricedModelBlocked {
                model_name: "custom-llm".to_owned()
            }
        );
        assert!(refusal.message().contains("custom-llm"));
        assert!(refusal.message().contains("Free ($0)"));

        // Explicitly priced (including $0 Free) -> allowed under finite limit.
        assert!(check(true).await.is_ok());

        // Member explicitly marked Unlimited -> unpriced Space Model allowed again.
        store
            .set_member_quota(&StoredMemberQuota {
                user_id,
                mode: MemberQuotaMode::Unlimited,
                monthly_limit_micro_usd: None,
                updated_at: now.as_microseconds(),
                updated_by: user_id,
            })
            .await
            .unwrap();
        assert!(check(false).await.is_ok());

        // unpriced_space_models excludes non-tool (`tools == false`) and Personal models.
        let mut state = State::default();
        let space_provider = Id::new();
        let personal_provider = Id::new();
        state.providers.insert(
            space_provider,
            crate::state::ProviderView {
                id: space_provider,
                protocol: "chat_completions".to_owned(),
                base_url: "https://api.example.com/v1".to_owned(),
                vendor: Some("custom".to_owned()),
                metadata_vendor: None,
                discovery_mode: None,
                owner: None,
                scope: ProviderScope::Space,
                name: None,
                enabled: None,
            },
        );
        state.providers.insert(
            personal_provider,
            crate::state::ProviderView {
                id: personal_provider,
                protocol: "chat_completions".to_owned(),
                base_url: "https://personal.example.com/v1".to_owned(),
                vendor: Some("personal".to_owned()),
                metadata_vendor: None,
                discovery_mode: None,
                owner: Some(user_id),
                scope: ProviderScope::Personal,
                name: None,
                enabled: None,
            },
        );
        let mk_model = |id: Id, provider: Id, name: &str, tools: bool, scope: ProviderScope| {
            crate::state::ModelView {
                id,
                provider,
                name: name.to_owned(),
                context_limit: 128_000,
                max_output: 8_192,
                reads_images: false,
                thinks: false,
                tools,
                thinking: None,
                thinking_levels: Vec::new(),
                source: None,
                overrides: None,
                display_name: None,
                status: None,
                release_date: None,
                metadata_unavailable: None,
                field_sources: None,
                pricing: None,
                scope,
                is_default: false,
            }
        };
        let runnable = Id::new();
        let text_only = Id::new();
        let personal = Id::new();
        state.models.insert(
            runnable,
            mk_model(
                runnable,
                space_provider,
                "runnable-unpriced",
                true,
                ProviderScope::Space,
            ),
        );
        state.models.insert(
            text_only,
            mk_model(
                text_only,
                space_provider,
                "embed-no-tools",
                false,
                ProviderScope::Space,
            ),
        );
        state.models.insert(
            personal,
            mk_model(
                personal,
                personal_provider,
                "personal-unpriced",
                true,
                ProviderScope::Personal,
            ),
        );
        let hints = unpriced_space_models(&state);
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].model_id, runnable);
    }

    fn summary_model_row(user: Id, day: &str, cost_micro_usd: u64) -> UsageRecordRow {
        UsageRecordRow {
            id: Id::new(),
            idempotency_key: format!("run:chat:1:a0:{}", Id::new()),
            created_at: Timestamp::now().as_microseconds(),
            month_key: day[..7].to_owned(),
            day_key: day.to_owned(),
            acting_user_id: user,
            bot_id: None,
            bot_name: None,
            run_id: None,
            call_kind: UsageCallKind::Chat,
            provider_scope: ProviderScope::Space,
            provider_id: Id::new(),
            provider_name: "Space".to_owned(),
            model_name: "model".to_owned(),
            usage: Usage {
                uncached_input: 1_000,
                output: 500,
                ..Usage::default()
            },
            cost_micro_usd,
            cache_savings_micro_usd: 0,
            pricing_status: PricingStatus::Priced,
            deployment_synced: true,
        }
    }

    fn summary_compute_row(
        owner: Id,
        computer: Id,
        day: &str,
        session: &str,
        seconds: u64,
        cost_micro_usd: u64,
    ) -> ComputeUsageRecordRow {
        ComputeUsageRecordRow {
            id: Id::new(),
            idempotency_key: format!("compute:space:{session}:0"),
            created_at: Timestamp::now().as_microseconds(),
            month_key: day[..7].to_owned(),
            day_key: day.to_owned(),
            owner_user_id: owner,
            computer_id: computer,
            computer_name: "Default Computer".to_owned(),
            is_default: true,
            session_id: session.to_owned(),
            slice_index: 0,
            duration_seconds: seconds,
            billing_scope: ComputeBillingScope::Space,
            rate_micro_usd_per_hour: 60_000,
            cost_micro_usd,
            deployment_synced: true,
        }
    }

    fn provider_fixture(id: Id, name: &str, owner: Option<Id>) -> crate::state::ProviderView {
        crate::state::ProviderView {
            id,
            protocol: "chat_completions".to_owned(),
            base_url: "https://example.invalid/v1".to_owned(),
            vendor: None,
            metadata_vendor: None,
            discovery_mode: None,
            owner,
            scope: if owner.is_some() {
                ProviderScope::Personal
            } else {
                ProviderScope::Space
            },
            name: Some(name.to_owned()),
            enabled: None,
        }
    }

    fn model_row(
        user: Id,
        day: &str,
        provider_scope: ProviderScope,
        provider_id: Id,
        provider_name: &str,
        cost_micro_usd: u64,
    ) -> UsageRecordRow {
        let mut row = summary_model_row(user, day, cost_micro_usd);
        row.provider_scope = provider_scope;
        row.provider_id = provider_id;
        row.provider_name = provider_name.to_owned();
        row.model_name = "shared-model".to_owned();
        row
    }

    fn space_row(user: Id, day: &str, provider: Id, name: &str, cost: u64) -> UsageRecordRow {
        model_row(user, day, ProviderScope::Space, provider, name, cost)
    }

    #[test]
    fn usage_summary_splits_sources_and_withholds_hidden_ids() {
        let now = Timestamp::now();
        let day = now.date();
        let [
            user,
            other_user,
            renamed,
            twin,
            deleted,
            deployment,
            personal,
            other_personal,
        ] = std::array::from_fn(|_| Id::new());
        let mut state = State::default();
        state
            .providers
            .insert(renamed, provider_fixture(renamed, "Twin", None));
        state
            .providers
            .insert(twin, provider_fixture(twin, "Twin", None));
        state
            .providers
            .insert(personal, provider_fixture(personal, "Mine", Some(user)));
        state.providers.insert(
            other_personal,
            provider_fixture(other_personal, "Theirs", Some(other_user)),
        );
        // One Provider was renamed from "Twin (old)" while another now carries
        // that name; their equal costs tie the sort. The deleted row keeps a
        // snapshot written before labels were credential-free.
        let rows = vec![
            space_row(user, &day, renamed, "Twin (old)", 50),
            space_row(user, &day, twin, "Twin", 700),
            space_row(user, &day, renamed, "Twin", 700),
            space_row(
                user,
                &day,
                deleted,
                "https://user:s3cret@deleted.invalid/v1?token=abc",
                200,
            ),
            model_row(
                user,
                &day,
                ProviderScope::Deployment,
                deployment,
                "deployment.invalid",
                300,
            ),
            model_row(user, &day, ProviderScope::Personal, personal, "Mine", 400),
            model_row(
                user,
                &day,
                ProviderScope::Personal,
                other_personal,
                "Theirs",
                600,
            ),
        ];

        let me = aggregate_usage_summary(
            UsageQueryScope::Me,
            UsagePeriod::Month,
            UsageKindFilter::All,
            user,
            &rows,
            &[],
            &state,
            &[provider_fixture(deployment, "Hosted", None)],
            &StoredQuotaPolicy::default(),
            &[],
            &HashMap::new(),
            None,
            None,
            ComputePolicy::free(),
            now,
        );
        assert_eq!((me.call_count, me.total_cost_micro_usd), (7, 2_950));
        assert_eq!(me.by_model.len(), 7);
        let tied: Vec<_> = me
            .by_model
            .iter()
            .take(2)
            .map(|row| row.provider_id)
            .collect();
        assert!(tied[0] < tied[1], "a tie orders by the real Provider id");
        let renamed_rows: Vec<_> = me
            .by_model
            .iter()
            .filter(|row| row.provider_id == Some(renamed))
            .collect();
        assert_eq!(renamed_rows.len(), 2);
        assert!(
            renamed_rows
                .iter()
                .any(|row| row.provider_name == "Twin (old)" && row.cost_micro_usd == 50)
        );
        assert!(
            renamed_rows
                .iter()
                .any(|row| row.provider_name == "Twin" && row.cost_micro_usd == 700)
        );
        assert_eq!(
            me.by_model
                .iter()
                .find(|row| row.provider_id == Some(twin))
                .map(|row| row.cost_micro_usd),
            Some(700),
            "the other Twin keeps only its own amount, never the old label's"
        );
        let row = |name: &str| {
            me.by_model
                .iter()
                .find(|row| row.provider_name == name)
                .expect("a by_model row for the snapshot label")
        };
        for (name, id) in [
            ("deployment.invalid", Some(deployment)),
            ("Mine", Some(personal)),
            ("deleted.invalid", None),
            ("Theirs", None),
        ] {
            assert_eq!(row(name).provider_id, id, "{name}");
        }
        assert_eq!(row("deleted.invalid").cost_micro_usd, 200);
        let hosted = rows
            .iter()
            .find(|r| r.provider_scope == ProviderScope::Deployment)
            .unwrap();
        assert_eq!(visible_provider_id(hosted, user, &state, &[]), None);
        assert_eq!(
            [
                safe_provider_label("https://user:s3cret@api.example.invalid/v1?token=abc"),
                safe_provider_label("gateway:8080/v1?api_key=SECRET"),
                safe_provider_label("[::1]:8080/v1?key=SECRET"),
                safe_provider_label("//internal_api/v1?key=SECRET"),
                safe_provider_label("gateway?token=SECRET"),
                safe_provider_label("https://bad address/?key=SECRET"),
            ],
            [
                "api.example.invalid",
                "gateway:8080",
                "[::1]:8080",
                "internal_api",
                "gateway",
                "Provider"
            ]
        );
        for name in ["AC/DC", "North / South", "What? Models"] {
            assert_eq!(safe_provider_label(name), name);
        }
        assert_eq!(safe_provider_label("gateway/token-secret"), "gateway");
        let mut unnamed = provider_fixture(Id::new(), "unused", None);
        unnamed.name = None;
        unnamed.base_url = "https://user:s3cret@api.example.invalid/v1?token=abc".to_owned();
        assert_eq!(provider_label(&unnamed), "api.example.invalid");
    }

    #[test]
    fn usage_summary_splits_compute_and_applies_the_kind_filter() {
        let now = Timestamp::now();
        let day = now.date();
        let user = Id::new();
        let computer = Id::new();
        let model_rows = vec![summary_model_row(user, &day, 1_000)];
        let compute_rows = vec![
            summary_compute_row(user, computer, &day, "session-a", 30, 500),
            summary_compute_row(user, computer, &day, "session-a", 60, 250),
            summary_compute_row(user, computer, &day, "session-b", 10, 0),
        ];
        let policy = StoredQuotaPolicy::default();
        let month = HashMap::from([(user, 1_750)]);
        let compute_policy = ComputePolicy {
            rate_micro_usd_per_hour: 60_000,
            paused: false,
        };
        let aggregate = |kind: UsageKindFilter, scope: UsageQueryScope| {
            aggregate_usage_summary(
                scope,
                UsagePeriod::Month,
                kind,
                user,
                &model_rows,
                &compute_rows,
                &State::default(),
                &[],
                &policy,
                &[],
                &month,
                None,
                None,
                compute_policy,
                now,
            )
        };

        let all = aggregate(UsageKindFilter::All, UsageQueryScope::Me);
        assert_eq!(all.model_cost_micro_usd, 1_000);
        assert_eq!(all.compute_cost_micro_usd, 750);
        assert_eq!(all.compute_seconds, 100);
        assert_eq!(all.compute_sessions, 2);
        assert_eq!(all.total_cost_micro_usd, 1_750);
        assert_eq!(all.model_cost_micro_usd + all.compute_cost_micro_usd, 1_750);
        assert_eq!(all.compute_rate_micro_usd_per_hour, 60_000);
        assert!(!all.hosted_compute_paused);
        assert_eq!(all.by_computer.len(), 1);
        assert!(all.by_computer[0].deleted);
        assert_eq!(all.by_computer[0].computer_id, None);
        assert_eq!(all.by_computer[0].computer_name, "Default Computer");
        assert_eq!(all.by_computer[0].sessions, 2);
        assert_eq!(all.by_computer[0].seconds, 100);
        assert_eq!(all.by_computer[0].cost_micro_usd, 750);
        assert_eq!(all.daily.len(), 1);
        assert_eq!(all.daily[0].cost_micro_usd, 1_750);
        assert_eq!(all.daily[0].compute_cost_micro_usd, 750);
        assert_eq!(all.daily[0].compute_seconds, 100);

        let model_only = aggregate(UsageKindFilter::Model, UsageQueryScope::Me);
        assert_eq!(model_only.total_cost_micro_usd, 1_000);
        assert_eq!(model_only.compute_cost_micro_usd, 0);
        assert_eq!(model_only.compute_seconds, 0);
        assert_eq!(model_only.compute_sessions, 0);
        assert!(model_only.by_computer.is_empty());
        assert_eq!(model_only.daily[0].compute_cost_micro_usd, 0);
        // The rate and pause state are always reported.
        assert_eq!(model_only.compute_rate_micro_usd_per_hour, 60_000);

        let compute_only = aggregate(UsageKindFilter::Compute, UsageQueryScope::Me);
        assert_eq!(compute_only.total_cost_micro_usd, 750);
        assert_eq!(compute_only.model_cost_micro_usd, 0);
        assert_eq!(compute_only.usage, Usage::default());
        assert_eq!(compute_only.call_count, 0);
        assert_eq!(compute_only.run_count, 0);
        assert!(compute_only.by_model.is_empty());
        assert!(compute_only.by_bot.is_empty());
        assert!(compute_only.by_origin.is_empty());
        assert_eq!(compute_only.by_computer.len(), 1);
    }

    #[test]
    fn space_usage_member_rows_report_compute_by_owner() {
        let now = Timestamp::now();
        let day = now.date();
        let user = Id::new();
        let computer = Id::new();
        let mut state = State::default();
        state.users.insert(
            user,
            crate::state::UserView {
                id: user,
                display_name: "Ada".to_owned(),
                role: Role::Owner,
                authenticator: false,
            },
        );
        let model_rows = vec![summary_model_row(user, &day, 400)];
        let compute_rows = vec![
            summary_compute_row(user, computer, &day, "session-a", 20, 100),
            summary_compute_row(user, computer, &day, "session-b", 40, 200),
        ];
        let month = HashMap::from([(user, 700)]);
        let summary = aggregate_usage_summary(
            UsageQueryScope::Space,
            UsagePeriod::Month,
            UsageKindFilter::All,
            user,
            &model_rows,
            &compute_rows,
            &state,
            &[],
            &StoredQuotaPolicy::default(),
            &[],
            &month,
            None,
            None,
            ComputePolicy::free(),
            now,
        );
        assert_eq!(summary.by_member.len(), 1);
        let member = &summary.by_member[0];
        assert_eq!(member.month_spent_micro_usd, 700);
        assert_eq!(member.compute_cost_micro_usd, 300);
        assert_eq!(member.compute_seconds, 60);
        assert_eq!(member.compute_sessions, 2);
        assert_eq!(member.period_spent_micro_usd, 700);
    }

    #[tokio::test]
    async fn usage_meter_and_reconciliation_wake_worker_runtime_directly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = crate::home::Home::open(dir.path()).expect("open home");
        let store = Arc::new(
            crate::store::Store::open(&home)
                .await
                .expect("sqlite store"),
        );
        let clock: Arc<dyn crate::clock::Clock> = Arc::new(crate::clock::SystemClock);
        let worker = WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "secret",
            false,
            std::time::Duration::from_secs(60),
        ))
        .expect("worker runtime");
        let space_id = Id::new();
        let user_id = Id::new();
        let pricing = ModelPricing {
            input: 1_000_000,
            output: 1_000_000,
            ..ModelPricing::free()
        };
        let call_usage = Usage {
            uncached_input: 1_000,
            ..Usage::default()
        };

        // Space-scoped Model calls wake only the acting owner on the attached WorkerRuntime.
        let space_meter = RunUsageMeter::new(
            Arc::clone(&store),
            Arc::clone(&clock),
            None,
            None,
            user_id,
            Id::new(),
            "Bot".to_owned(),
            Id::new(),
            UsageCallKind::Chat,
            ProviderScope::Space,
            Id::new(),
            "Space Provider".to_owned(),
            Id::new(),
            "space-model".to_owned(),
            Some(pricing.clone()),
        )
        .with_worker_runtime(Arc::downgrade(&worker));
        space_meter.record_attempt(0, call_usage, None).await;
        let recheck = worker.take_billing_recheck();
        assert!(!recheck.all);
        assert_eq!(recheck.owners, HashSet::from([user_id]));

        // Compaction and review meters inherit the weak WorkerRuntime handle.
        space_meter
            .for_compaction()
            .record_attempt(0, call_usage, None)
            .await;
        assert_eq!(
            worker.take_billing_recheck().owners,
            HashSet::from([user_id])
        );
        space_meter
            .for_review(
                ProviderScope::Space,
                Id::new(),
                "Review Provider".to_owned(),
                Id::new(),
                "review-model".to_owned(),
                Some(pricing.clone()),
            )
            .record_attempt(0, call_usage, None)
            .await;
        assert_eq!(
            worker.take_billing_recheck().owners,
            HashSet::from([user_id])
        );

        // Deployment-scoped calls and deferred debit replays wake every running Computer.
        let stub = Arc::new(StubDelegatedModels {
            credit: Mutex::new(Ok(Some(app_credit(1_000_000, 0)))),
            credit_after_compute_debit: Mutex::new(None),
            compute_policy: Mutex::new(ComputePolicy::free()),
            debit_ok: Mutex::new(true),
            catalog: Mutex::new(crate::seam::DeploymentModelCatalog::default()),
            recorded_debits: Mutex::new(Vec::new()),
            recorded_compute_debits: Mutex::new(Vec::new()),
        });
        let delegated: Arc<dyn DelegatedModels> = stub.clone();
        let deployment_meter = RunUsageMeter::new(
            Arc::clone(&store),
            clock,
            Some(Arc::clone(&delegated)),
            Some(space_id),
            user_id,
            Id::new(),
            "Bot".to_owned(),
            Id::new(),
            UsageCallKind::Chat,
            ProviderScope::Deployment,
            Id::new(),
            "Hosted".to_owned(),
            Id::new(),
            "hosted-model".to_owned(),
            Some(pricing),
        )
        .with_worker_runtime(Arc::downgrade(&worker));
        deployment_meter.record_attempt(0, call_usage, None).await;
        assert!(worker.take_billing_recheck().all);

        // Deferred debits still wake on local persistence, and replay wakes again on sync.
        *stub.debit_ok.lock().unwrap() = false;
        deployment_meter.record_attempt(1, call_usage, None).await;
        assert!(worker.take_billing_recheck().all);

        *stub.debit_ok.lock().unwrap() = true;
        reconcile_unsynced_deployment_usage(store.as_ref(), &delegated, space_id, Some(&worker))
            .await;
        assert!(worker.take_billing_recheck().all);

        // Dropping the WorkerRuntime leaves the weak handle inert.
        drop(worker);
        deployment_meter.record_attempt(2, call_usage, None).await;
    }

    #[tokio::test]
    async fn check_compute_allowed_enforces_precedence_across_all_policy_states() {
        let dir = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(dir.path()).unwrap();
        let store = Arc::new(crate::store::Store::open(&home).await.unwrap());
        let space_id = Id::new();
        let owner = Id::new();
        let now = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let day = now.date();
        // Record $0.05 spent for `owner`, then toggle default monthly limit between
        // $0.05 (exhausted) and $1.00 (within limit).
        store
            .record_usage(&summary_model_row(owner, &day, 50_000))
            .await
            .unwrap();

        for paused in [false, true] {
            for suspended in [false, true] {
                for free_rate in [false, true] {
                    for owner_exhausted in [false, true] {
                        for credit_exhausted in [false, true] {
                            let limit = if owner_exhausted { 50_000 } else { 1_000_000 };
                            store
                                .set_quota_policy(&StoredQuotaPolicy {
                                    default_monthly_limit_micro_usd: Some(limit),
                                    ..StoredQuotaPolicy::default()
                                })
                                .await
                                .unwrap();
                            let rate = if free_rate { 0 } else { 60_000 };
                            let credit = build_credit_summary(
                                100_000,
                                if credit_exhausted { 100_000 } else { 10_000 },
                                suspended,
                                false,
                            );
                            let stub: Arc<dyn DelegatedModels> = Arc::new(StubDelegatedModels {
                                credit: Mutex::new(Ok(Some(credit))),
                                credit_after_compute_debit: Mutex::new(None),
                                compute_policy: Mutex::new(ComputePolicy {
                                    rate_micro_usd_per_hour: rate,
                                    paused,
                                }),
                                debit_ok: Mutex::new(true),
                                catalog: Mutex::new(crate::seam::DeploymentModelCatalog::default()),
                                recorded_debits: Mutex::new(Vec::new()),
                                recorded_compute_debits: Mutex::new(Vec::new()),
                            });
                            let res = check_compute_allowed(ComputeCheckContext {
                                store: store.as_ref(),
                                delegated_models: Some(&stub),
                                space_id: Some(space_id),
                                owner,
                                acting_user: owner,
                                now,
                                fixed_policy: ComputePolicy::free(),
                                pricing: None,
                                worker_runtime: None,
                            })
                            .await;
                            let case = format!(
                                "paused={paused} suspended={suspended} free={free_rate} owner_exhausted={owner_exhausted} credit_exhausted={credit_exhausted}"
                            );
                            if paused {
                                assert_eq!(res, Err(ComputeRefusal::Paused), "{case}");
                            } else if free_rate {
                                if suspended {
                                    assert_eq!(res, Err(ComputeRefusal::SpaceSuspended), "{case}");
                                } else {
                                    assert_eq!(res, Ok(()), "{case}");
                                }
                            } else if owner_exhausted {
                                assert!(
                                    matches!(res, Err(ComputeRefusal::OwnerLimitExceeded { .. })),
                                    "{case}: {res:?}"
                                );
                            } else if suspended {
                                assert_eq!(res, Err(ComputeRefusal::SpaceSuspended), "{case}");
                            } else if credit_exhausted {
                                assert!(
                                    matches!(res, Err(ComputeRefusal::SpaceCreditExhausted { .. })),
                                    "{case}: {res:?}"
                                );
                            } else {
                                assert_eq!(res, Ok(()), "{case}");
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod proptests {
    use neha::id::Id;
    use neha::time::Timestamp;
    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    use super::{
        MemberQuotaMode, StoredMemberQuota, StoredQuotaPolicy, resolve_member_quota_status,
    };

    fn config() -> ProptestConfig {
        ProptestConfig {
            cases: 128,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x4e65_6861_003c),
            ..ProptestConfig::default()
        }
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn resolve_member_quota_status_obeys_mode_and_threshold_invariants(
            default_limit in prop::option::of(0_u64..=50_000_000),
            override_kind in 0_u8..=3,
            custom_limit in prop::option::of(0_u64..=50_000_000),
            spent in 0_u64..=60_000_000,
        ) {
            let now = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
            let policy = StoredQuotaPolicy {
                default_monthly_limit_micro_usd: default_limit,
                ..StoredQuotaPolicy::default()
            };
            let override_row = match override_kind {
                0 => None,
                1 => Some(StoredMemberQuota {
                    user_id: Id::new(),
                    mode: MemberQuotaMode::Unlimited,
                    monthly_limit_micro_usd: custom_limit,
                    updated_at: 0,
                    updated_by: Id::new(),
                }),
                2 => Some(StoredMemberQuota {
                    user_id: Id::new(),
                    mode: MemberQuotaMode::Custom,
                    monthly_limit_micro_usd: custom_limit,
                    updated_at: 0,
                    updated_by: Id::new(),
                }),
                _ => Some(StoredMemberQuota {
                    user_id: Id::new(),
                    mode: MemberQuotaMode::Default,
                    monthly_limit_micro_usd: custom_limit,
                    updated_at: 0,
                    updated_by: Id::new(),
                }),
            };
            let status = resolve_member_quota_status(now, &policy, override_row.as_ref(), spent);

            // Exhausted and low_quota are strictly disjoint.
            prop_assert!(!(status.exhausted && status.low_quota));

            match override_kind {
                1 => {
                    prop_assert_eq!(status.mode, MemberQuotaMode::Unlimited);
                    prop_assert_eq!(status.limit_micro_usd, None);
                    prop_assert!(!status.exhausted);
                    prop_assert!(!status.low_quota);
                }
                2 => {
                    let lim = custom_limit.unwrap_or(0);
                    prop_assert_eq!(status.mode, MemberQuotaMode::Custom);
                    prop_assert_eq!(status.limit_micro_usd, Some(lim));
                    prop_assert_eq!(status.exhausted, spent >= lim);
                }
                _ => {
                    prop_assert_eq!(status.mode, MemberQuotaMode::Default);
                    prop_assert_eq!(status.limit_micro_usd, default_limit);
                    prop_assert_eq!(status.exhausted, default_limit.is_some_and(|l| spent >= l));
                }
            }

            if let Some(lim) = status.limit_micro_usd {
                if !status.exhausted && lim > 0 {
                    let remaining = lim - spent;
                    prop_assert_eq!(
                        status.low_quota,
                        u128::from(remaining) * 5 < u128::from(lim)
                    );
                } else {
                    prop_assert!(!status.low_quota);
                }
            }
        }
    }
}
