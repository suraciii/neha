//! Run-level stop and approval-boundary guards.
//!
//! These pure checks decide whether a Run may keep working, spend budget,
//! or keep an earlier bound SSH approval.

use std::time::Duration;

use neha::config::LimitsConfig;
use neha::id::Id;
use neha_loop::{BudgetExceeded, BudgetKind, BudgetPressure, LoopError, RecordedCall as LoopCall};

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

/// Returns the configured Action and wall-clock limits for one Run origin.
///
/// A Subagent Run derived from an Automation is capped by the Automation
/// limits as well; an ordinary Subagent uses only the Subagent and global
/// limits.
pub fn budget_limits(
    origin: neha::record::RunOrigin,
    automation_derived: bool,
    limits: LimitsConfig,
) -> (u32, Duration) {
    match origin {
        neha::record::RunOrigin::Automation => (
            limits.run_max_actions.min(limits.automation_max_actions),
            limits.run_wall_clock.min(limits.automation_wall_clock),
        ),
        neha::record::RunOrigin::Subagent => {
            let actions = limits.run_max_actions.min(limits.subagent_max_actions);
            let wall_clock = limits.run_wall_clock.min(limits.subagent_wall_clock);
            if automation_derived {
                (
                    actions.min(limits.automation_max_actions),
                    wall_clock.min(limits.automation_wall_clock),
                )
            } else {
                (actions, wall_clock)
            }
        }
        neha::record::RunOrigin::User
        | neha::record::RunOrigin::BoardTask
        | neha::record::RunOrigin::SubagentDelivery
        | neha::record::RunOrigin::ProcessEvent => (limits.run_max_actions, limits.run_wall_clock),
    }
}

/// Whether a Subagent Run derives from an Automation (Schedule, Watcher, or
/// Webhook) rather than a person or a Group Bot-to-Bot handoff.
///
/// `origin_automation` names Schedule trust only, so the lineage also checks
/// the Run's own `automation` and its parent Run. A Group handoff or an
/// unattended delivery is not an Automation and keeps the ordinary Subagent
/// budget.
pub fn subagent_is_automation_derived(
    state: &neha_record::state::State,
    run: &neha_record::state::RunView,
) -> bool {
    run.origin == neha::record::RunOrigin::Subagent
        && (run.origin_automation.is_some()
            || run.automation.is_some()
            || run
                .subagent_parent
                .and_then(|parent| state.runs.get(&parent))
                .is_some_and(|parent| {
                    parent.origin == neha::record::RunOrigin::Automation
                        || parent.origin_automation.is_some()
                        || parent.automation.is_some()
                }))
}

/// Durably resolves whether a Subagent Run derives from an Automation
/// (Schedule, Watcher, or Webhook) rather than a person or a Group Bot-to-Bot
/// handoff.
///
/// Uses [`subagent_is_automation_derived`] as the Hot fast-path, then checks
/// an evicted parent Run in the SQL projection and finally the Run's anchor
/// Message. Because Watcher and Webhook Automations use synthetic anchor
/// Message IDs (never persisted as User-authored Messages), this catches both
/// evicted Automation parents and multi-hop Subagents spawned by Watcher or
/// Webhook Subagents while keeping Group Bot-to-Bot handoff Subagents on the
/// ordinary Subagent budget.
pub async fn resolve_subagent_automation_derived(
    store: &neha_record::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run_id: Id,
) -> bool {
    let (chat, message, subagent_parent, parent_in_hot) = {
        let Ok(state) = state.read() else {
            return false;
        };
        let Some(run) = state.runs.get(&run_id) else {
            return false;
        };
        if run.origin != neha::record::RunOrigin::Subagent {
            return false;
        }
        if subagent_is_automation_derived(&state, run) {
            return true;
        }
        if run.origin_attended {
            return false;
        }
        let parent_in_hot = run
            .subagent_parent
            .is_some_and(|parent| state.runs.contains_key(&parent));
        (run.chat, run.message, run.subagent_parent, parent_in_hot)
    };
    let reader = store.reader();
    if let Some(parent_id) = subagent_parent
        && !parent_in_hot
    {
        match reader.run_by_id(parent_id).await {
            Err(_) => return true,
            Ok(Some(parent))
                if parent.origin == neha::record::RunOrigin::Automation
                    || parent.origin_automation.is_some()
                    || parent.automation.is_some() =>
            {
                return true;
            }
            Ok(_) => {}
        }
    }
    match reader.message_by_id(message).await {
        Err(_) | Ok(None) => true,
        Ok(Some(msg)) => {
            if msg.chat != chat {
                return true;
            }
            if let Some(handoff) = msg.handoff {
                if handoff.root == msg.id {
                    return false;
                }
                !matches!(
                    reader.message_by_id(handoff.root).await,
                    Ok(Some(root)) if root.chat == chat
                )
            } else {
                !matches!(msg.author, neha::record::Author::User(_))
            }
        }
    }
}

/// Returns the final wrap-up window for one wall-clock budget.
///
/// The window is the last 5% of the budget, clamped to 15s..=2m and bounded
/// below `total / 4` so tiny budgets still leave room to work.
pub fn wall_clock_final_margin(total: Duration) -> Duration {
    let final_floor = Duration::from_secs(15).min(total / 4);
    (total / 20).clamp(final_floor, Duration::from_secs(120))
}

/// Resolves the effective wall-clock deadline and total wall-clock budget.
fn wall_clock_bounds(
    deadline: Option<neha::time::Timestamp>,
    started_at: Option<neha::time::Timestamp>,
    wall_clock: Duration,
) -> Option<(neha::time::Timestamp, Duration)> {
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
    let effective_limit = started_at
        .and_then(|started| {
            deadline
                .as_microseconds()
                .checked_sub(started.as_microseconds())
        })
        .and_then(|micros| u64::try_from(micros).ok())
        .map_or(wall_clock, Duration::from_micros);
    Some((deadline, effective_limit))
}

/// Returns the budget that stops this Run at its next safe step boundary.
pub fn exceeded_budget(
    origin: neha::record::RunOrigin,
    automation_derived: bool,
    actions: usize,
    deadline: Option<neha::time::Timestamp>,
    started_at: Option<neha::time::Timestamp>,
    limits: LimitsConfig,
    now: neha::time::Timestamp,
) -> Option<BudgetExceeded> {
    let (action_limit, wall_clock) = budget_limits(origin, automation_derived, limits);
    if actions >= action_limit as usize {
        return Some(BudgetExceeded::Actions {
            used: actions,
            limit: action_limit,
        });
    }
    let limit_micros = i64::try_from(wall_clock.as_micros()).ok()?;
    let (deadline, effective_limit) = wall_clock_bounds(deadline, started_at, wall_clock)?;
    if now < deadline {
        return None;
    }
    let started = started_at.map_or_else(
        || deadline.as_microseconds().saturating_sub(limit_micros),
        neha::time::Timestamp::as_microseconds,
    );
    let elapsed = now.as_microseconds().saturating_sub(started);
    let elapsed = u64::try_from(elapsed).map_or(Duration::MAX, Duration::from_micros);

    Some(BudgetExceeded::WallClock {
        elapsed,
        limit: effective_limit,
    })
}

/// Returns whether this Run is approaching its Action or wall-clock budget
/// ceiling so the loop can wrap up and deliver accumulated work cleanly before
/// [`exceeded_budget`] cuts it off.
pub fn budget_pressure(
    origin: neha::record::RunOrigin,
    automation_derived: bool,
    actions: usize,
    deadline: Option<neha::time::Timestamp>,
    started_at: Option<neha::time::Timestamp>,
    limits: LimitsConfig,
    now: neha::time::Timestamp,
) -> BudgetPressure {
    let (action_limit, wall_clock) = budget_limits(origin, automation_derived, limits);
    if actions >= action_limit as usize {
        return BudgetPressure::Normal;
    }

    let bounds = wall_clock_bounds(deadline, started_at, wall_clock);
    if bounds.is_some_and(|(deadline, _)| now >= deadline) {
        return BudgetPressure::Normal;
    }

    let wall_clock_pressure = bounds
        .and_then(|(deadline, total)| {
            if total.is_zero() {
                return None;
            }
            let remaining_micros = deadline
                .as_microseconds()
                .checked_sub(now.as_microseconds())?;
            let remaining = Duration::from_micros(u64::try_from(remaining_micros).ok()?);
            // Final wrap-up window: last 5% of total budget (clamped to 15s..=2m,
            // bounded below total/4 so tiny budgets still leave room to work).
            let final_margin = wall_clock_final_margin(total);
            // Approaching window: last 10% of total budget (clamped to 30s..=10m,
            // strictly wider than final_margin).
            let approach_floor = Duration::from_secs(30).min(total / 2).max(final_margin);
            let approach_margin = (total / 10).clamp(approach_floor, Duration::from_secs(600));
            if remaining <= final_margin {
                Some(BudgetPressure::FinalWrapUp(BudgetKind::WallClock))
            } else if remaining <= approach_margin {
                Some(BudgetPressure::Approaching(BudgetKind::WallClock))
            } else {
                None
            }
        })
        .unwrap_or(BudgetPressure::Normal);

    // Only apply action wrap-up when the action cap is large enough to hold a
    // normal multi-step task (>= 4), preserving strict low-limit test budgets.
    let action_pressure = if action_limit >= 4 {
        let remaining = (action_limit as usize).saturating_sub(actions);
        let approach_margin = (action_limit as usize / 10).clamp(2, 10);
        if remaining <= 1 {
            BudgetPressure::FinalWrapUp(BudgetKind::Actions)
        } else if remaining <= approach_margin {
            BudgetPressure::Approaching(BudgetKind::Actions)
        } else {
            BudgetPressure::Normal
        }
    } else {
        BudgetPressure::Normal
    };

    match (wall_clock_pressure, action_pressure) {
        (BudgetPressure::FinalWrapUp(kind), _) | (_, BudgetPressure::FinalWrapUp(kind)) => {
            BudgetPressure::FinalWrapUp(kind)
        }
        (BudgetPressure::Approaching(kind), _) | (_, BudgetPressure::Approaching(kind)) => {
            BudgetPressure::Approaching(kind)
        }
        (BudgetPressure::Normal, BudgetPressure::Normal) => BudgetPressure::Normal,
    }
}
