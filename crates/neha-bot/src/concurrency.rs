//! The single hot-reload resolution path for the three Space concurrency
//! limits (`max_concurrent_runs_per_bot`, `max_concurrent_subagents`, and
//! `automations_concurrent`).
//!
//! Every runtime check reads through [`effective_limits`] instead of copying
//! the startup `LimitsConfig` directly, so a committed `SpaceLimitsUpdated`
//! event takes effect on the next check without a restart.

use neha::config::{LimitsConfig, ResolvedConcurrencyLimits, SpaceLimitCeilings};
use neha_record::state::State;

/// Resolves the effective three-value concurrency limits for `state`.
#[must_use]
pub fn effective_concurrency(
    state: &State,
    base: &LimitsConfig,
    ceilings: &SpaceLimitCeilings,
) -> ResolvedConcurrencyLimits {
    base.resolve_concurrency(state.space_limits.as_ref(), ceilings)
}

/// Returns a copy of `base` with the Space's hot concurrency limits applied.
#[must_use]
pub fn effective_limits(
    state: &State,
    base: &LimitsConfig,
    ceilings: &SpaceLimitCeilings,
) -> LimitsConfig {
    base.with_resolved_concurrency(effective_concurrency(state, base, ceilings))
}
