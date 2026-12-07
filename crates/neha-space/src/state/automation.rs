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
use neha::seq::Seq;
use neha::time::Timestamp;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{RunStatus, State, StateAccess, optional, required};

/// An Automation item as a client reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(deny_unknown_fields)]
pub struct AutomationView {
    /// The Automation identifier.
    pub work: Id,
    /// The Bot that performs it.
    pub bot: Id,
    /// The Chat or Group its results return to.
    pub conversation: Id,
    /// The User who created it and receives its results.
    pub creator: Id,
    /// Its short display name.
    pub name: String,
    /// Its schedule or Watcher.
    pub trigger: AutomationTrigger,
    /// The instruction a normal run receives.
    pub prompt: String,
    /// The creator's IANA time zone at creation.
    pub time_zone: String,
    /// Whether the work is paused.
    pub paused: bool,
    /// Whether a one-time work has fired and is kept until removal.
    pub done: bool,
    /// The next due instant; absent while paused or done.
    pub next_due: Option<Timestamp>,
    /// Consecutive failed normal runs.
    pub failures: u32,
    /// The cursor of the event that created or last changed it.
    pub seq: Seq,
    /// Monotonic Watcher/Schedule configuration generation.
    #[serde(skip)]
    pub trigger_generation: u64,
    /// The last failed normal run, used only for auto-pause idempotency.
    #[serde(skip)]
    pub last_failed_run: Option<Id>,
    /// The last Watcher fingerprint. It is implementation detail, not wire data.
    #[serde(skip)]
    pub fingerprint: Option<String>,
}

/// One Automation occurrence in history.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(deny_unknown_fields)]
pub struct AutomationFireView {
    /// The original scheduled instant.
    pub scheduled_at: Timestamp,
    /// When the Space recorded the outcome.
    pub fired_at: Timestamp,
    /// What the occurrence did.
    pub outcome: AutomationOutcome,
    /// The normal or quiet run's current status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_status: Option<RunStatus>,
    /// The run's failure or stale explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_error: Option<String>,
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
            None => crate::automation::next_due(&data.trigger, event.at, &data.time_zone),
        },
        AutomationTrigger::Watch(_) => {
            crate::automation::next_due(&data.trigger, event.at, &data.time_zone)
        }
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
            time_zone: data.time_zone,
            paused: false,
            done: false,
            next_due,
            failures: 0,
            seq: event.seq,
            fingerprint: None,
            trigger_generation: 0,
            last_failed_run: None,
        },
    );
    Ok(())
}

impl AutomationView {
    /// Applies an update to a cloned view; the projection and atomic command
    /// result share this one transition.
    pub(crate) fn updated(&self, data: &AutomationUpdate, at: Timestamp) -> AutomationView {
        let mut next = self.clone();
        if next.done {
            if let Some(name) = &data.name {
                next.name = name.clone();
            }
            if let Some(prompt) = &data.prompt {
                next.prompt = prompt.clone();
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
            next.next_due = crate::automation::next_due(&next.trigger, at, &next.time_zone);
        }
        next
    }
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
    if event.author != Author::Bot(work.bot)
        || event
            .acting
            .is_none_or(|acting| state.user(&acting).is_none())
    {
        return Err("an Automation update is written by its Bot for a User".to_owned());
    }
    let mut next = work.updated(&data, event.at);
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
pub(super) fn apply_fired<S>(
    state: &mut S,
    event: &Event,
    data: AutomationFired,
) -> Result<(), String>
where
    S: StateAccess,
{
    let work = state
        .automation_item(&data.work)
        .cloned()
        .ok_or("an Automation firing names existing work")?;
    if event.author != Author::Bot(work.bot) || event.acting != Some(work.creator) {
        return Err("an Automation firing is written by its Bot for its creator".to_owned());
    }
    let (run_status, run_error) = match &data.outcome {
        AutomationOutcome::Started { run, .. } | AutomationOutcome::Checked { run } => (
            optional(state.run(run))?.map(|run| run.status),
            optional(state.run(run))?.and_then(|run| run.error.clone()),
        ),
        AutomationOutcome::Skipped { .. } => (None, None),
    };
    let history = required(
        state.automation_firing_entry(data.work),
        "an Automation firing names existing work",
    )?;
    if history
        .iter()
        .any(|firing| firing.scheduled_at == data.scheduled_at)
    {
        return Err("an Automation occurrence fires once".to_owned());
    }
    let throttled = data.outcome
        == AutomationOutcome::Skipped {
            reason: AutomationSkipReason::Throttled,
        };
    let preserve_due = throttled
        || matches!(
            data.outcome,
            AutomationOutcome::Skipped {
                reason: AutomationSkipReason::Paused | AutomationSkipReason::BotUnavailable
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
            crate::automation::next_due(&work.trigger, data.scheduled_at, &work.time_zone);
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
pub(super) fn apply_run_finished<S>(
    state: &mut S,
    run: Id,
    status: RunStatus,
    error: Option<&str>,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Some(record) = optional(state.run(&run))? else {
        return Ok(());
    };
    let Some(work_id) = record.automation else {
        return Ok(());
    };
    let started = optional(state.automation_firing(&work_id))?.is_some_and(|history| {
        history.iter().any(|firing| {
            matches!(firing.outcome, AutomationOutcome::Started { run: started, .. } if started == run)
        })
    });
    if let Some(history) = optional(state.automation_firing_mut(&work_id))? {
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
    ) && matches!(
        status,
        RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled
    ) {
        work.done = true;
        work.paused = false;
        work.next_due = None;
    }
    match status {
        RunStatus::Failed => {
            work.failures = work.failures.saturating_add(1);
            work.last_failed_run = Some(run);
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

    /// Returns the most recent action output of a quiet check.
    #[must_use]
    pub fn automation_run_output(&self, run: Id) -> Option<&str> {
        self.runs
            .get(&run)?
            .actions
            .last()
            .map(|action| action.output.as_str())
    }

    /// Returns the structured shell result of a quiet check.
    #[must_use]
    pub fn automation_run_shell(&self, run: Id) -> Option<&neha_computer::ShellOutput> {
        self.runs.get(&run)?.actions.last()?.shell.as_deref()
    }

    /// Returns recent firings, newest first.
    #[must_use]
    pub fn automation_history(&self, work: Id, limit: usize) -> Vec<AutomationFireView> {
        let mut history = self
            .automation_firings
            .get(&work)
            .cloned()
            .unwrap_or_default();
        history.reverse();
        history.truncate(limit);
        history
    }

    /// Returns whether an occurrence already has a firing.
    #[must_use]
    pub fn automation_fired(&self, work: Id, scheduled_at: Timestamp) -> bool {
        self.automation_firings.get(&work).is_some_and(|history| {
            history
                .iter()
                .any(|firing| firing.scheduled_at == scheduled_at)
        })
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

    /// Returns whether a quiet check established a recorded fingerprint baseline.
    #[must_use]
    pub fn automation_check_is_baseline(&self, work: Id, check_run: Id) -> bool {
        self.automation_firings.get(&work).is_some_and(|history| {
            history.iter().any(|firing| match firing.outcome {
                AutomationOutcome::Checked { run } => run == check_run,
                AutomationOutcome::Started {
                    check: Some(check), ..
                } => check == check_run,
                _ => false,
            })
        })
    }

    /// Returns the unfinished normal or quiet runs of one Automation.
    #[must_use]
    pub fn automation_active_runs(&self, work: Id) -> Vec<&super::RunView> {
        let mut runs: Vec<&super::RunView> = self
            .runs
            .values()
            .filter(|run| {
                run.automation == Some(work)
                    && matches!(
                        run.status,
                        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
                    )
            })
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
                run.origin == neha::record::RunOrigin::Automation
                    && matches!(
                        run.status,
                        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
                    )
            })
            .count()
    }

    /// Returns how many Automation runs were admitted in the last hour.
    #[must_use]
    pub fn automation_admitted_in_hour(&self, now: Timestamp) -> usize {
        self.automation_admitted_in_hour_excluding(now, None)
    }

    /// Returns how many other Automation admissions occupy the hour.
    #[must_use]
    pub fn automation_admitted_in_hour_excluding(
        &self,
        now: Timestamp,
        excluded: Option<Id>,
    ) -> usize {
        let start =
            Timestamp::from_microseconds(now.as_microseconds().saturating_sub(60 * 60 * 1_000_000))
                .unwrap_or(Timestamp::UNIX_EPOCH);
        self.automation_admissions
            .iter()
            .filter(|(run, at)| Some(*run) != excluded && *at > start && *at <= now)
            .count()
    }
}
