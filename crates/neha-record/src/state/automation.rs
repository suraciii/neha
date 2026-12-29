//! Automation projection and history.
//!
//! The record owns the work, its trigger, and every firing. This module derives
//! the next due instant and the user-visible history from those events; command
//! handlers and the scheduler never keep a second copy of the schedule.

use neha::id::Id;
use neha::record::{
    Author, AutomationAdded, AutomationAutoPaused, AutomationFingerprint, AutomationFired,
    AutomationOutcome, AutomationRemoved, AutomationSkipReason, AutomationTrigger,
    AutomationUpdate, Event,
};
use neha::time::Timestamp;

pub use super::view::{AutomationFireView, AutomationView};

use super::{ColdAccess, RunStatus, State, StateAccess, optional, required, run_at};

/// Returns the deterministic quiet-check Run id for one scheduled firing.
///
/// The scheduler, the Watcher taint proof, and the projection all derive the
/// same id from the work and the scheduled instant.
#[must_use]
pub fn automation_check_run_id(work: Id, at: Timestamp) -> Id {
    Id::from_deterministic(
        (at.as_microseconds().max(0) as u64) / 1_000,
        &[
            b"automation-check-run",
            work.as_uuid().as_bytes(),
            &at.as_microseconds().to_le_bytes(),
        ],
    )
}

/// Projects an Automation creation.
pub(super) fn apply_added<S>(
    state: &mut S,
    event: &Event,
    data: AutomationAdded,
) -> Result<(), String>
where
    S: StateAccess,
{
    if event.author != Author::Bot(data.bot) || event.acting != Some(data.creator) {
        return Err("an Automation is created by its Bot for its creator".to_owned());
    }
    if state.user(&data.creator).is_none()
        || !state.can_act_in_conversation(data.conversation, data.bot, data.creator)
    {
        return Err("an Automation creator may use its Bot in its Conversation".to_owned());
    }
    if state.automation_item(&data.work).is_some() {
        return Err("an Automation is created once".to_owned());
    }
    let next_due = match &data.trigger {
        AutomationTrigger::Schedule(schedule) => match schedule.at {
            Some(at) => Some(at),
            None => crate::state::schedule::next_due(&data.trigger, event.at, &data.time_zone),
        },
        AutomationTrigger::Watch(_) => {
            crate::state::schedule::next_due(&data.trigger, event.at, &data.time_zone)
        }
        AutomationTrigger::Webhook(_) => None,
    };
    state.insert_automation(
        data.work,
        AutomationView {
            work: data.work,
            bot: data.bot,
            conversation: data.conversation,
            creator: data.creator,
            name: data.name,
            trigger: data.trigger,
            prompt: data.prompt,
            prompt_author: Some(data.creator),
            time_zone: data.time_zone,
            paused: false,
            done: false,
            next_due,
            failures: 0,
            seq: event.seq,
            fingerprint: None,
            trigger_generation: 0,
            last_failed_run: None,
            can_manage: None,
            workday_calendar_known: None,
            webhook_secret_configured: false,
            webhook_queued_count: 0,
        },
    );
    Ok(())
}

/// Applies an update to a cloned view; the projection and atomic command
/// result share this one transition.
pub fn update_automation(
    view: &AutomationView,
    data: &AutomationUpdate,
    at: Timestamp,
    acting: Id,
) -> AutomationView {
    let mut next = view.clone();
    if next.done {
        if let Some(name) = &data.name {
            next.name = name.clone();
        }
        if let Some(prompt) = &data.prompt {
            next.prompt = prompt.clone();
            next.prompt_author = Some(acting);
        }
        next.paused = false;
        next.next_due = None;
        return next;
    }
    let trigger_changed = data.trigger.is_some();
    if let Some(name) = &data.name {
        next.name = name.clone();
    }
    if let Some(prompt) = &data.prompt {
        next.prompt = prompt.clone();
        next.prompt_author = Some(acting);
    }
    if let Some(trigger) = &data.trigger {
        next.trigger = trigger.clone();
        next.trigger_generation = next.trigger_generation.saturating_add(1);
        next.fingerprint = None;
        next.failures = 0;
    }
    if let Some(paused) = data.paused {
        next.paused = paused;
        if !paused {
            next.failures = 0;
            next.last_failed_run = None;
        }
    }
    if next.paused || next.done {
        next.next_due = None;
    } else if trigger_changed || data.paused == Some(false) {
        next.next_due = crate::state::schedule::next_due(&next.trigger, at, &next.time_zone);
    }
    next
}

/// Projects a partial Automation update.
pub(super) fn apply_updated<S>(
    state: &mut S,
    event: &Event,
    data: AutomationUpdate,
) -> Result<(), String>
where
    S: StateAccess,
{
    let work = state
        .automation_item(&data.work)
        .cloned()
        .ok_or("an Automation update names existing work")?;
    let acting = event
        .acting
        .filter(|acting| state.user(acting).is_some())
        .ok_or("an Automation update is written by its Bot for a User")?;
    if event.author != Author::Bot(work.bot) {
        return Err("an Automation update is written by its Bot for a User".to_owned());
    }
    let mut next = update_automation(&work, &data, event.at, acting);
    next.seq = event.seq;
    let work = state
        .automation_item_mut(&data.work)
        .expect("checked above");
    *work = next;
    Ok(())
}

/// Removes an Automation while keeping its history.
pub(super) fn apply_removed<S>(
    state: &mut S,
    event: &Event,
    data: AutomationRemoved,
) -> Result<(), String>
where
    S: StateAccess,
{
    let work = state
        .automation_item(&data.work)
        .ok_or("a removed Automation exists")?;
    if event.author != Author::Bot(work.bot)
        || event
            .acting
            .is_none_or(|acting| state.user(&acting).is_none())
    {
        return Err("an Automation removal is written by its Bot for a User".to_owned());
    }
    state.remove_automation(&data.work);
    Ok(())
}

/// Projects one occurrence and advances the schedule exactly once.
pub(super) fn apply_fired<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: AutomationFired,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let work = state
        .automation_item(&data.work)
        .cloned()
        .ok_or("an Automation firing names existing work")?;
    if event.author != Author::Bot(work.bot) || event.acting != Some(work.creator) {
        return Err("an Automation firing is written by its Bot for its creator".to_owned());
    }
    let (run_status, run_error) = match &data.outcome {
        AutomationOutcome::Started { run, .. } | AutomationOutcome::Checked { run } => {
            let run = run_at(state, cold, *run)?;
            (
                run.as_ref().map(|run| run.status),
                run.and_then(|run| run.error.clone()),
            )
        }
        AutomationOutcome::Skipped { .. } => (None, None),
    };
    let history = required(
        cold.automation_firing_entry(&data.work),
        "an Automation firing names existing work",
    )?;
    if history
        .iter()
        .any(|firing| firing.scheduled_at == data.scheduled_at)
    {
        return Err("an Automation occurrence fires once".to_owned());
    }
    let throttled = matches!(
        data.outcome,
        AutomationOutcome::Skipped {
            reason: AutomationSkipReason::Throttled,
            ..
        }
    );
    let preserve_due = throttled
        || matches!(
            data.outcome,
            AutomationOutcome::Skipped {
                reason: AutomationSkipReason::Paused
                    | AutomationSkipReason::BotUnavailable
                    | AutomationSkipReason::QuotaExceeded,
                ..
            }
        );
    let one_time =
        matches!(&work.trigger, AutomationTrigger::Schedule(schedule) if schedule.at.is_some());
    history.push(AutomationFireView {
        scheduled_at: data.scheduled_at,
        fired_at: event.at,
        outcome: data.outcome,
        run_status,
        run_error,
    });
    let work = state
        .automation_item_mut(&data.work)
        .expect("checked above");
    if one_time {
        if !preserve_due {
            work.next_due = None;
        }
    } else if preserve_due || data.manual {
        // The limit consumed no occurrence, and Run now does not move a
        // recurring schedule. History is the durable handled cursor.
    } else if work.paused || work.done {
        work.next_due = None;
    } else {
        work.next_due =
            crate::state::schedule::next_due(&work.trigger, data.scheduled_at, &work.time_zone);
    }
    Ok(())
}

/// Projects a Watcher fingerprint without exposing it on the wire.
pub(super) fn apply_fingerprint<S>(
    state: &mut S,
    event: &Event,
    data: AutomationFingerprint,
) -> Result<(), String>
where
    S: StateAccess,
{
    let work = state
        .automation_item_mut(&data.work)
        .ok_or("an Automation fingerprint names existing work")?;
    if event.author != Author::Bot(work.bot) || event.acting != Some(work.creator) {
        return Err("an Automation fingerprint is written by its Bot for its creator".to_owned());
    }
    work.fingerprint = Some(data.fingerprint);
    Ok(())
}

/// Projects the five-failure auto-pause.
pub(super) fn apply_auto_paused<S>(
    state: &mut S,
    event: &Event,
    data: AutomationAutoPaused,
) -> Result<(), String>
where
    S: StateAccess,
{
    let work = state
        .automation_item_mut(&data.work)
        .ok_or("an auto-paused Automation exists")?;
    if event.author != Author::Bot(work.bot) || event.acting != Some(work.creator) {
        return Err("an Automation auto-pause is written by its Bot for its creator".to_owned());
    }
    work.paused = true;
    work.done = false;
    work.failures = data.failures;
    work.next_due = None;
    Ok(())
}

/// Carries a run's terminal state into history and counts only Started runs.
pub(super) fn apply_run_finished<S, C>(
    state: &mut S,
    cold: &mut C,
    run: Id,
    status: RunStatus,
    error: Option<&str>,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let Some(record) = run_at(state, cold, run)? else {
        return Ok(());
    };
    let Some(work_id) = record.automation else {
        return Ok(());
    };
    let origin = record.origin;
    let started = optional(cold.automation_firing(&work_id))?.is_some_and(|history| {
        history.iter().any(|firing| {
            matches!(firing.outcome, AutomationOutcome::Started { run: started, .. } if started == run)
        })
    });
    if let Some(history) = optional(cold.automation_firing_mut(&work_id))? {
        for firing in history {
            let matches = match firing.outcome {
                AutomationOutcome::Started { run: started, .. } => started == run,
                AutomationOutcome::Checked { run: checked } => checked == run,
                AutomationOutcome::Skipped { .. } => false,
            };
            if matches {
                firing.run_status = Some(status);
                firing.run_error = error.map(str::to_owned);
            }
        }
    }
    if !started {
        return Ok(());
    }
    let Some(work) = state.automation_item_mut(&work_id) else {
        return Ok(());
    };
    if matches!(
        &work.trigger,
        AutomationTrigger::Schedule(schedule) if schedule.at.is_some()
    ) && status.is_terminal()
    {
        work.done = true;
        work.paused = false;
        work.next_due = None;
    }
    match status {
        RunStatus::Failed => {
            // A Hosted Worker queue that is temporarily full or whose wait ran
            // out is platform contention, not a failure of the Automation:
            // it must not count toward the auto-pause or name the failed Run.
            let platform_busy = error == Some(neha::computer::HOSTED_COMPUTER_BUSY_REFUSAL)
                && origin == neha::record::RunOrigin::Automation;
            if !platform_busy {
                work.failures = work.failures.saturating_add(1);
                work.last_failed_run = Some(run);
            }
        }
        RunStatus::Succeeded => {
            work.failures = 0;
            work.last_failed_run = None;
        }
        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting | RunStatus::Cancelled => {}
    }
    Ok(())
}

impl State {
    /// Returns the Automation attribution a Run's result Message carries.
    ///
    /// The name is read now and written into the Message's event, so a later
    /// rename or deletion of the Automation changes no Message already
    /// recorded. A Run that did not come from an Automation has none.
    #[must_use]
    pub fn automation_of(&self, run: &super::RunView) -> Option<neha::record::AutomationRef> {
        let work = self.automation.get(&run.automation?)?;
        Some(neha::record::AutomationRef {
            id: work.work,
            name: work.name.clone(),
        })
    }

    /// Returns the Automation that owns a run.
    #[must_use]
    pub fn automation_for_run(&self, run: Id) -> Option<&AutomationView> {
        self.runs
            .get(&run)
            .and_then(|run| run.automation)
            .and_then(|work| self.automation.get(&work))
    }

    /// Returns the persisted instruction an Automation run reads.
    #[must_use]
    pub fn automation_instruction(&self, run: Id) -> Option<&str> {
        self.runs.get(&run)?.automation_instruction.as_deref()
    }

    /// Returns the structured shell result of a quiet check.
    #[must_use]
    pub fn automation_run_shell(&self, run: Id) -> Option<&neha::computer::ShellOutput> {
        self.runs.get(&run)?.actions.last()?.shell.as_deref()
    }

    /// Returns whether a quiet check already owns an occurrence.
    #[must_use]
    pub fn automation_check_exists(&self, work: Id, scheduled_at: Timestamp) -> bool {
        self.runs.values().any(|run| {
            run.quiet
                && run.automation == Some(work)
                && run.automation_scheduled_at == Some(scheduled_at)
        })
    }

    /// Returns the unfinished normal or quiet runs of one Automation.
    #[must_use]
    pub fn automation_active_runs(&self, work: Id) -> Vec<&super::RunView> {
        let mut runs: Vec<&super::RunView> = self
            .runs
            .values()
            .filter(|run| run.automation == Some(work) && run.status.is_active())
            .collect();
        runs.sort_by_key(|run| run.seq);
        runs
    }

    /// Returns how many Automation runs are active in this Space.
    #[must_use]
    pub fn automation_active_count(&self) -> usize {
        self.runs
            .values()
            .filter(|run| {
                run.origin == neha::record::RunOrigin::Automation && run.status.is_active()
            })
            .count()
    }
}
