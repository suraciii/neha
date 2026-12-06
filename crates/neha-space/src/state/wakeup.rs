//! The small, event-derived state needed to compute durable wakeups.
//!
//! This cache mirrors only the scheduling consequences of the full projection.
//! It never copies Messages, Run payloads, or Standing Work instructions. Active
//! Run and Group metadata is retained because expiry validity and Group grants
//! depend on it; terminal Run history is represented only by the Standing Work
//! occurrences that can still affect the next due instant.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};

use neha::id::Id;
use neha::record::{
    Event, EventData, EventKind, GroupPrincipal, GroupRole, RunOrigin, RunStatus, StandingOutcome,
    StandingSkipReason, StandingTrigger,
};
use neha::time::Timestamp;

use crate::standing;
use crate::state::State;

/// The scheduling subset of the projection used by the wakeup index.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WakeupState {
    works: HashMap<Id, WorkWakeup>,
    occurrences: HashMap<Id, BTreeMap<Timestamp, Option<Id>>>,
    runs: HashMap<Id, RunWakeup>,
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
}

#[derive(Clone, Debug, PartialEq)]
struct RunWakeup {
    chat: Id,
    bot: Id,
    acting: Id,
    private_owner: Option<Id>,
    origin: RunOrigin,
    status: RunStatus,
    started: bool,
    standing_work: Option<Id>,
    standing_scheduled_at: Option<Timestamp>,
    quiet: bool,
    approval: Option<Id>,
    vault_request: Option<Id>,
    question: Option<Id>,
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
    pub(crate) fn from_state(state: &State) -> Self {
        let mut wakeup = Self {
            standing_work_paused: state.standing_work_paused,
            ..Self::default()
        };
        for (id, group) in &state.groups {
            wakeup.groups.insert(*id, group.everyone);
        }
        for (id, work) in &state.standing_work {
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
                },
            );
            if let Some(history) = state.standing_firings.get(id) {
                let occurrences = wakeup.occurrences.entry(*id).or_default();
                for firing in history {
                    let started = match firing.outcome {
                        StandingOutcome::Started { run, .. } => Some(run),
                        StandingOutcome::Checked { .. } | StandingOutcome::Skipped { .. } => None,
                    };
                    occurrences.insert(firing.scheduled_at, started);
                }
            }
        }
        for run in state.runs.values() {
            if run.quiet
                && let (Some(work), Some(at)) = (run.standing_work, run.standing_scheduled_at)
                && wakeup.works.contains_key(&work)
            {
                wakeup.record_occurrence(work, at, None);
            }
            if !matches!(
                run.status,
                RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
            ) {
                continue;
            }
            wakeup.runs.insert(
                run.id,
                RunWakeup {
                    chat: run.chat,
                    bot: run.bot,
                    acting: run.acting,
                    private_owner: state.chats.get(&run.chat).map(|chat| chat.owner),
                    origin: run.origin,
                    status: run.status,
                    started: run.started.is_some(),
                    standing_work: run.standing_work,
                    standing_scheduled_at: run.standing_scheduled_at,
                    quiet: run.quiet,
                    approval: run.approval,
                    vault_request: run.vault_request,
                    question: run.question,
                },
            );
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
        wakeup
    }

    /// Applies one already-validated event to the cache.
    ///
    /// The production wakeup predicate deliberately keeps its existing shape.
    /// Group creation and grant changes also update the small amount of Group
    /// metadata needed by later member removals, without causing an extra
    /// durable wakeup-index write on their own.
    pub(crate) fn apply_event(&mut self, event: &Event) -> Result<(), String> {
        if !event_affects_wakeup(event.kind)
            && !matches!(
                event.kind,
                EventKind::GroupCreated | EventKind::GroupGrantSet
            )
        {
            return Ok(());
        }
        let data = event
            .kind
            .decode(&event.data)
            .map_err(|error| error.to_string())?;
        match data {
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
                    },
                );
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
                // Standing Work IDs are single-use for the life of the record:
                // commands create them with Id::new() and retries are idempotent.
                // Full State retains firing history after removal, but keeping
                // that unbounded history here only to support a synthetic
                // remove/re-add of the same ID would defeat this cache's bound.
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
                let preserve_due = data.outcome
                    == StandingOutcome::Skipped {
                        reason: StandingSkipReason::Throttled,
                    }
                    || matches!(
                        data.outcome,
                        StandingOutcome::Skipped {
                            reason: StandingSkipReason::Paused | StandingSkipReason::BotUnavailable
                        }
                    );
                let started = match data.outcome {
                    StandingOutcome::Started { run, .. } => Some(run),
                    StandingOutcome::Checked { .. } | StandingOutcome::Skipped { .. } => None,
                };
                self.record_occurrence(data.work, data.scheduled_at, started);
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
                let private_owner = self.private_owner(data.chat, event.acting);
                if data.quiet
                    && let (Some(work), Some(at)) = (data.standing_work, data.standing_scheduled_at)
                {
                    self.record_occurrence(work, at, None);
                }
                self.runs.insert(
                    data.run,
                    RunWakeup {
                        chat: data.chat,
                        bot: data.bot,
                        acting: event.acting.ok_or("a run names the User it acts for")?,
                        private_owner,
                        origin: data.origin,
                        status: RunStatus::Queued,
                        started: false,
                        standing_work: data.standing_work,
                        standing_scheduled_at: data.standing_scheduled_at,
                        quiet: data.quiet,
                        approval: None,
                        vault_request: None,
                        question: None,
                    },
                );
            }
            EventData::RunStarted(data) => {
                let private_owner = self.private_owner(data.chat, event.acting);
                let run = self.runs.entry(data.run).or_insert_with(|| RunWakeup {
                    chat: data.chat,
                    bot: data.bot,
                    acting: event.acting.expect("validated start names its User"),
                    private_owner,
                    origin: RunOrigin::User,
                    status: RunStatus::Running,
                    started: true,
                    standing_work: None,
                    standing_scheduled_at: None,
                    quiet: false,
                    approval: None,
                    vault_request: None,
                    question: None,
                });
                run.status = RunStatus::Running;
                run.started = true;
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
            }
            EventData::RunResumed(data) => {
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("wakeup run resume names an active run")?;
                run.status = RunStatus::Running;
            }
            EventData::RunFinished(data) => {
                let started_work = self
                    .runs
                    .get(&data.run)
                    .and_then(|run| run.standing_work)
                    .filter(|work| self.occurrence_started(*work, data.run))
                    .or_else(|| {
                        self.occurrences.iter().find_map(|(work, occurrences)| {
                            occurrences
                                .values()
                                .any(|started| *started == Some(data.run))
                                .then_some(*work)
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
                self.remove_run(data.run);
            }
            EventData::ApprovalRequested(data) => {
                let run = self.run_mut_for_request(data.run, data.chat, data.bot, data.acting);
                run.status = RunStatus::Waiting;
                run.approval = Some(data.approval);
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
                if let Ok(run) = self.run_mut(data.run) {
                    run.approval = None;
                    if data.allow {
                        run.status = RunStatus::Running;
                    }
                }
            }
            EventData::ApprovalExpired(data) => {
                self.expiries.remove(&ExpiryKey::Approval(data.approval));
                let run = self.run_mut(data.run)?;
                run.approval = None;
                run.status = RunStatus::Running;
            }
            EventData::VaultRequested(data) => {
                let run = self.run_mut_for_request(data.run, data.chat, data.bot, data.acting);
                run.status = RunStatus::Waiting;
                run.vault_request = Some(data.request);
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
                    let run = self
                        .expiries
                        .get(&ExpiryKey::Credential(request))
                        .map(|expiry| expiry.run);
                    self.expiries.remove(&ExpiryKey::Credential(request));
                    if let Some(run) = run {
                        self.run_mut(run)?.status = RunStatus::Running;
                    }
                }
            }
            EventData::VaultDeclined(data) => {
                self.expiries.remove(&ExpiryKey::Credential(data.request));
                if let Ok(run) = self.run_mut(data.run)
                    && run.vault_request == Some(data.request)
                {
                    run.vault_request = None;
                }
            }
            EventData::VaultAnswered(data) => {
                let answered = self.expiries.iter().find_map(|(key, expiry)| {
                    (expiry.run == data.run
                        && expiry.step == Some(data.step)
                        && expiry.call.as_deref() == Some(data.call.as_str()))
                    .then_some(*key)
                });
                if let Some(key) = answered {
                    self.expiries.remove(&key);
                    if let ExpiryKey::Credential(request) = key
                        && let Ok(run) = self.run_mut(data.run)
                        && run.vault_request == Some(request)
                    {
                        run.vault_request = None;
                    }
                }
            }
            EventData::CredentialExpired(data) => {
                self.expiries.remove(&ExpiryKey::Credential(data.request));
                let run = self.run_mut(data.run)?;
                run.vault_request = None;
                run.status = RunStatus::Running;
            }
            EventData::QuestionRequested(data) => {
                let run = self.run_mut_for_request(data.run, data.chat, data.bot, data.acting);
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
                    .filter_map(|(id, run)| (run.bot == data.bot).then_some(*id))
                    .collect::<Vec<_>>();
                for run in runs {
                    self.remove_run(run);
                }
                self.expiries.retain(|_, expiry| expiry.bot != data.bot);
            }
            EventData::UserRemoved(data) => {
                let runs = self
                    .runs
                    .iter()
                    .filter_map(|(id, run)| (run.private_owner == Some(data.user)).then_some(*id))
                    .collect::<Vec<_>>();
                for run in runs {
                    self.remove_run(run);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Returns the earliest durable wakeup represented by this cache.
    pub(crate) fn next_wakeup_at(&self, now: Timestamp) -> Option<Timestamp> {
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
                .is_some_and(|occurrences| occurrences.contains_key(&cursor));
            if !handled {
                return Some(cursor);
            }
            cursor = standing::next_due(&work.trigger, cursor, &work.time_zone)?;
        }
        None
    }

    fn record_occurrence(&mut self, work: Id, at: Timestamp, started: Option<Id>) {
        let occurrences = self.occurrences.entry(work).or_default();
        match occurrences.entry(at) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(started);
            }
            std::collections::btree_map::Entry::Occupied(mut entry) if started.is_some() => {
                entry.insert(started);
            }
            std::collections::btree_map::Entry::Occupied(_) => {}
        }
    }

    fn occurrence_started(&self, work: Id, run: Id) -> bool {
        self.occurrences
            .get(&work)
            .is_some_and(|occurrences| occurrences.values().any(|started| *started == Some(run)))
    }

    fn prune_occurrences(&mut self, id: Id) {
        if let Some(work) = self.works.get(&id)
            && let Some(next_due) = work.next_due
            && let Some(occurrences) = self.occurrences.get_mut(&id)
        {
            occurrences.retain(|at, _| *at >= next_due);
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

    fn private_owner(&self, chat: Id, acting: Option<Id>) -> Option<Id> {
        if self.groups.contains_key(&chat) {
            None
        } else {
            acting
        }
    }

    fn run_mut(&mut self, run: Id) -> Result<&mut RunWakeup, String> {
        self.runs
            .get_mut(&run)
            .ok_or_else(|| format!("wakeup metadata omitted active run {run}"))
    }

    fn run_mut_for_request(&mut self, run: Id, chat: Id, bot: Id, acting: Id) -> &mut RunWakeup {
        let private_owner = self.private_owner(chat, Some(acting));
        self.runs.entry(run).or_insert_with(|| RunWakeup {
            chat,
            bot,
            acting,
            private_owner,
            origin: RunOrigin::User,
            status: RunStatus::Running,
            started: true,
            standing_work: None,
            standing_scheduled_at: None,
            quiet: false,
            approval: None,
            vault_request: None,
            question: None,
        })
    }

    fn remove_run(&mut self, run: Id) {
        self.runs.remove(&run);
        self.expiries.retain(|_, expiry| expiry.run != run);
    }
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
