//! Standing Work projection and history.
//!
//! The record owns the work, its trigger, and every firing. This module derives
//! the next due instant and the user-visible history from those events; command
//! handlers and the scheduler never keep a second copy of the schedule.

use neha::id::Id;
use neha::record::{
    Author, Event, StandingOutcome, StandingSkipReason, StandingTrigger, StandingWorkAdded,
    StandingWorkAutoPaused, StandingWorkFingerprint, StandingWorkFired, StandingWorkRemoved,
    StandingWorkUpdate,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{RunStatus, State};

/// A Standing Work item as a client reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingWorkView {
    /// The Standing Work identifier.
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
    pub trigger: StandingTrigger,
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

/// One Standing Work occurrence in history.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingWorkFireView {
    /// The original scheduled instant.
    pub scheduled_at: Timestamp,
    /// When the Space recorded the outcome.
    pub fired_at: Timestamp,
    /// What the occurrence did.
    pub outcome: StandingOutcome,
    /// The normal or quiet run's current status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_status: Option<RunStatus>,
    /// The run's failure or stale explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_error: Option<String>,
}

/// Projects a Standing Work creation.
pub(super) fn apply_added(
    state: &mut State,
    event: &Event,
    data: StandingWorkAdded,
) -> Result<(), String> {
    if event.author != Author::Bot(data.bot) || event.acting != Some(data.creator) {
        return Err("a Standing Work is created by its Bot for its creator".to_owned());
    }
    if !state.users.contains_key(&data.creator)
        || !state.can_act_in_conversation(data.conversation, data.bot, data.creator)
    {
        return Err("a Standing Work creator may use its Bot in its Conversation".to_owned());
    }
    if state.standing_work.contains_key(&data.work) {
        return Err("a Standing Work is created once".to_owned());
    }
    let next_due = added_next_due(&data.trigger, event.at, &data.time_zone);
    state.standing_work.insert(
        data.work,
        StandingWorkView {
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

/// Returns the first due instant of a newly created Standing Work.
pub(super) fn added_next_due(
    trigger: &StandingTrigger,
    at: Timestamp,
    time_zone: &str,
) -> Option<Timestamp> {
    match trigger {
        StandingTrigger::Schedule(schedule) => schedule
            .at
            .or_else(|| crate::standing::next_due(trigger, at, time_zone)),
        StandingTrigger::Watch(_) => crate::standing::next_due(trigger, at, time_zone),
    }
}

/// Applies the schedule-bearing part of a Standing Work update.
///
/// The full projection and the PostgreSQL wakeup projection share this
/// transition so a paused, done, or rescheduled item cannot drift between them.
pub(super) fn apply_schedule_update(
    paused: &mut bool,
    done: bool,
    next_due: &mut Option<Timestamp>,
    trigger: &mut StandingTrigger,
    data: &StandingWorkUpdate,
    at: Timestamp,
    time_zone: &str,
) {
    if done {
        *paused = false;
        *next_due = None;
        return;
    }
    let trigger_changed = data.trigger.is_some();
    if let Some(updated) = &data.trigger {
        *trigger = updated.clone();
    }
    if let Some(updated) = data.paused {
        *paused = updated;
    }
    if *paused {
        *next_due = None;
    } else if trigger_changed || data.paused == Some(false) {
        *next_due = crate::standing::next_due(trigger, at, time_zone);
    }
}

/// Returns the due cursor after one recorded occurrence.
pub(super) fn next_due_after_firing(
    next_due: Option<Timestamp>,
    trigger: &StandingTrigger,
    time_zone: &str,
    paused: bool,
    done: bool,
    data: &StandingWorkFired,
) -> Option<Timestamp> {
    let throttled = data.outcome
        == StandingOutcome::Skipped {
            reason: StandingSkipReason::Throttled,
        };
    let preserve_due = throttled
        || matches!(
            data.outcome,
            StandingOutcome::Skipped {
                reason: StandingSkipReason::Paused | StandingSkipReason::BotUnavailable
            }
        );
    let one_time = matches!(trigger, StandingTrigger::Schedule(schedule) if schedule.at.is_some());
    if one_time {
        if preserve_due { next_due } else { None }
    } else if preserve_due || data.manual {
        next_due
    } else if paused || done {
        None
    } else {
        crate::standing::next_due(trigger, data.scheduled_at, time_zone)
    }
}

/// Whether a terminal Run completes a one-time Standing Work.
pub(super) fn finishes_one_time(trigger: &StandingTrigger, status: RunStatus) -> bool {
    matches!(trigger, StandingTrigger::Schedule(schedule) if schedule.at.is_some())
        && matches!(
            status,
            RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled
        )
}

impl StandingWorkView {
    /// Applies an update to a cloned view; the projection and atomic command
    /// result share this one transition.
    pub(crate) fn updated(&self, data: &StandingWorkUpdate, at: Timestamp) -> StandingWorkView {
        let mut next = self.clone();
        if let Some(name) = &data.name {
            next.name = name.clone();
        }
        if let Some(prompt) = &data.prompt {
            next.prompt = prompt.clone();
        }
        if !next.done {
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
        }
        apply_schedule_update(
            &mut next.paused,
            next.done,
            &mut next.next_due,
            &mut next.trigger,
            data,
            at,
            &next.time_zone,
        );
        next
    }
}

/// Projects a partial Standing Work update.
pub(super) fn apply_updated(
    state: &mut State,
    event: &Event,
    data: StandingWorkUpdate,
) -> Result<(), String> {
    let work = state
        .standing_work
        .get(&data.work)
        .cloned()
        .ok_or("a Standing Work update names existing work")?;
    if event.author != Author::Bot(work.bot)
        || event
            .acting
            .is_none_or(|acting| !state.users.contains_key(&acting))
    {
        return Err("a Standing Work update is written by its Bot for a User".to_owned());
    }
    let mut next = work.updated(&data, event.at);
    next.seq = event.seq;
    let work = state
        .standing_work
        .get_mut(&data.work)
        .expect("checked above");
    *work = next;
    Ok(())
}

/// Removes a Standing Work while keeping its history.
pub(super) fn apply_removed(
    state: &mut State,
    event: &Event,
    data: StandingWorkRemoved,
) -> Result<(), String> {
    let work = state
        .standing_work
        .get(&data.work)
        .ok_or("a removed Standing Work exists")?;
    if event.author != Author::Bot(work.bot)
        || event
            .acting
            .is_none_or(|acting| !state.users.contains_key(&acting))
    {
        return Err("a Standing Work removal is written by its Bot for a User".to_owned());
    }
    state.standing_work.remove(&data.work);
    Ok(())
}

/// Projects one occurrence and advances the schedule exactly once.
pub(super) fn apply_fired(
    state: &mut State,
    event: &Event,
    data: StandingWorkFired,
) -> Result<(), String> {
    let work = state
        .standing_work
        .get(&data.work)
        .cloned()
        .ok_or("a Standing Work firing names existing work")?;
    if event.author != Author::Bot(work.bot) || event.acting != Some(work.creator) {
        return Err("a Standing Work firing is written by its Bot for its creator".to_owned());
    }
    let history = state.standing_firings.entry(data.work).or_default();
    if history
        .iter()
        .any(|firing| firing.scheduled_at == data.scheduled_at)
    {
        return Err("a Standing Work occurrence fires once".to_owned());
    }
    let (run_status, run_error) = match &data.outcome {
        StandingOutcome::Started { run, .. } | StandingOutcome::Checked { run } => (
            state.runs.get(run).map(|run| run.status),
            state.runs.get(run).and_then(|run| run.error.clone()),
        ),
        StandingOutcome::Skipped { .. } => (None, None),
    };
    let next_due = next_due_after_firing(
        work.next_due,
        &work.trigger,
        &work.time_zone,
        work.paused,
        work.done,
        &data,
    );
    history.push(StandingWorkFireView {
        scheduled_at: data.scheduled_at,
        fired_at: event.at,
        outcome: data.outcome,
        run_status,
        run_error,
    });
    let work = state
        .standing_work
        .get_mut(&data.work)
        .expect("checked above");
    work.next_due = next_due;
    Ok(())
}

/// Projects a Watcher fingerprint without exposing it on the wire.
pub(super) fn apply_fingerprint(
    state: &mut State,
    event: &Event,
    data: StandingWorkFingerprint,
) -> Result<(), String> {
    let work = state
        .standing_work
        .get_mut(&data.work)
        .ok_or("a Standing Work fingerprint names existing work")?;
    if event.author != Author::Bot(work.bot) || event.acting != Some(work.creator) {
        return Err("a Standing Work fingerprint is written by its Bot for its creator".to_owned());
    }
    work.fingerprint = Some(data.fingerprint);
    Ok(())
}

/// Projects the five-failure auto-pause.
pub(super) fn apply_auto_paused(
    state: &mut State,
    event: &Event,
    data: StandingWorkAutoPaused,
) -> Result<(), String> {
    let work = state
        .standing_work
        .get_mut(&data.work)
        .ok_or("an auto-paused Standing Work exists")?;
    if event.author != Author::Bot(work.bot) || event.acting != Some(work.creator) {
        return Err("a Standing Work auto-pause is written by its Bot for its creator".to_owned());
    }
    work.paused = true;
    work.done = false;
    work.failures = data.failures;
    work.next_due = None;
    Ok(())
}

/// Carries a run's terminal state into history and counts only Started runs.
pub(super) fn apply_run_finished(
    state: &mut State,
    run: Id,
    status: RunStatus,
    error: Option<&str>,
) {
    let Some(record) = state.runs.get(&run) else {
        return;
    };
    let Some(work_id) = record.standing_work else {
        return;
    };
    let started = state.standing_firings.get(&work_id).is_some_and(|history| {
        history.iter().any(|firing| {
            matches!(firing.outcome, StandingOutcome::Started { run: started, .. } if started == run)
        })
    });
    if let Some(history) = state.standing_firings.get_mut(&work_id) {
        for firing in history {
            let matches = match firing.outcome {
                StandingOutcome::Started { run: started, .. } => started == run,
                StandingOutcome::Checked { run: checked } => checked == run,
                StandingOutcome::Skipped { .. } => false,
            };
            if matches {
                firing.run_status = Some(status);
                firing.run_error = error.map(str::to_owned);
            }
        }
    }
    if !started {
        return;
    }
    let Some(work) = state.standing_work.get_mut(&work_id) else {
        return;
    };
    if finishes_one_time(&work.trigger, status) {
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
}

impl State {
    /// Returns the Standing Work that owns a run.
    #[must_use]
    pub fn standing_work_for_run(&self, run: Id) -> Option<&StandingWorkView> {
        self.runs
            .get(&run)
            .and_then(|run| run.standing_work)
            .and_then(|work| self.standing_work.get(&work))
    }

    /// Returns the persisted instruction a Standing Work run reads.
    #[must_use]
    pub fn standing_instruction(&self, run: Id) -> Option<&str> {
        self.runs.get(&run)?.standing_instruction.as_deref()
    }

    /// Returns the most recent action output of a quiet check.
    #[must_use]
    pub fn standing_run_output(&self, run: Id) -> Option<&str> {
        self.runs
            .get(&run)?
            .actions
            .last()
            .map(|action| action.output.as_str())
    }

    /// Returns the structured shell result of a quiet check.
    #[must_use]
    pub fn standing_run_shell(&self, run: Id) -> Option<&neha_computer::ShellOutput> {
        self.runs.get(&run)?.actions.last()?.shell.as_deref()
    }

    /// Returns recent firings, newest first.
    #[must_use]
    pub fn standing_history(&self, work: Id, limit: usize) -> Vec<StandingWorkFireView> {
        let mut history = self
            .standing_firings
            .get(&work)
            .cloned()
            .unwrap_or_default();
        history.reverse();
        history.truncate(limit);
        history
    }

    /// Returns whether an occurrence already has a firing.
    #[must_use]
    pub fn standing_fired(&self, work: Id, scheduled_at: Timestamp) -> bool {
        self.standing_firings.get(&work).is_some_and(|history| {
            history
                .iter()
                .any(|firing| firing.scheduled_at == scheduled_at)
        })
    }

    /// Returns whether a quiet check already owns an occurrence.
    #[must_use]
    pub fn standing_check_exists(&self, work: Id, scheduled_at: Timestamp) -> bool {
        self.runs.values().any(|run| {
            run.quiet
                && run.standing_work == Some(work)
                && run.standing_scheduled_at == Some(scheduled_at)
        })
    }

    /// Returns whether a quiet check established a recorded fingerprint baseline.
    #[must_use]
    pub fn standing_check_is_baseline(&self, work: Id, check_run: Id) -> bool {
        self.standing_firings.get(&work).is_some_and(|history| {
            history.iter().any(|firing| match firing.outcome {
                StandingOutcome::Checked { run } => run == check_run,
                StandingOutcome::Started {
                    check: Some(check), ..
                } => check == check_run,
                _ => false,
            })
        })
    }

    /// Returns the unfinished normal or quiet runs of one Standing Work.
    #[must_use]
    pub fn standing_active_runs(&self, work: Id) -> Vec<&super::RunView> {
        let mut runs: Vec<&super::RunView> = self
            .runs
            .values()
            .filter(|run| {
                run.standing_work == Some(work)
                    && matches!(
                        run.status,
                        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
                    )
            })
            .collect();
        runs.sort_by_key(|run| run.seq);
        runs
    }

    /// Returns how many Standing Work runs are active in this Space.
    #[must_use]
    pub fn standing_active_count(&self) -> usize {
        self.runs
            .values()
            .filter(|run| {
                run.origin == neha::record::RunOrigin::StandingWork
                    && matches!(
                        run.status,
                        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
                    )
            })
            .count()
    }

    /// Returns how many Standing Work runs were admitted in the last hour.
    #[must_use]
    pub fn standing_admitted_in_hour(&self, now: Timestamp) -> usize {
        self.standing_admitted_in_hour_excluding(now, None)
    }

    /// Returns how many other Standing Work admissions occupy the hour.
    #[must_use]
    pub fn standing_admitted_in_hour_excluding(
        &self,
        now: Timestamp,
        excluded: Option<Id>,
    ) -> usize {
        let start =
            Timestamp::from_microseconds(now.as_microseconds().saturating_sub(60 * 60 * 1_000_000))
                .unwrap_or(Timestamp::UNIX_EPOCH);
        self.standing_admissions
            .iter()
            .filter(|(run, at)| Some(*run) != excluded && *at > start && *at <= now)
            .count()
    }
}
