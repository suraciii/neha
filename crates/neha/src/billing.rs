//! Shared Model usage quota primitives.
//!
//! The in-flight quota reservation model, the conservative call estimate, the
//! user-facing refusal vocabulary, and the usage-meter port trait live in the
//! domain kernel so the Model client and the Space runtime share one rule.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use crate::id::Id;
use crate::time::Timestamp;
use crate::usage::{ModelPricing, ProviderScope, RealtimeUsage, Usage};

/// Generic user-facing message for upstream Deployment Model failures.
pub const DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE: &str = "the Deployment's hosted Model service is temporarily unavailable; ask your Deployment Operator to check upstream status";

/// Boxed `Send` future used by the async usage meter seam.
pub type BoxMeterFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Conservative token estimate for one upstream Model attempt, used to compute
/// an in-flight quota reservation before calling the Provider.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallEstimate {
    /// Conservative input token count estimated from the request payload.
    pub estimated_input_tokens: u64,
    /// Maximum output tokens the request permits the Model to generate.
    pub max_output_tokens: u32,
    /// Estimated milliseconds of audio input for a speech-to-text call.
    pub audio_milliseconds: u64,
    /// Input characters a text-to-speech call will synthesize.
    pub tts_characters: u64,
    /// Conservative count of billable web search requests the call may make.
    pub web_search_requests: u64,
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
            web_search_requests: estimate.web_search_requests,
            ..Usage::default()
        })
        .cost_micro_usd
        .saturating_add(rates.calculate_audio_input(estimate.audio_milliseconds));
    if let Some(realtime) = rates.realtime.as_deref()
        && !realtime.is_free()
    {
        let output = if estimate.max_output_tokens == 0 {
            FALLBACK_ESTIMATE_OUTPUT_TOKENS
        } else {
            u64::from(estimate.max_output_tokens)
        };
        // Realtime audio is tokenized; roughly ten audio tokens per second
        // (one token per 100 ms) is the conservative estimate used for the
        // in-flight reservation. `audio_milliseconds` is the cumulative input
        // audio, while `max_output_tokens` is the total output-token budget:
        // Talker passes the base output budget plus cumulative output audio
        // tokens (about output ms / 100). Every output token is reserved at
        // the more expensive audio output rate.
        let audio_tokens = estimate.audio_milliseconds / 100;
        let reserved = realtime.calculate(RealtimeUsage {
            input_tokens: estimate.estimated_input_tokens.saturating_add(audio_tokens),
            output_tokens: output,
            input_text_tokens: estimate.estimated_input_tokens,
            input_audio_tokens: audio_tokens,
            output_text_tokens: 0,
            output_audio_tokens: output,
            cached_input_tokens: 0,
            image_input_tokens: 0,
            ..RealtimeUsage::default()
        });
        return reserved.cost_micro_usd.max(1);
    }
    // A speech synthesis call bills its input text by the character on top of
    // the token fallback, so the exact text length sizes the reservation.
    let cost = cost.saturating_add(rates.calculate_tts_characters(estimate.tts_characters));
    cost.max(1)
}

#[derive(Debug, Default)]
struct ReservationState {
    deployment: HashMap<Id, (u64, usize)>,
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
    deployment: Option<(Id, u64)>,
    member: Option<(Id, u64)>,
    deployment_budget: Option<DeploymentBudget>,
    member_budget: Option<MemberBudget>,
}

impl ReservationGuard {
    /// Replaces this guard's held reservation atomically under the tracker's
    /// lock, checking the budget snapshots captured at admission.
    ///
    /// This is the incremental renewal path for long-lived calls such as a
    /// native realtime conversation: the guard is never dropped and reacquired
    /// (which would release the hold and open a race), and the active count
    /// stays one. A renewal that would exceed the captured remaining budget
    /// leaves the previous hold untouched and returns the refusal.
    pub fn renew(&mut self, reserve_micro_usd: u64) -> Result<(), QuotaRefusal> {
        let deployment_budget = self.deployment_budget;
        let member_budget = self.member_budget;
        self.renew_with_budgets(reserve_micro_usd, deployment_budget, member_budget)
    }

    /// Replaces this guard's held reservation atomically using fresh budget
    /// snapshots read immediately before the call.
    ///
    /// The guard keeps its original tracker keys and active count; only the
    /// held amount is replaced under the tracker lock. The caller reads the
    /// current Deployment credit and Member quota outside the lock (see
    /// `RunUsageMeter::renew_attempt`); a fresh snapshot that no longer fits
    /// the new amount refuses the renewal and leaves both the previous hold
    /// and the previous stored snapshots untouched. Passing `None` for a scope
    /// whose guard is held means that scope no longer has a finite budget and
    /// the hold is still replaced without a cap.
    pub fn renew_with_budgets(
        &mut self,
        reserve_micro_usd: u64,
        deployment_budget: Option<DeploymentBudget>,
        member_budget: Option<MemberBudget>,
    ) -> Result<(), QuotaRefusal> {
        let mut state = self
            .tracker
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((user_id, _)) = self.deployment
            && let Some(budget) = deployment_budget
        {
            let (reserved, _) = state.deployment.get(&user_id).copied().unwrap_or((0, 0));
            let held = self.deployment.map_or(0, |(_, amount)| amount);
            let others = reserved.saturating_sub(held);
            let total = others.saturating_add(reserve_micro_usd);
            if total > budget.effective_remaining_micro_usd {
                return Err(QuotaRefusal::AccountCreditExhausted {
                    granted_micro_usd: budget.granted_micro_usd,
                    spent_micro_usd: budget
                        .effective_spent_micro_usd
                        .saturating_add(total)
                        .min(budget.granted_micro_usd),
                    for_owner: true,
                });
            }
        }
        if let Some((user_id, _)) = self.member
            && let Some(budget) = member_budget
        {
            let (reserved, _) = state.members.get(&user_id).copied().unwrap_or((0, 0));
            let held = self.member.map_or(0, |(_, amount)| amount);
            let others = reserved.saturating_sub(held);
            let total = others.saturating_add(reserve_micro_usd);
            if total > budget.remaining_micro_usd {
                return Err(QuotaRefusal::MemberLimitExceeded {
                    spent_micro_usd: budget
                        .spent_micro_usd
                        .saturating_add(total)
                        .min(budget.limit_micro_usd),
                    limit_micro_usd: budget.limit_micro_usd,
                    resets_at: budget.resets_at,
                    for_owner: true,
                });
            }
        }
        if let Some((user_id, old)) = self.deployment {
            let entry = state.deployment.entry(user_id).or_default();
            entry.0 = entry
                .0
                .saturating_sub(old)
                .saturating_add(reserve_micro_usd);
            self.deployment = Some((user_id, reserve_micro_usd));
        }
        if let Some((user_id, old)) = self.member {
            let entry = state.members.entry(user_id).or_default();
            entry.0 = entry
                .0
                .saturating_sub(old)
                .saturating_add(reserve_micro_usd);
            self.member = Some((user_id, reserve_micro_usd));
        }
        if self.deployment.is_some() {
            self.deployment_budget = deployment_budget;
        }
        if self.member.is_some() {
            self.member_budget = member_budget;
        }
        Ok(())
    }

    /// Returns how much this guard currently reserves.
    #[must_use]
    pub fn reserved_micro_usd(&self) -> u64 {
        self.deployment
            .map(|(_, amount)| amount)
            .or_else(|| self.member.map(|(_, amount)| amount))
            .unwrap_or(0)
    }
}

impl Drop for ReservationGuard {
    fn drop(&mut self) {
        let mut state = self
            .tracker
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((user_id, amount)) = self.deployment.take()
            && let Some(entry) = state.deployment.get_mut(&user_id)
        {
            entry.0 = entry.0.saturating_sub(amount);
            entry.1 = entry.1.saturating_sub(1);
            if entry.1 == 0 {
                state.deployment.remove(&user_id);
            }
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
#[derive(Clone, Copy, Debug)]
pub struct DeploymentBudget {
    /// Acting User whose Account Deployment credit is checked.
    pub user_id: Id,
    /// Total granted Deployment credit.
    pub granted_micro_usd: u64,
    /// Credit spent including deferred local debits.
    pub effective_spent_micro_usd: u64,
    /// Credit still available including deferred local debits.
    pub effective_remaining_micro_usd: u64,
}

/// Snapshot of a Member's monthly quota remaining budget passed to `QuotaReservations`.
#[derive(Clone, Copy, Debug)]
pub struct MemberBudget {
    /// Member whose monthly quota is checked.
    pub user_id: Id,
    /// Effective monthly cap.
    pub limit_micro_usd: u64,
    /// Spent so far in the active UTC month.
    pub spent_micro_usd: u64,
    /// Remaining cap for the active UTC month.
    pub remaining_micro_usd: u64,
    /// Next UTC monthly reset timestamp.
    pub resets_at: Timestamp,
}

impl QuotaReservations {
    /// Atomically checks active reservations against `deployment` and `member`
    /// budgets and, when `reserve_micro_usd` is `Some`, acquires an RAII
    /// [`ReservationGuard`] covering both scopes.
    #[doc(hidden)]
    pub fn check_or_reserve(
        self: &Arc<Self>,
        deployment: Option<DeploymentBudget>,
        member: Option<MemberBudget>,
        reserve_micro_usd: Option<u64>,
    ) -> Result<Option<ReservationGuard>, QuotaRefusal> {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(dep) = deployment {
            let (reserved, active) = state
                .deployment
                .get(&dep.user_id)
                .copied()
                .unwrap_or((0, 0));
            if active > 0 && dep.effective_remaining_micro_usd.saturating_sub(reserved) == 0 {
                return Err(QuotaRefusal::AccountCreditExhausted {
                    granted_micro_usd: dep.granted_micro_usd,
                    spent_micro_usd: dep
                        .effective_spent_micro_usd
                        .saturating_add(reserved)
                        .min(dep.granted_micro_usd),
                    for_owner: true,
                });
            }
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
        let deployment_entry = if let Some(dep) = deployment {
            let entry = state.deployment.entry(dep.user_id).or_default();
            entry.0 = entry.0.saturating_add(amount);
            entry.1 = entry.1.saturating_add(1);
            Some((dep.user_id, amount))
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
            deployment: deployment_entry,
            member: member_entry,
            deployment_budget: deployment,
            member_budget: member,
        }))
    }

    /// Returns `(deployment_reserved, deployment_active)` for one User for diagnostics and tests.
    #[doc(hidden)]
    #[must_use]
    pub fn deployment_snapshot(&self, user_id: Id) -> (u64, usize) {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.deployment.get(&user_id).copied().unwrap_or((0, 0))
    }

    /// Returns `(member_reserved, member_active)` for diagnostics and tests.
    #[doc(hidden)]
    #[must_use]
    pub fn member_snapshot(&self, user_id: Id) -> (u64, usize) {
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
    /// The Acting User's Account Deployment credit balance is exhausted.
    AccountCreditExhausted {
        /// Total granted credit.
        granted_micro_usd: u64,
        /// Total spent credit.
        spent_micro_usd: u64,
        /// Whether the caller is the Account owner (only then are exact amounts shown).
        for_owner: bool,
    },
    /// The Operator suspended the Acting User's Deployment hosted access.
    AccountCreditSuspended {
        /// Whether the caller is the Account owner.
        for_owner: bool,
    },
    /// The Operator globally paused Deployment hosted Models.
    DeploymentPaused,
    /// An optional background assist call yielded because the finite budget
    /// that pays for it is nearly spent.
    ///
    /// This is an internal signal, not a User-facing refusal: an assist helper
    /// asked for its call to be skipped once less than a fifth of the budget
    /// remained, so it falls back to its deterministic output without billing
    /// anything. No code shows its message to a User, and no User-visible Model
    /// call asks for the skip at all; those keep the refusal variants above.
    LowBudgetSkipped,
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
                crate::usage::format_micro_usd(*spent_micro_usd),
                crate::usage::format_micro_usd(*limit_micro_usd),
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
            Self::AccountCreditExhausted {
                granted_micro_usd,
                spent_micro_usd,
                for_owner: true,
            } => format!(
                "your Account credits are exhausted ({} / {} credits); check Credits in Console or switch to a Space or Personal Model",
                crate::usage::format_credits(*spent_micro_usd),
                crate::usage::format_credits(*granted_micro_usd),
            ),
            Self::AccountCreditExhausted {
                for_owner: false, ..
            } => "Account credits for this request are exhausted; check Credits in Console or switch to a Space or Personal Model".to_owned(),
            Self::AccountCreditSuspended { for_owner: true } => {
                "your Account's hosted access is suspended by the Operator; switch to a Space or Personal Model or contact your Operator".to_owned()
            }
            Self::AccountCreditSuspended { for_owner: false } => {
                "hosted access for this request is suspended by the Operator; switch to a Space or Personal Model".to_owned()
            }
            Self::DeploymentPaused => {
                "Deployment hosted Models are paused by the Operator; switch to a Space or Personal Model or try again later".to_owned()
            }
            // Internal only: the assist caller degrades silently and discards
            // this text, so it stays a terse explanation rather than the
            // actionable sentence every User-facing refusal carries.
            Self::LowBudgetSkipped => {
                "the optional assist call was skipped because the remaining budget is low".to_owned()
            }
            Self::StoreUnavailable => {
                "cannot verify Space spending quota right now; please try again".to_owned()
            }
        }
    }

    /// Drops the Member's exact monthly amounts so the refusal may be shown in
    /// a Group conversation every Member can read.
    ///
    /// [`QuotaRefusal::LowBudgetSkipped`] carries no Member amounts and falls
    /// into the catch-all below unchanged.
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
            Self::AccountCreditExhausted {
                granted_micro_usd,
                spent_micro_usd,
                ..
            } => Self::AccountCreditExhausted {
                granted_micro_usd,
                spent_micro_usd,
                for_owner: false,
            },
            Self::AccountCreditSuspended { .. } => {
                Self::AccountCreditSuspended { for_owner: false }
            }
            other => other,
        }
    }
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        CallEstimate, MemberBudget, QuotaRefusal, QuotaReservations,
        estimate_call_reservation_micro_usd,
    };
    use crate::id::Id;
    use crate::time::Timestamp;

    #[test]
    fn estimate_reserves_zero_for_free_or_unpriced_and_at_least_one_micro_usd() {
        assert_eq!(
            estimate_call_reservation_micro_usd(None, CallEstimate::default()),
            0
        );
        let free = crate::usage::ModelPricing::free();
        assert_eq!(
            estimate_call_reservation_micro_usd(Some(&free), CallEstimate::default()),
            0
        );
        let tiny = crate::usage::ModelPricing {
            input: 1,
            output: 1,
            ..crate::usage::ModelPricing::free()
        };
        assert_eq!(
            estimate_call_reservation_micro_usd(
                Some(&tiny),
                CallEstimate {
                    estimated_input_tokens: 1,
                    max_output_tokens: 1,
                    audio_milliseconds: 0,
                    tts_characters: 0,
                    web_search_requests: 0,
                }
            ),
            1
        );
        let audio_only = crate::usage::ModelPricing {
            input: 0,
            output: 0,
            audio_input_per_minute: Some(6_000),
            ..crate::usage::ModelPricing::free()
        };
        assert_eq!(
            estimate_call_reservation_micro_usd(
                Some(&audio_only),
                CallEstimate {
                    audio_milliseconds: 60_000,
                    ..CallEstimate::default()
                }
            ),
            6_000
        );
        assert_eq!(
            estimate_call_reservation_micro_usd(
                Some(&audio_only),
                CallEstimate {
                    audio_milliseconds: 3_600_000,
                    ..CallEstimate::default()
                }
            ),
            360_000,
            "the voice route reserves a full hour of audio, never the client hint"
        );

        // A speech synthesis call adds the exact input text length at the
        // per-character rate to the token fallback a priced Model reserves.
        let speech_only = crate::usage::ModelPricing {
            tts_per_million_chars: Some(15_000_000),
            ..crate::usage::ModelPricing::free()
        };
        assert_eq!(
            estimate_call_reservation_micro_usd(
                Some(&speech_only),
                CallEstimate {
                    tts_characters: 4_096,
                    ..CallEstimate::default()
                }
            ),
            61_440,
            "4,096 characters at $15 per million, with nothing to fall back to on tokens"
        );
        assert_eq!(
            estimate_call_reservation_micro_usd(Some(&speech_only), CallEstimate::default()),
            1,
            "an empty estimate on a non-free Model still reserves one micro-USD"
        );
        let free_speech = crate::usage::ModelPricing {
            tts_per_million_chars: Some(0),
            ..crate::usage::ModelPricing::free()
        };
        assert_eq!(
            estimate_call_reservation_micro_usd(
                Some(&free_speech),
                CallEstimate {
                    tts_characters: 4_096,
                    ..CallEstimate::default()
                }
            ),
            0
        );
    }

    #[test]
    fn reservations_refuse_concurrent_second_call_and_release_on_drop() {
        let reservations = Arc::new(QuotaReservations::default());
        let user = Id::new();
        let resets_at = Timestamp::now();
        let member = Some(MemberBudget {
            user_id: user,
            limit_micro_usd: 150_000,
            spent_micro_usd: 0,
            remaining_micro_usd: 150_000,
            resets_at,
        });
        let guard = reservations
            .check_or_reserve(None, member, Some(200_000))
            .expect("first call is admitted")
            .expect("guard acquired");
        assert_eq!(reservations.member_snapshot(user), (200_000, 1));
        assert!(matches!(
            reservations.check_or_reserve(None, member, Some(200_000)),
            Err(QuotaRefusal::MemberLimitExceeded { .. })
        ));
        assert!(matches!(
            reservations.check_or_reserve(None, member, None),
            Err(QuotaRefusal::MemberLimitExceeded { .. })
        ));
        drop(guard);
        assert_eq!(reservations.member_snapshot(user), (0, 0));
        let guard = reservations
            .check_or_reserve(None, member, Some(200_000))
            .expect("admitted again after release");
        drop(guard);
    }

    #[test]
    fn realtime_reservation_estimates_audio_and_output_tokens() {
        let realtime = crate::usage::ModelPricing {
            realtime: Some(Box::new(crate::usage::RealtimePricing {
                text_input_per_million: 4_000_000,
                text_output_per_million: 16_000_000,
                audio_input_per_million: 32_000_000,
                audio_output_per_million: 64_000_000,
                cached_text_input_per_million: Some(400_000),
                image_input_per_million: None,
                cached_image_input_per_million: None,
            })),
            ..crate::usage::ModelPricing::free()
        };
        assert_eq!(
            estimate_call_reservation_micro_usd(
                Some(&realtime),
                CallEstimate {
                    audio_milliseconds: 60_000,
                    max_output_tokens: 4_096,
                    ..CallEstimate::default()
                }
            ),
            // 600 audio input tokens * $32 + 4,096 output tokens * $64.
            19_200 + 262_144
        );
        // A Talker renewal passes cumulative input audio and base output plus
        // cumulative output audio tokens; both growths raise the hold.
        let renewed = estimate_call_reservation_micro_usd(
            Some(&realtime),
            CallEstimate {
                audio_milliseconds: 120_000,
                max_output_tokens: 4_096 + 600,
                ..CallEstimate::default()
            },
        );
        assert_eq!(renewed, 1_200 * 32 + 4_696 * 64);
        assert!(renewed > 19_200 + 262_144);
    }

    #[test]
    fn reservation_guard_renew_replaces_the_hold_atomically() {
        let reservations = Arc::new(QuotaReservations::default());
        let user = Id::new();
        let resets_at = Timestamp::now();
        let member = Some(MemberBudget {
            user_id: user,
            limit_micro_usd: 150_000,
            spent_micro_usd: 0,
            remaining_micro_usd: 150_000,
            resets_at,
        });
        let mut guard = reservations
            .check_or_reserve(None, member, Some(50_000))
            .expect("first call is admitted")
            .expect("guard acquired");
        assert_eq!(guard.reserved_micro_usd(), 50_000);
        assert_eq!(reservations.member_snapshot(user), (50_000, 1));
        guard.renew(100_000).expect("renewal within budget");
        assert_eq!(guard.reserved_micro_usd(), 100_000);
        assert_eq!(
            reservations.member_snapshot(user),
            (100_000, 1),
            "the active count stays one and the hold is replaced in place"
        );
        assert!(matches!(
            guard.renew(200_000),
            Err(QuotaRefusal::MemberLimitExceeded { .. })
        ));
        assert_eq!(
            reservations.member_snapshot(user),
            (100_000, 1),
            "a refused renewal keeps the previous hold"
        );
        guard.renew(150_000).expect("full remaining budget");
        assert!(matches!(
            reservations.check_or_reserve(None, member, Some(1)),
            Err(QuotaRefusal::MemberLimitExceeded { .. })
        ));
        drop(guard);
        assert_eq!(reservations.member_snapshot(user), (0, 0));
    }

    #[test]
    fn renewal_uses_fresh_member_budget_and_keeps_the_hold_on_refusal() {
        let reservations = Arc::new(QuotaReservations::default());
        let user = Id::new();
        let resets_at = Timestamp::now();
        let admission = MemberBudget {
            user_id: user,
            limit_micro_usd: 150_000,
            spent_micro_usd: 0,
            remaining_micro_usd: 150_000,
            resets_at,
        };
        let mut guard = reservations
            .check_or_reserve(None, Some(admission), Some(50_000))
            .expect("admission")
            .expect("guard");
        // The admission snapshot would admit a much larger hold; the fresh
        // snapshot reflects settled spend growth and must refuse it.
        let fresh = MemberBudget {
            spent_micro_usd: 80_000,
            remaining_micro_usd: 70_000,
            ..admission
        };
        let refused = guard
            .renew_with_budgets(100_000, None, Some(fresh))
            .expect_err("fresh spent budget refuses the renewal");
        assert_eq!(
            refused,
            QuotaRefusal::MemberLimitExceeded {
                spent_micro_usd: 150_000,
                limit_micro_usd: 150_000,
                resets_at,
                for_owner: true,
            }
        );
        assert_eq!(guard.reserved_micro_usd(), 50_000);
        assert_eq!(
            reservations.member_snapshot(user),
            (50_000, 1),
            "a refused renewal keeps the old hold and active count"
        );

        let fresh = MemberBudget {
            spent_micro_usd: 80_000,
            remaining_micro_usd: 70_000,
            ..admission
        };
        guard
            .renew_with_budgets(70_000, None, Some(fresh))
            .expect("the fresh remaining budget admits the renewal");
        assert_eq!(guard.reserved_micro_usd(), 70_000);
        assert_eq!(reservations.member_snapshot(user), (70_000, 1));
        drop(guard);
        assert_eq!(reservations.member_snapshot(user), (0, 0));
    }

    #[test]
    fn renewal_uses_fresh_deployment_credit_and_refuses_exhaustion() {
        let reservations = Arc::new(QuotaReservations::default());
        let user = Id::new();
        let admission = super::DeploymentBudget {
            user_id: user,
            granted_micro_usd: 200_000,
            effective_spent_micro_usd: 0,
            effective_remaining_micro_usd: 200_000,
        };
        let mut guard = reservations
            .check_or_reserve(Some(admission), None, Some(50_000))
            .expect("admission")
            .expect("guard");
        let fresh = super::DeploymentBudget {
            effective_spent_micro_usd: 180_000,
            effective_remaining_micro_usd: 20_000,
            ..admission
        };
        assert_eq!(
            guard
                .renew_with_budgets(60_000, Some(fresh), None)
                .expect_err("fresh credit refuses the renewal"),
            QuotaRefusal::AccountCreditExhausted {
                granted_micro_usd: 200_000,
                spent_micro_usd: 200_000,
                for_owner: true,
            }
        );
        assert_eq!(reservations.deployment_snapshot(user), (50_000, 1));
        assert_eq!(guard.reserved_micro_usd(), 50_000);
        guard
            .renew_with_budgets(20_000, Some(fresh), None)
            .expect("renewal within fresh remaining");
        assert_eq!(reservations.deployment_snapshot(user), (20_000, 1));
        drop(guard);
        assert_eq!(reservations.deployment_snapshot(user), (0, 0));
    }

    #[test]
    fn deployment_reservation_refuses_when_reserved_covers_remaining_credit() {
        let reservations = Arc::new(QuotaReservations::default());
        let alice = Id::new();
        let bob = Id::new();
        let alice_budget = super::DeploymentBudget {
            user_id: alice,
            granted_micro_usd: 150_000,
            effective_spent_micro_usd: 0,
            effective_remaining_micro_usd: 150_000,
        };
        let bob_budget = super::DeploymentBudget {
            user_id: bob,
            granted_micro_usd: 150_000,
            effective_spent_micro_usd: 0,
            effective_remaining_micro_usd: 150_000,
        };
        let guard = reservations
            .check_or_reserve(Some(alice_budget), None, Some(200_000))
            .expect("first deployment call is admitted")
            .expect("guard acquired");
        assert_eq!(reservations.deployment_snapshot(alice), (200_000, 1));
        assert!(matches!(
            reservations.check_or_reserve(Some(alice_budget), None, Some(200_000)),
            Err(QuotaRefusal::AccountCreditExhausted { .. })
        ));
        // Another Account's Deployment credit reservation is completely independent.
        let bob_guard = reservations
            .check_or_reserve(Some(bob_budget), None, Some(200_000))
            .expect("another user's deployment call is admitted independently")
            .expect("bob guard acquired");
        drop(bob_guard);
        drop(guard);
        assert_eq!(reservations.deployment_snapshot(alice), (0, 0));
    }

    #[test]
    fn refusal_privacy_safe_drops_member_amounts() {
        let resets_at = Timestamp::now();
        let refusal = QuotaRefusal::MemberLimitExceeded {
            spent_micro_usd: 12_000_000,
            limit_micro_usd: 10_000_000,
            resets_at,
            for_owner: true,
        };
        let safe = refusal.clone().privacy_safe();
        assert!(matches!(
            safe,
            QuotaRefusal::MemberLimitExceeded {
                for_owner: false,
                ..
            }
        ));
        assert!(!safe.message().contains("12.00"));
        assert!(
            refusal
                .message()
                .contains("monthly Space Model spending limit")
        );
    }
}
