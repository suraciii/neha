//! The small, event-derived state needed to compute durable wakeups.
//!
//! This cache mirrors only the scheduling consequences of the full projection.
//! It never copies Messages, Run payloads, or Standing Work instructions. Active
//! Run and Group metadata is retained because expiry validity and Group grants
//! depend on it. Terminal Runs survive only while an unresolved Approval or
//! Vault request can revive them. Standing Work history is compressed into
//! reachable occurrence intervals, with explicit capacity errors instead of
//! silent truncation; quiet Runs that precede their Work retain a bounded
//! orphan identity until the Work appears or the Run is cascaded away.

#![allow(dead_code)]

use std::collections::{BTreeSet, HashMap, HashSet};

use neha::id::Id;
use neha::record::{
    Event, EventData, EventKind, GroupPrincipal, GroupRole, RunOrigin, RunStatus, StandingOutcome,
    StandingSkipReason, StandingTrigger,
};
use neha::time::Timestamp;

use crate::model::Usage;
use crate::standing;
use crate::state::{RunWaitView, State};

const MAX_OCCURRENCE_INTERVALS: usize = 256;
const MAX_STARTED_RUNS_PER_WORK: usize = 256;
const MAX_ORPHAN_QUIET_OCCURRENCES: usize = 256;

/// The scheduling subset of the projection used by the wakeup index.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WakeupState {
    works: HashMap<Id, WorkWakeup>,
    occurrences: HashMap<Id, OccurrenceLog>,
    runs: HashMap<Id, RunWakeup>,
    /// Terminal Runs that a late Approval or Vault answer can still revive.
    /// This set is bounded by unresolved requests, not by terminal Run history.
    terminal_runs: HashMap<Id, RunWakeup>,
    revivable: HashMap<RevivableKey, RevivableRequest>,
    /// Quiet Runs may be recorded before their Standing Work in legacy logs.
    /// Keep only the small identity needed to backfill or cascade them.
    orphan_quiet: HashMap<Id, BTreeSet<OrphanQuiet>>,
    /// Known private Chats. An absent entry means unknown metadata, not a Chat
    /// owned by the Run's acting User.
    chats: HashMap<Id, ChatWakeup>,
    expiries: HashMap<ExpiryKey, PendingExpiry>,
    groups: HashMap<Id, Option<GroupRole>>,
    standing_work_paused: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct WorkWakeup {
    bot: Id,
    conversation: Id,
    creator: Id,
    trigger: StandingTrigger,
    time_zone: String,
    paused: bool,
    done: bool,
    next_due: Option<Timestamp>,
    started_runs: BTreeSet<Id>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct OccurrenceLog {
    intervals: Vec<OccurrenceInterval>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OccurrenceInterval {
    start: Timestamp,
    end: Timestamp,
}

impl OccurrenceLog {
    fn contains(&self, at: Timestamp) -> bool {
        self.intervals
            .iter()
            .any(|interval| interval.start <= at && at <= interval.end)
    }

    fn insert(
        &mut self,
        at: Timestamp,
        trigger: &StandingTrigger,
        time_zone: &str,
    ) -> Result<(), String> {
        if self.contains(at) {
            return Ok(());
        }
        let predecessor = self
            .intervals
            .iter()
            .position(|interval| standing::next_due(trigger, interval.end, time_zone) == Some(at));
        let successor = self.intervals.iter().position(|interval| {
            standing::next_due(trigger, at, time_zone) == Some(interval.start)
        });
        if predecessor.is_none()
            && successor.is_none()
            && self.intervals.len() >= MAX_OCCURRENCE_INTERVALS
        {
            return Err(
                "Standing Work occurrence metadata exceeds its bounded interval capacity"
                    .to_owned(),
            );
        }
        let mut start = at;
        let mut end = at;
        if let Some(index) = successor {
            end = self.intervals.remove(index).end;
        }
        if let Some(index) = predecessor {
            start = self.intervals.remove(index).start;
        }
        let position = self
            .intervals
            .iter()
            .position(|interval| interval.start > start)
            .unwrap_or(self.intervals.len());
        self.intervals
            .insert(position, OccurrenceInterval { start, end });
        Ok(())
    }

    fn retain_from(&mut self, next_due: Timestamp) {
        self.intervals.retain(|interval| interval.end >= next_due);
        for interval in &mut self.intervals {
            interval.start = interval.start.max(next_due);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct RunWakeup {
    chat: Id,
    bot: Id,
    acting: Id,
    origin: RunOrigin,
    status: RunStatus,
    started: bool,
    /// Mirrors the active Run's start instant for late-answer revival semantics.
    started_at: Option<Timestamp>,
    /// Mirrors the active Run's usage snapshot without retaining Run history.
    usage: Option<Usage>,
    /// Mirrors takeover state so a revived Run follows the same wait lifecycle.
    waiting: Option<RunWaitView>,
    standing_work: Option<Id>,
    standing_scheduled_at: Option<Timestamp>,
    quiet: bool,
    approval: Option<Id>,
    vault_request: Option<Id>,
    vault_step: Option<u32>,
    vault_call: Option<String>,
    question: Option<Id>,
    revivable: BTreeSet<RevivableKey>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum RevivableKey {
    Approval(Id),
    Credential(Id),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RevivableRequest {
    run: Id,
    bot: Id,
    chat: Id,
    step: Option<u32>,
    call: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct OrphanQuiet {
    run: Id,
    bot: Id,
    chat: Id,
    at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ChatWakeup {
    owner: Id,
    bot: Id,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ExpiryKey {
    Approval(Id),
    Credential(Id),
    Question(Id),
}

impl ExpiryKey {
    fn matches(self, run: &RunWakeup) -> bool {
        match self {
            Self::Approval(id) => run.approval == Some(id),
            Self::Credential(id) => run.vault_request == Some(id),
            Self::Question(id) => run.question == Some(id),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingExpiry {
    at: Timestamp,
    run: Id,
    bot: Id,
    step: Option<u32>,
    call: Option<String>,
}

impl WakeupState {
    /// Builds the cache from a fully replayed projection.
    pub(crate) fn from_state(state: &State) -> Result<Self, String> {
        Self::from_state_with_hydration(state, None)
    }

    /// Builds the cache from an entities-hydrated Hot [`State`] and the bounded
    /// projection rows for Standing Work firings, quiet check Runs, and
    /// revivable terminal Runs.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn from_hot_and_projections(
        state: &State,
        hydration: &crate::store::read::WakeupHydration,
    ) -> Result<Self, String> {
        Self::from_state_with_hydration(state, Some(hydration))
    }

    fn from_state_with_hydration(
        state: &State,
        hydration: Option<&crate::store::read::WakeupHydration>,
    ) -> Result<Self, String> {
        let run_exists = |id: &Id| {
            state.runs.contains_key(id)
                || hydration.is_some_and(|h| h.revivable_terminal_runs.contains_key(id))
        };
        let mut wakeup = Self {
            standing_work_paused: state.standing_work_paused,
            ..Self::default()
        };
        for (id, group) in &state.groups {
            wakeup.groups.insert(*id, group.everyone);
        }
        for (id, chat) in &state.chats {
            wakeup.chats.insert(
                *id,
                ChatWakeup {
                    owner: chat.owner,
                    bot: chat.bot,
                },
            );
        }
        for approval in &state.approvals {
            if approval.decided.is_none() && !approval.expired && run_exists(&approval.run) {
                wakeup.revivable.insert(
                    RevivableKey::Approval(approval.approval),
                    RevivableRequest {
                        run: approval.run,
                        bot: approval.bot,
                        chat: approval.chat,
                        step: None,
                        call: None,
                    },
                );
            }
        }
        for request in state.vault_requests.values() {
            if request.pending() && run_exists(&request.run) {
                wakeup.revivable.insert(
                    RevivableKey::Credential(request.request),
                    RevivableRequest {
                        run: request.run,
                        bot: request.bot,
                        chat: request.chat,
                        step: Some(request.step),
                        call: Some(request.call.clone()),
                    },
                );
            }
        }
        for (id, work) in &state.standing_work {
            let one_time = matches!(
                &work.trigger,
                StandingTrigger::Schedule(schedule) if schedule.at.is_some()
            );
            let mut started_runs = BTreeSet::new();
            let mut occurrences = OccurrenceLog::default();
            let mut record_firing =
                |scheduled_at: Timestamp, outcome: &StandingOutcome| -> Result<(), String> {
                    if one_time && let StandingOutcome::Started { run, .. } = outcome {
                        if started_runs.len() >= MAX_STARTED_RUNS_PER_WORK
                            && !started_runs.contains(run)
                        {
                            return Err(
                                "Standing Work started-run metadata exceeds its bounded capacity"
                                    .to_owned(),
                            );
                        }
                        started_runs.insert(*run);
                    }
                    if !work.done {
                        let retain = work.next_due.is_none_or(|next_due| {
                            scheduled_at >= next_due
                                && occurrence_reachable(
                                    &work.trigger,
                                    &work.time_zone,
                                    next_due,
                                    scheduled_at,
                                )
                        });
                        if retain {
                            occurrences.insert(scheduled_at, &work.trigger, &work.time_zone)?;
                        }
                    }
                    Ok(())
                };
            if let Some(hydration) = hydration {
                if let Some(history) = hydration.standing_firings.get(id) {
                    for (scheduled_at, outcome) in history {
                        record_firing(*scheduled_at, outcome)?;
                    }
                }
            } else if let Some(history) = state.standing_firings.get(id) {
                for firing in history {
                    record_firing(firing.scheduled_at, &firing.outcome)?;
                }
            }
            wakeup.works.insert(
                *id,
                WorkWakeup {
                    bot: work.bot,
                    conversation: work.conversation,
                    creator: work.creator,
                    trigger: work.trigger.clone(),
                    time_zone: work.time_zone.clone(),
                    paused: work.paused,
                    done: work.done,
                    next_due: work.next_due,
                    started_runs,
                },
            );
            if !work.done && !occurrences.intervals.is_empty() {
                wakeup.occurrences.insert(*id, occurrences);
            }
        }
        if let Some(hydration) = hydration {
            for quiet in &hydration.quiet_runs {
                if wakeup.works.contains_key(&quiet.work) {
                    wakeup.record_occurrence(quiet.work, quiet.scheduled_at, None)?;
                } else {
                    wakeup.insert_orphan_quiet(
                        quiet.work,
                        OrphanQuiet {
                            run: quiet.run,
                            bot: quiet.bot,
                            chat: quiet.chat,
                            at: quiet.scheduled_at,
                        },
                    )?;
                }
            }
        }
        let mut insert_run = |run: &super::RunView| -> Result<(), String> {
            if hydration.is_none()
                && run.quiet
                && let (Some(work), Some(at)) = (run.standing_work, run.standing_scheduled_at)
            {
                if wakeup.works.contains_key(&work) {
                    wakeup.record_occurrence(work, at, None)?;
                } else {
                    wakeup.insert_orphan_quiet(
                        work,
                        OrphanQuiet {
                            run: run.id,
                            bot: run.bot,
                            chat: run.chat,
                            at,
                        },
                    )?;
                }
            }
            let active = matches!(
                run.status,
                RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
            );
            let revivable = wakeup
                .revivable
                .iter()
                .filter_map(|(key, request)| (request.run == run.id).then_some(*key))
                .collect::<BTreeSet<_>>();
            if !active && revivable.is_empty() {
                return Ok(());
            }
            let run_id = run.id;
            let (vault_step, vault_call) = run
                .vault_request
                .and_then(|request| state.vault_requests.get(&request))
                .map_or((None, None), |request| {
                    (Some(request.step), Some(request.call.clone()))
                });
            let run = RunWakeup {
                chat: run.chat,
                bot: run.bot,
                acting: run.acting,
                origin: run.origin,
                status: run.status,
                started: run.started.is_some(),
                started_at: run.started_at,
                usage: run.usage,
                waiting: run.waiting.clone(),
                standing_work: run.standing_work,
                standing_scheduled_at: run.standing_scheduled_at,
                quiet: run.quiet,
                approval: run.approval,
                vault_request: run.vault_request,
                vault_step,
                vault_call,
                question: run.question,
                revivable,
            };
            if active {
                wakeup.runs.insert(run_id, run);
            } else {
                wakeup.terminal_runs.insert(run_id, run);
            }
            Ok(())
        };
        for run in state.runs.values() {
            insert_run(run)?;
        }
        if let Some(hydration) = hydration {
            for run in hydration.revivable_terminal_runs.values() {
                if !state.runs.contains_key(&run.id) {
                    insert_run(run)?;
                }
            }
        }
        for (at, request) in crate::expiry::pending_expiries(state) {
            let key = match request.kind() {
                crate::expiry::ExpiryKind::Approval => ExpiryKey::Approval(request.id()),
                crate::expiry::ExpiryKind::Credential => ExpiryKey::Credential(request.id()),
                crate::expiry::ExpiryKind::Question => ExpiryKey::Question(request.id()),
            };
            let (step, call) = match key {
                ExpiryKey::Credential(id) => state
                    .vault_requests
                    .get(&id)
                    .map_or((None, None), |request| {
                        (Some(request.step), Some(request.call.clone()))
                    }),
                ExpiryKey::Approval(_) | ExpiryKey::Question(_) => (None, None),
            };
            wakeup.expiries.insert(
                key,
                PendingExpiry {
                    at,
                    run: request.run(),
                    bot: request.bot(),
                    step,
                    call,
                },
            );
        }
        for id in wakeup.works.keys().copied().collect::<Vec<_>>() {
            wakeup.prune_occurrences(id);
        }
        Ok(wakeup)
    }

    /// Applies one already-validated event to the cache.
    ///
    /// The production wakeup predicate deliberately keeps its existing shape.
    /// Group and Chat metadata also updates the small amount of identity needed
    /// by later cascades, without causing an extra durable wakeup-index write.
    ///
    /// This is an incremental cache update, not a transaction: a late capacity
    /// error can leave earlier metadata changes in place. `CommitPlan::build`
    /// calls it only on a cloned cache, so rejection leaves the caller's cache
    /// unchanged. Direct callers must likewise clone or discard on error.
    pub(crate) fn apply_event(&mut self, event: &Event) -> Result<(), String> {
        if !event_affects_wakeup(event.kind)
            && !matches!(
                event.kind,
                EventKind::ChatCreated | EventKind::GroupCreated | EventKind::GroupGrantSet
            )
        {
            return Ok(());
        }
        let data = event
            .kind
            .decode(&event.data)
            .map_err(|error| error.to_string())?;
        match data {
            EventData::ChatCreated(data) => {
                self.chats.insert(
                    data.chat,
                    ChatWakeup {
                        owner: data.owner,
                        bot: data.bot,
                    },
                );
            }
            EventData::GroupCreated(data) => {
                self.groups.insert(data.group, None);
            }
            EventData::GroupDeleted(data) => {
                self.groups.remove(&data.group);
                for work in self
                    .works
                    .values_mut()
                    .filter(|work| work.conversation == data.group)
                {
                    work.paused = true;
                    work.next_due = None;
                }
            }
            EventData::GroupGrantSet(data) => {
                if data.principal == GroupPrincipal::Everyone {
                    self.groups.insert(data.group, Some(data.role));
                }
            }
            EventData::GroupGrantRevoked(data) => match data.principal {
                GroupPrincipal::Everyone => {
                    self.groups.insert(data.group, None);
                }
                GroupPrincipal::User { id } => {
                    if !self.group_keeps_post(data.group) {
                        self.pause_work_where(|work| {
                            work.conversation == data.group && work.creator == id
                        });
                    }
                }
                GroupPrincipal::Bot { id } => {
                    self.pause_work_where(|work| work.conversation == data.group && work.bot == id)
                }
            },
            EventData::GroupMemberRemoved(data) => match data.member {
                neha::record::GroupMemberRef::User { id } => {
                    if !self.group_keeps_post(data.group) {
                        self.pause_work_where(|work| {
                            work.conversation == data.group && work.creator == id
                        });
                    }
                }
                neha::record::GroupMemberRef::Bot { id } => {
                    self.pause_work_where(|work| work.conversation == data.group && work.bot == id)
                }
            },
            EventData::SpaceUpdated(data) => {
                if self.standing_work_paused && !data.standing_work_paused {
                    for work in self
                        .works
                        .values_mut()
                        .filter(|work| !work.paused && !work.done)
                    {
                        work.next_due =
                            standing::next_due(&work.trigger, event.at, &work.time_zone);
                    }
                    for id in self.works.keys().copied().collect::<Vec<_>>() {
                        self.prune_occurrences(id);
                    }
                }
                self.standing_work_paused = data.standing_work_paused;
            }
            EventData::StandingWorkAdded(data) => {
                let next_due = match &data.trigger {
                    StandingTrigger::Schedule(schedule) => match schedule.at {
                        Some(at) => Some(at),
                        None => standing::next_due(&data.trigger, event.at, &data.time_zone),
                    },
                    StandingTrigger::Watch(_) => {
                        standing::next_due(&data.trigger, event.at, &data.time_zone)
                    }
                };
                self.works.insert(
                    data.work,
                    WorkWakeup {
                        bot: data.bot,
                        conversation: data.conversation,
                        creator: data.creator,
                        trigger: data.trigger,
                        time_zone: data.time_zone,
                        paused: false,
                        done: false,
                        next_due,
                        started_runs: BTreeSet::new(),
                    },
                );
                if let Some(orphaned) = self.orphan_quiet.remove(&data.work) {
                    for quiet in orphaned {
                        self.record_occurrence(data.work, quiet.at, None)?;
                    }
                }
                let quiet_occurrences = self
                    .runs
                    .values()
                    .filter(|run| {
                        run.quiet
                            && run.standing_work == Some(data.work)
                            && run.standing_scheduled_at.is_some()
                    })
                    .map(|run| run.standing_scheduled_at.expect("checked above"))
                    .collect::<Vec<_>>();
                for at in quiet_occurrences {
                    self.record_occurrence(data.work, at, None)?;
                }
                self.prune_occurrences(data.work);
            }
            EventData::StandingWorkUpdated(data) => {
                let work = self
                    .works
                    .get_mut(&data.work)
                    .ok_or("wakeup Standing Work update names existing work")?;
                if work.done {
                    work.paused = false;
                    work.next_due = None;
                } else {
                    let trigger_changed = data.trigger.is_some();
                    if let Some(trigger) = data.trigger {
                        work.trigger = trigger;
                    }
                    if let Some(paused) = data.paused {
                        work.paused = paused;
                    }
                    if work.paused {
                        work.next_due = None;
                    } else if trigger_changed || data.paused == Some(false) {
                        work.next_due =
                            standing::next_due(&work.trigger, event.at, &work.time_zone);
                    }
                }
                self.prune_occurrences(data.work);
            }
            EventData::StandingWorkRemoved(data) => {
                // The production command path creates IDs with Id::new() and
                // relies on never reusing them; the legacy reducer itself only
                // checks current existence and does not enforce that invariant.
                // Full State retains firing history after removal, but keeping
                // that unbounded history here only to support a synthetic
                // remove/re-add would defeat this cache's bound. Production
                // never reuses the ID; synthetic reuse is outside this cache's
                // contract and is not detected at runtime.
                self.works.remove(&data.work);
                self.occurrences.remove(&data.work);
            }
            EventData::StandingWorkFired(data) => {
                let work = self
                    .works
                    .get(&data.work)
                    .ok_or("wakeup Standing Work firing names existing work")?;
                let one_time = matches!(
                    &work.trigger,
                    StandingTrigger::Schedule(schedule) if schedule.at.is_some()
                );
                let preserve_due = matches!(
                    data.outcome,
                    StandingOutcome::Skipped {
                        reason: StandingSkipReason::Throttled
                            | StandingSkipReason::Paused
                            | StandingSkipReason::BotUnavailable
                            | StandingSkipReason::QuotaExceeded,
                        ..
                    }
                );
                let started = match data.outcome {
                    StandingOutcome::Started { run, .. } => Some(run),
                    StandingOutcome::Checked { .. } | StandingOutcome::Skipped { .. } => None,
                };
                self.record_occurrence(data.work, data.scheduled_at, started)?;
                let work = self.works.get_mut(&data.work).expect("read above");
                if one_time {
                    if !preserve_due {
                        work.next_due = None;
                    }
                } else if !preserve_due && !data.manual {
                    if work.paused || work.done {
                        work.next_due = None;
                    } else {
                        work.next_due =
                            standing::next_due(&work.trigger, data.scheduled_at, &work.time_zone);
                    }
                }
                self.prune_occurrences(data.work);
            }
            EventData::StandingWorkAutoPaused(data) => {
                let work = self
                    .works
                    .get_mut(&data.work)
                    .ok_or("wakeup auto-paused Standing Work exists")?;
                work.paused = true;
                work.done = false;
                work.next_due = None;
            }
            EventData::StandingWorkFingerprint(_) | EventData::StandingWorkStopped(_) => {}
            EventData::RunQueued(data) => {
                if data.quiet
                    && let (Some(work), Some(at)) = (data.standing_work, data.standing_scheduled_at)
                {
                    if self.works.contains_key(&work) {
                        self.record_occurrence(work, at, None)?;
                    } else {
                        self.insert_orphan_quiet(
                            work,
                            OrphanQuiet {
                                run: data.run,
                                bot: data.bot,
                                chat: data.chat,
                                at,
                            },
                        )?;
                    }
                }
                self.runs.insert(
                    data.run,
                    RunWakeup {
                        chat: data.chat,
                        bot: data.bot,
                        acting: event.acting.ok_or("a run names the User it acts for")?,
                        origin: data.origin,
                        status: RunStatus::Queued,
                        started: false,
                        started_at: None,
                        usage: Some(Usage::default()),
                        waiting: None,
                        standing_work: data.standing_work,
                        standing_scheduled_at: data.standing_scheduled_at,
                        quiet: data.quiet,
                        approval: None,
                        vault_request: None,
                        vault_step: None,
                        vault_call: None,
                        question: None,
                        revivable: BTreeSet::new(),
                    },
                );
            }
            EventData::RunStarted(data) => {
                if let Some(mut run) = self.terminal_runs.remove(&data.run) {
                    run.status = RunStatus::Running;
                    run.started = true;
                    run.started_at = Some(event.at);
                    self.runs.insert(data.run, run);
                } else {
                    let run = self.runs.entry(data.run).or_insert_with(|| RunWakeup {
                        chat: data.chat,
                        bot: data.bot,
                        acting: event.acting.expect("validated start names its User"),
                        origin: RunOrigin::User,
                        status: RunStatus::Running,
                        started: true,
                        started_at: Some(event.at),
                        usage: Some(Usage::default()),
                        waiting: None,
                        standing_work: None,
                        standing_scheduled_at: None,
                        quiet: false,
                        approval: None,
                        vault_request: None,
                        vault_step: None,
                        vault_call: None,
                        question: None,
                        revivable: BTreeSet::new(),
                    });
                    run.status = RunStatus::Running;
                    run.started = true;
                    run.started_at = Some(event.at);
                }
            }
            EventData::RunWaiting(data) => {
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("wakeup run wait names an active run")?;
                run.status = if data.answer == Some(neha::record::TakeoverAnswer::NotNow) {
                    RunStatus::Running
                } else {
                    RunStatus::Waiting
                };
                match data.answer {
                    None => {
                        run.waiting = Some(RunWaitView {
                            reason: data.reason,
                            text: data.text,
                            answer: None,
                            request: data.request,
                        });
                    }
                    Some(answer) => {
                        if let Some(waiting) = run.waiting.as_mut() {
                            waiting.answer = Some(answer);
                            if answer == neha::record::TakeoverAnswer::TakeControl
                                && data.reason == neha::record::RunWaitReason::Control
                            {
                                waiting.reason = neha::record::RunWaitReason::Control;
                                waiting.text = None;
                            }
                        }
                    }
                }
            }
            EventData::RunResumed(data) => {
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("wakeup run resume names an active run")?;
                run.status = RunStatus::Running;
                run.waiting = None;
            }
            EventData::RunFinished(data) => {
                let started_work = self
                    .runs
                    .get(&data.run)
                    .and_then(|run| run.standing_work)
                    .filter(|work| self.occurrence_started(*work, data.run))
                    .or_else(|| {
                        self.works.iter().find_map(|(work, metadata)| {
                            metadata.started_runs.contains(&data.run).then_some(*work)
                        })
                    });
                if let Some(work_id) = started_work
                    && let Some(work) = self.works.get_mut(&work_id)
                    && matches!(
                        &work.trigger,
                        StandingTrigger::Schedule(schedule) if schedule.at.is_some()
                    )
                    && matches!(
                        data.status,
                        RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled
                    )
                {
                    work.done = true;
                    work.paused = false;
                    work.next_due = None;
                }
                if let Some(work_id) = started_work {
                    self.prune_occurrences(work_id);
                }
                self.finish_run(data.run, data.status);
            }
            EventData::ApprovalRequested(data) => {
                let run = self.run_mut(data.run)?;
                run.status = RunStatus::Waiting;
                run.approval = Some(data.approval);
                self.register_revivable(
                    RevivableKey::Approval(data.approval),
                    RevivableRequest {
                        run: data.run,
                        bot: data.bot,
                        chat: data.chat,
                        step: None,
                        call: None,
                    },
                );
                if let Some(at) = data.expires_at {
                    self.expiries.insert(
                        ExpiryKey::Approval(data.approval),
                        PendingExpiry {
                            at,
                            run: data.run,
                            bot: data.bot,
                            step: None,
                            call: None,
                        },
                    );
                }
            }
            EventData::ApprovalDecided(data) => {
                self.expiries.remove(&ExpiryKey::Approval(data.approval));
                self.resolve_revivable(RevivableKey::Approval(data.approval));
                let run = self.run_any_mut(data.run)?;
                run.approval = None;
                if data.allow {
                    run.status = RunStatus::Running;
                    self.revive_run(data.run)?;
                } else {
                    self.cleanup_terminal_run(data.run);
                }
            }
            EventData::ApprovalExpired(data) => {
                self.expiries.remove(&ExpiryKey::Approval(data.approval));
                self.resolve_revivable(RevivableKey::Approval(data.approval));
                let run = self.run_mut(data.run)?;
                run.approval = None;
                run.status = RunStatus::Running;
            }
            EventData::VaultRequested(data) => {
                let run = self.run_mut(data.run)?;
                run.status = RunStatus::Waiting;
                run.vault_request = Some(data.request);
                run.vault_step = Some(data.step);
                run.vault_call = Some(data.call.clone());
                self.register_revivable(
                    RevivableKey::Credential(data.request),
                    RevivableRequest {
                        run: data.run,
                        bot: data.bot,
                        chat: data.chat,
                        step: Some(data.step),
                        call: Some(data.call.clone()),
                    },
                );
                if let Some(at) = data.expires_at {
                    self.expiries.insert(
                        ExpiryKey::Credential(data.request),
                        PendingExpiry {
                            at,
                            run: data.run,
                            bot: data.bot,
                            step: Some(data.step),
                            call: Some(data.call.clone()),
                        },
                    );
                }
            }
            EventData::VaultSaved(data) => {
                if let Some(request) = data.request {
                    self.expiries.remove(&ExpiryKey::Credential(request));
                    let revivable = self
                        .resolve_revivable(RevivableKey::Credential(request))
                        .ok_or("wakeup Vault save names a revivable request")?;
                    self.run_any_mut(revivable.run)?.status = RunStatus::Running;
                    self.revive_run(revivable.run)?;
                }
            }
            EventData::VaultDeclined(data) => {
                self.expiries.remove(&ExpiryKey::Credential(data.request));
                self.resolve_revivable(RevivableKey::Credential(data.request));
                if let Ok(run) = self.run_any_mut(data.run)
                    && run.vault_request == Some(data.request)
                {
                    run.vault_request = None;
                    run.vault_step = None;
                    run.vault_call = None;
                }
                self.cleanup_terminal_run(data.run);
            }
            EventData::VaultAnswered(data) => {
                if let Ok(run) = self.run_any_mut(data.run)
                    && run.vault_step == Some(data.step)
                    && run.vault_call.as_deref() == Some(data.call.as_str())
                {
                    run.vault_request = None;
                    run.vault_step = None;
                    run.vault_call = None;
                }
            }
            EventData::CredentialExpired(data) => {
                self.expiries.remove(&ExpiryKey::Credential(data.request));
                self.resolve_revivable(RevivableKey::Credential(data.request));
                let run = self.run_mut(data.run)?;
                run.vault_request = None;
                run.vault_step = None;
                run.vault_call = None;
                run.status = RunStatus::Running;
            }
            EventData::QuestionRequested(data) => {
                let run = self.run_mut(data.run)?;
                run.status = RunStatus::Waiting;
                run.question = Some(data.question);
                if let Some(at) = data.expires_at {
                    self.expiries.insert(
                        ExpiryKey::Question(data.question),
                        PendingExpiry {
                            at,
                            run: data.run,
                            bot: data.bot,
                            step: None,
                            call: None,
                        },
                    );
                }
            }
            EventData::QuestionDecided(data) => {
                self.expiries.remove(&ExpiryKey::Question(data.question));
                let run = self.run_mut(data.run)?;
                run.question = None;
                run.status = RunStatus::Running;
            }
            EventData::QuestionExpired(data) => {
                self.expiries.remove(&ExpiryKey::Question(data.question));
                let run = self.run_mut(data.run)?;
                run.question = None;
                run.status = RunStatus::Running;
            }
            EventData::BotDeleted(data) => {
                let bot_chats = self
                    .chats
                    .iter()
                    .filter_map(|(id, chat)| (chat.bot == data.bot).then_some(*id))
                    .collect::<HashSet<_>>();
                let works = self
                    .works
                    .iter()
                    .filter_map(|(id, work)| (work.bot == data.bot).then_some(*id))
                    .collect::<Vec<_>>();
                for work in works {
                    self.works.remove(&work);
                    self.occurrences.remove(&work);
                }
                let runs = self
                    .runs
                    .iter()
                    .chain(self.terminal_runs.iter())
                    .filter_map(|(id, run)| {
                        (run.bot == data.bot || bot_chats.contains(&run.chat)).then_some(*id)
                    })
                    .collect::<Vec<_>>();
                for run in runs {
                    self.remove_run(run);
                }
                self.expiries.retain(|_, expiry| expiry.bot != data.bot);
                self.chats.retain(|id, _| !bot_chats.contains(id));
                self.orphan_quiet.retain(|_, entries| {
                    entries
                        .retain(|quiet| quiet.bot != data.bot && !bot_chats.contains(&quiet.chat));
                    !entries.is_empty()
                });
                self.revivable.retain(|_, request| request.bot != data.bot);
            }
            EventData::UserRemoved(data) => {
                let user_chats = self
                    .chats
                    .iter()
                    .filter_map(|(id, chat)| (chat.owner == data.user).then_some(*id))
                    .collect::<HashSet<_>>();
                let runs = self
                    .runs
                    .iter()
                    .chain(self.terminal_runs.iter())
                    .filter_map(|(id, run)| user_chats.contains(&run.chat).then_some(*id))
                    .collect::<Vec<_>>();
                for run in runs {
                    self.remove_run(run);
                }
                self.chats.retain(|id, _| !user_chats.contains(id));
                self.orphan_quiet.retain(|_, entries| {
                    entries.retain(|quiet| !user_chats.contains(&quiet.chat));
                    !entries.is_empty()
                });
            }
            _ => {}
        }
        Ok(())
    }

    /// Returns the earliest Standing Work schedule or stale-run deadline.
    ///
    /// Matches `standing::next_wake` without scanning `State::runs` or
    /// `State::standing_firings`, and omits Approval/Question/Vault expiries.
    pub(crate) fn next_standing_wake(&self, now: Timestamp) -> Option<Timestamp> {
        let mut next = self
            .works
            .iter()
            .filter(|(_, work)| !work.paused && !work.done)
            .filter_map(|(id, work)| self.next_unhandled(*id, work))
            .min();
        for run in self.runs.values() {
            if run.origin == RunOrigin::StandingWork
                && run.status == RunStatus::Queued
                && !run.started
                && let Some(at) = run.standing_scheduled_at
            {
                let stale = Timestamp::from_microseconds(
                    at.as_microseconds().saturating_add(standing::STALE_MICROS),
                )
                .unwrap_or(Timestamp::UNIX_EPOCH);
                if stale > now {
                    next = Some(next.map_or(stale, |current| current.min(stale)));
                }
            }
        }
        next
    }

    /// Returns the earliest durable wakeup represented by this cache.
    pub(crate) fn next_wakeup_at(&self, now: Timestamp) -> Option<Timestamp> {
        let mut next = self.next_standing_wake(now);
        for (key, expiry) in &self.expiries {
            if self
                .runs
                .get(&expiry.run)
                .is_some_and(|run| run.status == RunStatus::Waiting && key.matches(run))
            {
                next = Some(next.map_or(expiry.at, |current| current.min(expiry.at)));
            }
        }
        next
    }

    fn next_unhandled(&self, id: Id, work: &WorkWakeup) -> Option<Timestamp> {
        let mut cursor = work.next_due?;
        for _ in 0..200_000 {
            let handled = self
                .occurrences
                .get(&id)
                .is_some_and(|occurrences| occurrences.contains(cursor));
            if !handled {
                return Some(cursor);
            }
            cursor = standing::next_due(&work.trigger, cursor, &work.time_zone)?;
        }
        None
    }

    fn record_occurrence(
        &mut self,
        work: Id,
        at: Timestamp,
        started: Option<Id>,
    ) -> Result<(), String> {
        let Some(metadata) = self.works.get(&work) else {
            return Ok(());
        };
        let next_due = metadata.next_due;
        let one_time = matches!(
            &metadata.trigger,
            StandingTrigger::Schedule(schedule) if schedule.at.is_some()
        );
        let trigger = metadata.trigger.clone();
        let time_zone = metadata.time_zone.clone();
        if let Some(run) = started
            && one_time
        {
            let started_runs = &mut self.works.get_mut(&work).expect("read above").started_runs;
            if started_runs.len() >= MAX_STARTED_RUNS_PER_WORK && !started_runs.contains(&run) {
                return Err(
                    "Standing Work started-run metadata exceeds its bounded capacity".to_owned(),
                );
            }
            started_runs.insert(run);
        }
        let Some(next_due) = next_due else {
            // With no due instant full State cannot consult this work's
            // occurrences. A later resume computes a due after the recorded
            // manual events, so only one-time Started run identities above are
            // needed to reproduce RunFinished.
            return Ok(());
        };
        if at < next_due {
            return Ok(());
        }
        if !occurrence_reachable(&trigger, &time_zone, next_due, at) {
            // Manual Run now timestamps need not land on the schedule grid.
            // Full State retains them, but next_unhandled can never visit them.
            return Ok(());
        }
        let occurrences = self.occurrences.entry(work).or_default();
        occurrences.insert(at, &trigger, &time_zone)?;
        self.prune_occurrences(work);
        Ok(())
    }

    fn insert_orphan_quiet(&mut self, work: Id, quiet: OrphanQuiet) -> Result<(), String> {
        let count = self.orphan_quiet.values().map(BTreeSet::len).sum::<usize>();
        let existing = self
            .orphan_quiet
            .get(&work)
            .is_some_and(|entries| entries.contains(&quiet));
        if count >= MAX_ORPHAN_QUIET_OCCURRENCES && !existing {
            return Err("quiet Run occurrence metadata exceeds its bounded capacity".to_owned());
        }
        self.orphan_quiet.entry(work).or_default().insert(quiet);
        Ok(())
    }

    fn occurrence_started(&self, work: Id, run: Id) -> bool {
        self.works
            .get(&work)
            .is_some_and(|work| work.started_runs.contains(&run))
    }

    fn prune_occurrences(&mut self, id: Id) {
        let Some(work) = self.works.get(&id) else {
            return;
        };
        let Some(next_due) = work.next_due else {
            if work.done {
                self.occurrences.remove(&id);
            }
            return;
        };
        if let Some(occurrences) = self.occurrences.get_mut(&id) {
            occurrences.retain_from(next_due);
            if occurrences.intervals.is_empty() {
                self.occurrences.remove(&id);
            }
        }
    }

    fn group_keeps_post(&self, group: Id) -> bool {
        self.groups
            .get(&group)
            .copied()
            .flatten()
            .is_some_and(|role| role.includes(GroupRole::Post))
    }

    fn pause_work_where(&mut self, keep: impl Fn(&WorkWakeup) -> bool) {
        for work in self.works.values_mut().filter(|work| keep(work)) {
            work.paused = true;
            work.next_due = None;
        }
    }

    fn run_mut(&mut self, run: Id) -> Result<&mut RunWakeup, String> {
        self.runs
            .get_mut(&run)
            .ok_or_else(|| format!("wakeup metadata omitted active run {run}"))
    }

    fn run_any_mut(&mut self, run: Id) -> Result<&mut RunWakeup, String> {
        self.runs
            .get_mut(&run)
            .or_else(|| self.terminal_runs.get_mut(&run))
            .ok_or_else(|| format!("wakeup metadata omitted run {run}"))
    }

    fn register_revivable(&mut self, key: RevivableKey, request: RevivableRequest) {
        let run = request.run;
        self.revivable.insert(key, request);
        if let Some(run) = self
            .runs
            .get_mut(&run)
            .or_else(|| self.terminal_runs.get_mut(&run))
        {
            run.revivable.insert(key);
        }
    }

    fn resolve_revivable(&mut self, key: RevivableKey) -> Option<RevivableRequest> {
        let request = self.revivable.remove(&key)?;
        if let Some(run) = self
            .runs
            .get_mut(&request.run)
            .or_else(|| self.terminal_runs.get_mut(&request.run))
        {
            run.revivable.remove(&key);
        }
        Some(request)
    }

    fn revive_run(&mut self, run: Id) -> Result<&mut RunWakeup, String> {
        if let Some(mut metadata) = self.terminal_runs.remove(&run) {
            metadata.status = RunStatus::Running;
            self.runs.insert(run, metadata);
        }
        self.run_mut(run)
    }

    fn cleanup_terminal_run(&mut self, run: Id) {
        if self
            .terminal_runs
            .get(&run)
            .is_some_and(|run| run.revivable.is_empty())
        {
            self.terminal_runs.remove(&run);
        }
    }

    fn finish_run(&mut self, run: Id, status: RunStatus) {
        let Some(mut metadata) = self
            .runs
            .remove(&run)
            .or_else(|| self.terminal_runs.remove(&run))
        else {
            self.expiries.retain(|_, expiry| expiry.run != run);
            return;
        };
        metadata.status = status;
        metadata.approval = None;
        metadata.vault_request = None;
        metadata.vault_step = None;
        metadata.vault_call = None;
        metadata.question = None;
        metadata.waiting = None;
        self.expiries.retain(|_, expiry| expiry.run != run);
        if !metadata.revivable.is_empty() {
            self.terminal_runs.insert(run, metadata);
        }
    }

    fn remove_run(&mut self, run: Id) {
        self.runs.remove(&run);
        self.terminal_runs.remove(&run);
        self.expiries.retain(|_, expiry| expiry.run != run);
        self.revivable.retain(|_, request| request.run != run);
        self.orphan_quiet.retain(|_, entries| {
            entries.retain(|quiet| quiet.run != run);
            !entries.is_empty()
        });
    }

    /// Returns whether the cache currently treats a Run as active.
    #[cfg(test)]
    pub(crate) fn has_active_run(&self, run: Id) -> bool {
        self.runs.contains_key(&run)
    }

    /// Returns the number of terminal Runs retained for late answers.
    #[cfg(test)]
    pub(crate) fn terminal_run_count(&self) -> usize {
        self.terminal_runs.len()
    }

    /// Returns the number of unresolved requests that can revive a Run.
    #[cfg(test)]
    pub(crate) fn revivable_count(&self) -> usize {
        self.revivable.len()
    }

    /// Returns the active Vault request identity kept for one Run.
    #[cfg(test)]
    pub(crate) fn vault_request_meta(&self, run: Id) -> Option<(Id, u32, String)> {
        let run = self.runs.get(&run)?;
        Some((run.vault_request?, run.vault_step?, run.vault_call.clone()?))
    }

    /// Returns the number of retained occurrences for one Standing Work.
    #[cfg(test)]
    pub(crate) fn occurrence_count(&self, work: Id) -> usize {
        self.occurrences
            .get(&work)
            .map_or(0, |occurrences| occurrences.intervals.len())
    }

    /// Returns the number of quiet occurrences waiting for their Work.
    #[cfg(test)]
    pub(crate) fn orphan_quiet_count(&self) -> usize {
        self.orphan_quiet.values().map(BTreeSet::len).sum()
    }
}

fn occurrence_reachable(
    trigger: &StandingTrigger,
    time_zone: &str,
    mut cursor: Timestamp,
    at: Timestamp,
) -> bool {
    for _ in 0..200_000 {
        if cursor == at {
            return true;
        }
        if cursor > at {
            return false;
        }
        let Some(next) = standing::next_due(trigger, cursor, time_zone) else {
            return false;
        };
        cursor = next;
    }
    false
}

/// Whether an append can change the durable wakeup deadline.
pub(crate) fn event_affects_wakeup(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::StandingWorkAdded
            | EventKind::StandingWorkUpdated
            | EventKind::StandingWorkRemoved
            | EventKind::StandingWorkFired
            | EventKind::StandingWorkFingerprint
            | EventKind::StandingWorkAutoPaused
            | EventKind::StandingWorkStopped
            | EventKind::BotDeleted
            | EventKind::GroupDeleted
            | EventKind::GroupMemberRemoved
            | EventKind::GroupGrantRevoked
            | EventKind::UserRemoved
            | EventKind::SpaceUpdated
            | EventKind::ApprovalRequested
            | EventKind::ApprovalDecided
            | EventKind::ApprovalExpired
            | EventKind::VaultRequested
            | EventKind::VaultSaved
            | EventKind::VaultDeclined
            | EventKind::VaultAnswered
            | EventKind::CredentialExpired
            | EventKind::QuestionRequested
            | EventKind::QuestionDecided
            | EventKind::QuestionExpired
            | EventKind::RunQueued
            | EventKind::RunStarted
            | EventKind::RunWaiting
            | EventKind::RunResumed
            | EventKind::RunFinished
    )
}
