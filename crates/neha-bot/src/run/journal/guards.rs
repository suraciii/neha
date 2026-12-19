//! Run-level stop and approval-boundary guards.
//!
//! These pure checks decide whether a Run may keep working, spend budget,
//! or keep an earlier bound SSH approval.

use std::time::Duration;

use neha::config::LimitsConfig;
use neha::id::Id;
use neha_loop::{BudgetExceeded, LoopError, RecordedCall as LoopCall};

use super::RunLog;
use super::approval::{ApprovalPlan, plan_approval_bound_async};

/// Why the Computer a Run works on stopped admitting new work.
///
/// Hosted Compute can revoke a Computer's eligibility while a Run is in
/// flight: the Deployment was paused, the credit ran out, or the owner reached
/// their monthly limit. The Worker behind that Computer is going away, so the
/// Run must stop at its next safe point instead of spending the drain grace on
/// a Model step or an Action its Computer can no longer finish.
pub fn draining_refusal(
    draining_reason: impl Fn(Id) -> Option<String>,
    state: neha_record::state::StateRef<'_>,
    run: Id,
) -> Option<String> {
    let computer = {
        let state = state.read().ok()?;
        let run = state.runs.get(&run)?;
        run.computer
            .or_else(|| state.bots.get(&run.bot).map(|bot| bot.computer))?
    };
    draining_reason(computer)
}

/// Decides one direct SSH action again against the settings a dispatch bound.
///
/// A call an Allow rule ran without a card has no answer to compare its
/// settings with. The approval policy has one authoritative implementation, so
/// dispatch asks it again with the snapshot of the runtime that will run the
/// action; `Ok(false)` means the decision that allowed the call no longer
/// allows it on the machine the runtime would reach.
pub async fn bound_ssh_decision_holds(
    log: &RunLog<'_>,
    call: &LoopCall,
    bound: (&neha::record::SshComputerConfig, &str),
) -> Result<bool, LoopError> {
    Ok(matches!(
        plan_approval_bound_async(log, call, Some(bound)).await?,
        ApprovalPlan::Allow(_)
    ))
}

/// Returns the budget that stops this Run at its next safe step boundary.
pub fn exceeded_budget(
    origin: neha::record::RunOrigin,
    actions: usize,
    deadline: Option<neha::time::Timestamp>,
    started_at: Option<neha::time::Timestamp>,
    limits: LimitsConfig,
    now: neha::time::Timestamp,
) -> Option<BudgetExceeded> {
    let (action_limit, wall_clock) = match origin {
        neha::record::RunOrigin::StandingWork => (
            limits.run_max_actions.min(limits.standing_work_max_actions),
            limits.run_wall_clock.min(limits.standing_work_wall_clock),
        ),
        neha::record::RunOrigin::Subagent => (
            limits.run_max_actions.min(limits.subagent_max_actions),
            limits.run_wall_clock.min(limits.subagent_wall_clock),
        ),
        neha::record::RunOrigin::User
        | neha::record::RunOrigin::BoardTask
        | neha::record::RunOrigin::SubagentDelivery
        | neha::record::RunOrigin::ProcessEvent => (limits.run_max_actions, limits.run_wall_clock),
    };
    if actions >= action_limit as usize {
        return Some(BudgetExceeded::Actions {
            used: actions,
            limit: action_limit,
        });
    }
    let limit_micros = i64::try_from(wall_clock.as_micros()).ok()?;
    // Records written before ordinary Runs carried a deadline still have the
    // RunStarted event time. Derive the same deadline at the check so restored
    // old Runs cannot skip the wall-clock budget.
    let deadline = deadline.or_else(|| {
        let started = started_at?;
        neha::time::Timestamp::from_microseconds(
            started.as_microseconds().checked_add(limit_micros)?,
        )
    })?;
    if now < deadline {
        return None;
    }
    let started = started_at.map_or_else(
        || deadline.as_microseconds().saturating_sub(limit_micros),
        neha::time::Timestamp::as_microseconds,
    );
    let elapsed = now.as_microseconds().saturating_sub(started);
    let elapsed = u64::try_from(elapsed).map_or(Duration::MAX, Duration::from_micros);

    let effective_limit = started_at
        .and_then(|started| {
            deadline
                .as_microseconds()
                .checked_sub(started.as_microseconds())
        })
        .and_then(|micros| u64::try_from(micros).ok())
        .map_or(wall_clock, Duration::from_micros);

    Some(BudgetExceeded::WallClock {
        elapsed,
        limit: effective_limit,
    })
}
