//! Bounded Automation scheduling history evicted from Hot [`State`].
//!
//! Live Automations, active Runs, and pending expiries already live in Hot
//! [`State`] (and [`super::OverlayState`] during pre-commit planning). This
//! companion cache holds only the small non-Hot scheduling history that cold
//! open evicts:
//! - `occurrences`: bounded interval-compressed firing and quiet-check
//!   timestamps for active non-done Automations, with explicit capacity
//!   errors instead of silent truncation;
//! - `orphan_quiet`: bounded legacy quiet Runs queued before their Standing
//!   Work appeared, kept only until the Work is added or the Run's Bot/Chat is
//!   cascaded away.

use std::collections::{BTreeSet, HashMap, HashSet};

use neha::id::Id;
use neha::record::{AutomationTrigger, Event, EventData, EventKind};
use neha::time::Timestamp;

use crate::state::schedule as automation;
use crate::state::waits::{ActiveWait, ExpirableWait, WaitSlots};
use crate::state::{AutomationView, ColdAccess, RunStatus, State, StateCollections};

const MAX_OCCURRENCE_INTERVALS: usize = 256;
const MAX_ORPHAN_QUIET_OCCURRENCES: usize = 256;

/// One quiet Automation check Run needed to seed `WakeupState` occurrence
/// logs and orphan-quiet tracking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WakeupQuietRun {
    pub run: Id,
    pub work: Id,
    pub bot: Id,
    pub chat: Id,
    pub scheduled_at: Timestamp,
}

/// One pending Approval or Credential expiry entry hydrated from SQL and
/// maintained incrementally in [`WakeupState`] now that `State::approvals` and
/// `State::vault_requests` are evicted from Hot state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingWaitExpiry {
    pub wait: ExpirableWait,
    pub run: Id,
    pub bot: Id,
    pub chat: Id,
    pub expires_at: Timestamp,
}

/// Bounded projection rows used by [`WakeupState::from_hot_and_projections`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WakeupHydration {
    pub automation_firings: HashMap<Id, Vec<Timestamp>>,
    pub quiet_runs: Vec<WakeupQuietRun>,
    pub pending_expiries: Vec<PendingWaitExpiry>,
    pub denied_waiting_runs: Vec<Id>,
}

/// Non-Hot Automation scheduling history and pending wait expiries paired
/// with Hot [`State`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WakeupState {
    occurrences: HashMap<Id, OccurrenceLog>,
    /// Quiet Runs may be recorded before their Automation in legacy logs.
    /// Keep only the small identity needed to backfill or cascade them.
    orphan_quiet: HashMap<Id, BTreeSet<OrphanQuiet>>,
    /// Pending Approval and Credential waits carrying an unattended `expires_at`.
    pending_expiries: HashMap<ExpirableWait, PendingWaitExpiry>,
    /// Legacy half-state Waiting Runs whose active Approval was denied (`decided == Some(false)`).
    denied_waiting_runs: HashSet<Id>,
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
        trigger: &AutomationTrigger,
        time_zone: &str,
    ) -> Result<(), String> {
        if self.contains(at) {
            return Ok(());
        }
        // A committed occurrence may come from another node's override table
        // and fall between this node's local due instants. Absorbing it into a
        // neighbour across a gap with no local due instant keeps the interval
        // compact without hiding any occurrence this node could visit.
        let predecessor = self.intervals.iter().position(|interval| {
            interval.end < at
                && automation::next_due(trigger, interval.end, time_zone)
                    .is_none_or(|next| next >= at)
        });
        let successor = self.intervals.iter().position(|interval| {
            interval.start > at
                && automation::next_due(trigger, at, time_zone)
                    .is_none_or(|next| next >= interval.start)
        });
        if predecessor.is_none()
            && successor.is_none()
            && self.intervals.len() >= MAX_OCCURRENCE_INTERVALS
        {
            return Err(
                "Automation occurrence metadata exceeds its bounded interval capacity".to_owned(),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct OrphanQuiet {
    run: Id,
    bot: Id,
    chat: Id,
    chat_owner: Option<Id>,
    chat_bot: Option<Id>,
    at: Timestamp,
}

impl WakeupState {
    /// Builds the cache from a fully replayed projection.
    pub fn from_state<C: ColdAccess>(state: &State, cold: &C) -> Result<Self, String> {
        Self::from_state_with_hydration(state, cold, None)
    }

    /// Builds the cache from an entities-hydrated Hot [`State`] and the bounded
    /// projection rows for Automation firings and quiet check Runs.
    pub fn from_hot_and_projections(
        state: &State,
        hydration: &WakeupHydration,
    ) -> Result<Self, String> {
        Self::from_state_with_hydration(
            state,
            &crate::state::ColdStore::complete(),
            Some(hydration),
        )
    }

    fn from_state_with_hydration<C: ColdAccess>(
        state: &State,
        cold: &C,
        hydration: Option<&WakeupHydration>,
    ) -> Result<Self, String> {
        let mut wakeup = Self::default();
        for (id, work) in &state.automation {
            if work.done {
                continue;
            }
            let anchor = effective_next_due(work);
            let mut occurrences = OccurrenceLog::default();
            let mut record_firing = |scheduled_at: Timestamp| -> Result<(), String> {
                let committed_beyond_builtin = automation::workday_occurrence_beyond_builtin(
                    &work.trigger,
                    scheduled_at,
                    &work.time_zone,
                );
                let retain = anchor.is_none_or(|next_due| {
                    scheduled_at >= next_due
                        && (committed_beyond_builtin
                            || occurrence_reachable(
                                &work.trigger,
                                &work.time_zone,
                                next_due,
                                scheduled_at,
                            ))
                });
                if retain {
                    occurrences.insert(scheduled_at, &work.trigger, &work.time_zone)?;
                }
                Ok(())
            };
            if let Some(hydration) = hydration {
                if let Some(history) = hydration.automation_firings.get(id) {
                    for &scheduled_at in history {
                        record_firing(scheduled_at)?;
                    }
                }
            } else if let Some(history) = cold.automation_firing_history(id) {
                for firing in history {
                    record_firing(firing.scheduled_at)?;
                }
            }
            if !occurrences.intervals.is_empty() {
                wakeup.occurrences.insert(*id, occurrences);
            }
        }
        if let Some(hydration) = hydration {
            // Hydrated SQL snapshots already contain every live Automation
            // in `state.automation`. Quiet Runs whose Automation was
            // removed via `AutomationRemoved` cannot wake up again and must
            // be ignored rather than overflowing the legacy `orphan_quiet` cap.
            for quiet in &hydration.quiet_runs {
                if state.automation.contains_key(&quiet.work) {
                    wakeup.record_occurrence(state, quiet.work, quiet.scheduled_at)?;
                }
            }
        } else {
            for run in state.runs.values().chain(cold.terminal_runs()) {
                if run.quiet
                    && let (Some(work), Some(at)) = (run.automation, run.automation_scheduled_at)
                {
                    if state.automation.contains_key(&work) {
                        wakeup.record_occurrence(state, work, at)?;
                    } else {
                        let chat = state.chats.get(&run.chat);
                        wakeup.insert_orphan_quiet(
                            work,
                            OrphanQuiet {
                                run: run.id,
                                bot: run.bot,
                                chat: run.chat,
                                chat_owner: chat.map(|c| c.owner),
                                chat_bot: chat.map(|c| c.bot),
                                at,
                            },
                        )?;
                    }
                }
            }
        }
        if let Some(hydration) = hydration {
            for expiry in &hydration.pending_expiries {
                wakeup.pending_expiries.insert(expiry.wait, *expiry);
            }
            for &run_id in &hydration.denied_waiting_runs {
                if state
                    .runs
                    .get(&run_id)
                    .is_some_and(|run| run.status == RunStatus::Waiting)
                {
                    wakeup.denied_waiting_runs.insert(run_id);
                }
            }
        } else {
            for approval in cold.approvals() {
                if approval.decided.is_none()
                    && !approval.expired
                    && let Some(expires_at) = approval.expires_at
                {
                    let wait = ExpirableWait::Approval(approval.approval);
                    wakeup.pending_expiries.insert(
                        wait,
                        PendingWaitExpiry {
                            wait,
                            run: approval.run,
                            bot: approval.bot,
                            chat: approval.chat,
                            expires_at,
                        },
                    );
                }
            }
            for request in cold.vault_requests() {
                if request.pending()
                    && let Some(expires_at) = request.expires_at
                {
                    let wait = ExpirableWait::Credential(request.request);
                    wakeup.pending_expiries.insert(
                        wait,
                        PendingWaitExpiry {
                            wait,
                            run: request.run,
                            bot: request.bot,
                            chat: request.chat,
                            expires_at,
                        },
                    );
                }
            }
            for run in state.runs.values() {
                if run.status == RunStatus::Waiting
                    && let Some(waiting) = run.approval
                    && cold.latest_approval(run.id).is_some_and(|approval| {
                        approval.approval == waiting && approval.decided == Some(false)
                    })
                {
                    wakeup.denied_waiting_runs.insert(run.id);
                }
            }
        }
        for id in wakeup.occurrences.keys().copied().collect::<Vec<_>>() {
            wakeup.prune_occurrences(state, id);
        }
        Ok(wakeup)
    }

    /// Reports whether `kind` can mutate this cache's `occurrences`,
    /// `orphan_quiet`, `pending_expiries`, or `denied_waiting_runs` maps.
    ///
    /// Callers skip cloning `WakeupState` for batches where no event satisfies
    /// this predicate; [`Self::next_wakeup_at`] still reads live Questions,
    /// Runs, and Automations directly from the post-event `State` /
    /// `OverlayState`.
    #[must_use]
    pub fn affects_event(kind: EventKind) -> bool {
        matches!(
            kind,
            EventKind::SpaceUpdated
                | EventKind::AutomationAdded
                | EventKind::AutomationUpdated
                | EventKind::AutomationRemoved
                | EventKind::AutomationFired
                | EventKind::RunQueued
                | EventKind::RunWaiting
                | EventKind::RunResumed
                | EventKind::RunFinished
                | EventKind::BotDeleted
                | EventKind::BoardDeleted
                | EventKind::UserRemoved
                | EventKind::ApprovalRequested
                | EventKind::ApprovalDecided
                | EventKind::ApprovalExpired
                | EventKind::VaultRequested
                | EventKind::VaultSaved
                | EventKind::VaultRequestGranted
                | EventKind::VaultAnswered
                | EventKind::VaultDeclined
                | EventKind::CredentialExpired
        )
    }

    /// Updates this cache for one already-validated event against the
    /// post-event authoritative `state`.
    ///
    /// This is an incremental cache update, not a transaction: a late capacity
    /// error can leave earlier changes in place. `CommitPlan::build` calls it
    /// only on a cloned cache, so rejection leaves the caller's cache
    /// unchanged. Direct callers must likewise clone or discard on error.
    pub fn apply_event<S: StateCollections, C: ColdAccess>(
        &mut self,
        event: &Event,
        state: &S,
        cold: &C,
    ) -> Result<(), String> {
        if !Self::affects_event(event.kind) {
            return Ok(());
        }
        let data = event
            .kind
            .decode(&event.data)
            .map_err(|error| error.to_string())?;
        match data {
            EventData::SpaceUpdated(_) => {
                for id in self.occurrences.keys().copied().collect::<Vec<_>>() {
                    self.prune_occurrences(state, id);
                }
            }
            EventData::AutomationAdded(data) => {
                if let Some(orphaned) = self.orphan_quiet.remove(&data.work) {
                    for quiet in orphaned {
                        self.record_occurrence(state, data.work, quiet.at)?;
                    }
                }
                let quiet_occurrences = state
                    .runs()
                    .filter(|run| {
                        run.quiet
                            && run.automation == Some(data.work)
                            && run.automation_scheduled_at.is_some()
                    })
                    .map(|run| run.automation_scheduled_at.expect("checked above"))
                    .collect::<Vec<_>>();
                for at in quiet_occurrences {
                    self.record_occurrence(state, data.work, at)?;
                }
                self.prune_occurrences(state, data.work);
            }
            EventData::AutomationUpdated(data) => {
                self.prune_occurrences(state, data.work);
            }
            EventData::AutomationRemoved(data) => {
                // Production creates IDs with `Id::new()` and never reuses
                // them. Full State retains firing history after removal, but
                // keeping unbounded removed history here would defeat this
                // cache's bound.
                self.occurrences.remove(&data.work);
            }
            EventData::AutomationFired(data) => {
                if state.automation_item(&data.work).is_none() {
                    return Err("wakeup Automation firing names existing work".to_owned());
                }
                self.record_occurrence(state, data.work, data.scheduled_at)?;
                self.prune_occurrences(state, data.work);
            }
            EventData::RunQueued(data) => {
                if data.quiet
                    && let (Some(work), Some(at)) = (data.automation, data.automation_scheduled_at)
                {
                    if state.automation_item(&work).is_some() {
                        self.record_occurrence(state, work, at)?;
                    } else {
                        let chat = state.chat(&data.chat);
                        self.insert_orphan_quiet(
                            work,
                            OrphanQuiet {
                                run: data.run,
                                bot: data.bot,
                                chat: data.chat,
                                chat_owner: chat.map(|c| c.owner),
                                chat_bot: chat.map(|c| c.bot),
                                at,
                            },
                        )?;
                    }
                }
            }
            EventData::RunWaiting(_) | EventData::RunResumed(_) => {
                self.prune_denied_waiting_runs(state);
            }
            EventData::RunFinished(data) => {
                if let Some(work_id) = state
                    .resident_run(&data.run)
                    .or_else(|| cold.terminal_run_value(&data.run))
                    .and_then(|run| run.automation)
                {
                    self.prune_occurrences(state, work_id);
                } else {
                    self.occurrences.retain(|work_id, _| {
                        state
                            .automation_item(work_id)
                            .is_some_and(|work| !work.done)
                    });
                }
                self.pending_expiries
                    .retain(|_, entry| entry.run != data.run);
                self.denied_waiting_runs.remove(&data.run);
                self.prune_denied_waiting_runs(state);
            }
            EventData::ApprovalRequested(data) => {
                if let Some(expires_at) = data.expires_at {
                    let wait = ExpirableWait::Approval(data.approval);
                    self.pending_expiries.insert(
                        wait,
                        PendingWaitExpiry {
                            wait,
                            run: data.run,
                            bot: data.bot,
                            chat: data.chat,
                            expires_at,
                        },
                    );
                }
            }
            EventData::ApprovalDecided(data) => {
                self.pending_expiries
                    .remove(&ExpirableWait::Approval(data.approval));
                if !data.allow
                    && state.resident_run(&data.run).is_some_and(|run| {
                        run.status == RunStatus::Waiting && run.approval == Some(data.approval)
                    })
                {
                    self.denied_waiting_runs.insert(data.run);
                } else {
                    self.denied_waiting_runs.remove(&data.run);
                }
            }
            EventData::ApprovalExpired(data) => {
                self.pending_expiries
                    .remove(&ExpirableWait::Approval(data.approval));
            }
            EventData::VaultRequested(data) => {
                if let Some(expires_at) = data.expires_at {
                    let wait = ExpirableWait::Credential(data.request);
                    self.pending_expiries.insert(
                        wait,
                        PendingWaitExpiry {
                            wait,
                            run: data.run,
                            bot: data.bot,
                            chat: data.chat,
                            expires_at,
                        },
                    );
                }
            }
            EventData::VaultSaved(data) => {
                if let Some(request) = data.request {
                    self.pending_expiries
                        .remove(&ExpirableWait::Credential(request));
                }
            }
            EventData::VaultRequestGranted(data) => {
                self.pending_expiries
                    .remove(&ExpirableWait::Credential(data.request));
            }
            EventData::VaultDeclined(data) => {
                self.pending_expiries
                    .remove(&ExpirableWait::Credential(data.request));
            }
            EventData::CredentialExpired(data) => {
                self.pending_expiries
                    .remove(&ExpirableWait::Credential(data.request));
            }
            EventData::VaultAnswered(data) => {
                if let Some(request) = cold
                    .vault_request_by_call(data.run, data.step, &data.call)
                    .map(|request| request.request)
                {
                    self.pending_expiries
                        .remove(&ExpirableWait::Credential(request));
                }
            }
            EventData::BotDeleted(data) => {
                self.occurrences
                    .retain(|work_id, _| state.automation_item(work_id).is_some());
                self.orphan_quiet.retain(|_, entries| {
                    entries
                        .retain(|quiet| quiet.bot != data.bot && quiet.chat_bot != Some(data.bot));
                    !entries.is_empty()
                });
                self.pending_expiries
                    .retain(|_, entry| entry.bot != data.bot);
                self.prune_denied_waiting_runs(state);
            }
            EventData::BoardDeleted(data) => {
                self.pending_expiries
                    .retain(|_, entry| entry.chat != data.board);
                self.prune_denied_waiting_runs(state);
            }
            EventData::UserRemoved(data) => {
                self.orphan_quiet.retain(|_, entries| {
                    entries.retain(|quiet| quiet.chat_owner != Some(data.user));
                    !entries.is_empty()
                });
                self.pending_expiries
                    .retain(|_, entry| state.resident_run(&entry.run).is_some());
                self.prune_denied_waiting_runs(state);
            }
            _ => {}
        }
        Ok(())
    }

    /// Returns the earliest Automation schedule or stale-run deadline.
    ///
    /// Reads live Automations and queued Runs directly from `state` while
    /// consulting this cache's bounded occurrence log instead of scanning
    /// `State::automation_firings`, and omits Approval/Question/Vault expiries.
    pub fn next_automation_wake<S: StateCollections>(
        &self,
        state: &S,
        now: Timestamp,
    ) -> Option<Timestamp> {
        let mut next = state
            .automation()
            .filter(|work| !work.paused && !work.done)
            .filter_map(|work| self.next_unhandled(work))
            .min();
        for run in state.runs() {
            if let Some(stale) = automation::queued_stale_deadline(run)
                && stale > now
            {
                next = Some(next.map_or(stale, |current| current.min(stale)));
            }
        }
        next
    }

    /// Returns the earliest durable wakeup represented by `state` and this cache.
    pub fn next_wakeup_at<S: StateCollections>(
        &self,
        state: &S,
        now: Timestamp,
    ) -> Option<Timestamp> {
        let mut next = self.next_automation_wake(state, now);
        for entry in self.pending_expiries.values() {
            if let Some(run) = state.resident_run(&entry.run)
                && run.status == RunStatus::Waiting
                && entry.wait.matches_active_wait(run.active_wait().as_ref())
            {
                next = Some(next.map_or(entry.expires_at, |current| current.min(entry.expires_at)));
            }
        }
        for question in state.questions() {
            if question.pending()
                && let Some(at) = question.expires_at
                && let Some(run) = state.resident_run(&question.run)
                && run.status == RunStatus::Waiting
                && ExpirableWait::Question(question.question)
                    .matches_active_wait(run.active_wait().as_ref())
            {
                next = Some(next.map_or(at, |current| current.min(at)));
            }
        }
        next
    }

    /// Returns the cold-migration wakeup, including already-overdue queued
    /// Standing Runs.
    ///
    /// Mirrors [`crate::state::schedule::next_wakeup_at_including_overdue`]
    /// using hydrated `WakeupState` instead of evicted `State::automation_firings`,
    /// `State::approvals`, and `State::vault_requests`.
    pub fn next_wakeup_at_including_overdue(
        &self,
        state: &State,
        now: Timestamp,
    ) -> Option<Timestamp> {
        let mut next = self.next_wakeup_at(state, now);
        let mut overdue = false;
        for run in state.runs.values() {
            if let Some(stale) = automation::queued_stale_deadline(run) {
                overdue |= stale <= now;
                next = Some(next.map_or(stale, |current| current.min(stale)));
            }
        }
        if overdue {
            Some(next.map_or(now, |current| current.min(now)))
        } else {
            next
        }
    }

    /// Reports whether `state` + this cache holds Run work an owner must resume
    /// or settle right away, without reading evicted `State::approvals` /
    /// `State::vault_requests`.
    #[must_use]
    pub fn has_unfinished_work(&self, state: &State) -> bool {
        self.has_unfinished_work_with_cold(state, &crate::state::ColdStore::complete())
    }

    /// Reports whether `state` and its cold snapshot hold Run work an owner
    /// must resume or settle right away, including terminal Runs that left
    /// Hot state.
    #[must_use]
    pub fn has_unfinished_work_with_cold<C: ColdAccess>(&self, state: &State, cold: &C) -> bool {
        state
            .runs
            .values()
            .chain(cold.terminal_runs())
            .any(|run| self.run_has_unfinished_work(run))
    }

    /// Reports whether `state` + this cache holds any Run that must block
    /// Space passivation at `now`, without reading evicted `State::approvals` /
    /// `State::vault_requests`.
    #[must_use]
    pub fn has_passivation_blocking_runs(&self, state: &State, now: Timestamp) -> bool {
        self.has_passivation_blocking_runs_with_cold(
            state,
            &crate::state::ColdStore::complete(),
            now,
        )
    }

    /// Reports whether `state` and its cold snapshot hold any Run that must
    /// block Space passivation at `now`.
    #[must_use]
    pub fn has_passivation_blocking_runs_with_cold<C: ColdAccess>(
        &self,
        state: &State,
        cold: &C,
        now: Timestamp,
    ) -> bool {
        state.runs.values().chain(cold.terminal_runs()).any(|run| {
            self.run_has_unfinished_work(run)
                || (run.status == RunStatus::Waiting && self.run_has_due_expiry(state, run, now))
        })
    }

    /// Reports the Run IDs currently sitting in the denied-Approval half-state.
    #[must_use]
    pub fn denied_waiting_runs(&self) -> &std::collections::HashSet<Id> {
        &self.denied_waiting_runs
    }

    fn run_has_unfinished_work(&self, run: &crate::state::RunView) -> bool {
        match run.status {
            RunStatus::Queued | RunStatus::Running => true,
            RunStatus::Waiting => {
                crate::state::waits::startup_screen_resume(run).is_some()
                    || self.denied_waiting_runs.contains(&run.id)
            }
            RunStatus::Succeeded | RunStatus::Failed => run.subagent.is_some() && !run.delivered,
            RunStatus::Cancelled => false,
        }
    }

    fn run_has_due_expiry(
        &self,
        state: &State,
        run: &crate::state::RunView,
        now: Timestamp,
    ) -> bool {
        let Some(active) = run.active_wait() else {
            return false;
        };
        match active {
            ActiveWait::Approval(id) => self
                .pending_expiries
                .get(&ExpirableWait::Approval(id))
                .is_some_and(|entry| entry.run == run.id && entry.expires_at <= now),
            ActiveWait::VaultRequest(id) => self
                .pending_expiries
                .get(&ExpirableWait::Credential(id))
                .is_some_and(|entry| entry.run == run.id && entry.expires_at <= now),
            ActiveWait::Question(id) => ExpirableWait::Question(id)
                .pending_deadline(state)
                .is_some_and(|(at, meta)| meta.run == run.id && at <= now),
            ActiveWait::Screen(_) => false,
        }
    }

    fn prune_denied_waiting_runs<S: StateCollections>(&mut self, state: &S) {
        self.denied_waiting_runs.retain(|run_id| {
            state
                .resident_run(run_id)
                .is_some_and(|run| run.status == RunStatus::Waiting)
        });
    }

    /// Returns the earliest durable wakeup for a Space being handed off.
    ///
    /// A drain checkpoint makes unfinished Run work due now: the old owner is
    /// going away, and the wake scanner is the fallback when the owner's
    /// fire-and-forget wake never arrives. An ordinary checkpoint keeps the
    /// record's own schedule, so passivation does not force a wakeup.
    pub fn next_wakeup_at_for_drain(&self, state: &State, now: Timestamp) -> Option<Timestamp> {
        let next = self.next_wakeup_at(state, now);
        if self.has_unfinished_work(state) {
            Some(next.map_or(now, |at| at.min(now)))
        } else {
            next
        }
    }

    fn next_unhandled(&self, work: &AutomationView) -> Option<Timestamp> {
        let mut cursor = work.next_due?;
        for _ in 0..200_000 {
            let handled = self
                .occurrences
                .get(&work.work)
                .is_some_and(|occurrences| occurrences.contains(cursor));
            if !handled {
                return Some(cursor);
            }
            cursor = automation::next_due(&work.trigger, cursor, &work.time_zone)?;
        }
        None
    }

    fn record_occurrence<S: StateCollections>(
        &mut self,
        state: &S,
        work_id: Id,
        at: Timestamp,
    ) -> Result<(), String> {
        let Some(work) = state.automation_item(&work_id) else {
            return Ok(());
        };
        let Some(next_due) = effective_next_due(work) else {
            // With no due instant (done, or paused recurring/watch) full State
            // cannot consult this work's occurrences; a later resume computes a
            // due strictly after recorded manual events.
            return Ok(());
        };
        if at < next_due {
            return Ok(());
        }
        if !automation::workday_occurrence_beyond_builtin(&work.trigger, at, &work.time_zone)
            && !occurrence_reachable(&work.trigger, &work.time_zone, next_due, at)
        {
            // Manual Run now timestamps need not land on the schedule grid.
            // Full State retains them, but next_unhandled can never visit them.
            return Ok(());
        }
        let occurrences = self.occurrences.entry(work_id).or_default();
        occurrences.insert(at, &work.trigger, &work.time_zone)?;
        self.prune_occurrences(state, work_id);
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

    fn prune_occurrences<S: StateCollections>(&mut self, state: &S, id: Id) {
        let Some(work) = state.automation_item(&id) else {
            self.occurrences.remove(&id);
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

    /// Returns the number of retained occurrence intervals for one Automation.
    #[cfg(any(test, feature = "test-support"))]
    pub fn occurrence_count(&self, work: Id) -> usize {
        self.occurrences
            .get(&work)
            .map_or(0, |occurrences| occurrences.intervals.len())
    }

    /// Returns the number of quiet occurrences waiting for their Work.
    #[cfg(any(test, feature = "test-support"))]
    pub fn orphan_quiet_count(&self) -> usize {
        self.orphan_quiet.values().map(BTreeSet::len).sum()
    }
}

/// Reports whether one Run holds work an owner must resume or settle right away.
fn run_has_unfinished_work(state: &State, run: &crate::state::RunView) -> bool {
    match run.status {
        crate::state::RunStatus::Queued | crate::state::RunStatus::Running => true,
        crate::state::RunStatus::Waiting => {
            crate::state::waits::startup_screen_resume(run).is_some()
                || crate::state::waits::classify_resume(state, run).is_some()
        }
        crate::state::RunStatus::Succeeded | crate::state::RunStatus::Failed => {
            run.subagent.is_some() && !run.delivered
        }
        crate::state::RunStatus::Cancelled => false,
    }
}

/// Reports whether `state` holds Run work a new owner must resume right away.
///
/// Queued and Running Runs, screen or already-decided waits (`Denied`,
/// `Resumable`, `Recovering`) that settle at startup, and finished
/// non-cancelled Subagent Runs whose result no main Run read yet all need an
/// owner active immediately. Ordinary pending human waits (Approvals,
/// Questions, Credentials, and unanswered Takeovers) wait for a person and
/// already publish any unattended `expires_at` via
/// [`WakeupState::next_wakeup_at`].
#[must_use]
pub fn has_unfinished_work(state: &State) -> bool {
    has_unfinished_work_with_cold(state, &crate::state::ColdStore::complete())
}

/// Reports whether `state` and its cold snapshot hold Run work a new owner
/// must resume right away, including terminal Runs that left Hot state.
#[must_use]
pub fn has_unfinished_work_with_cold<C: ColdAccess>(state: &State, cold: &C) -> bool {
    state
        .runs
        .values()
        .chain(cold.terminal_runs())
        .any(|run| run_has_unfinished_work(state, run))
}

/// Reports whether `state` holds any Run that must block Space passivation at
/// `now`.
///
/// A Run blocks passivation iff it is:
/// 1. `Queued` or `Running`;
/// 2. `Waiting` with immediate resume work (`classify_resume` or
///    `startup_screen_resume`) or a pending wait whose `expires_at <= now`;
/// 3. `Succeeded` or `Failed` as an undelivered Subagent.
#[must_use]
pub fn has_passivation_blocking_runs(state: &State, now: Timestamp) -> bool {
    has_passivation_blocking_runs_with_cold(state, &crate::state::ColdStore::complete(), now)
}

/// Reports whether `state` and its cold snapshot hold any Run that must block
/// Space passivation at `now`.
#[must_use]
pub fn has_passivation_blocking_runs_with_cold<C: ColdAccess>(
    state: &State,
    cold: &C,
    now: Timestamp,
) -> bool {
    state.runs.values().chain(cold.terminal_runs()).any(|run| {
        run_has_unfinished_work_with_cold(state, cold, run)
            || (run.status == crate::state::RunStatus::Waiting
                && crate::state::waits::run_has_due_expiry_with_cold(state, cold, run, now))
    })
}

fn run_has_unfinished_work_with_cold<C: ColdAccess>(
    state: &State,
    cold: &C,
    run: &crate::state::RunView,
) -> bool {
    match run.status {
        crate::state::RunStatus::Queued | crate::state::RunStatus::Running => true,
        crate::state::RunStatus::Waiting => {
            crate::state::waits::startup_screen_resume(run).is_some()
                || crate::state::waits::classify_resume_with_cold(state, cold, run).is_some()
        }
        crate::state::RunStatus::Succeeded | crate::state::RunStatus::Failed => {
            run.subagent.is_some() && !run.delivered
        }
        crate::state::RunStatus::Cancelled => false,
    }
}

/// Returns the anchor instant for occurrence reachability checks.
///
/// Active works anchor at `work.next_due`. A one-time work whose firing cleared
/// `next_due = None` (or that was paused before completion) still anchors at
/// its scheduled `at` instant until `work.done` becomes true, so a later resume
/// or Space unpause before `at` cannot re-fire the handled occurrence.
pub(crate) fn effective_next_due(work: &AutomationView) -> Option<Timestamp> {
    if work.done {
        return None;
    }
    work.next_due.or(match &work.trigger {
        AutomationTrigger::Schedule(schedule) => schedule.at,
        AutomationTrigger::Watch(_) => None,
        AutomationTrigger::Webhook(_) => None,
    })
}

fn occurrence_reachable(
    trigger: &AutomationTrigger,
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
        let Some(next) = automation::next_due(trigger, cursor, time_zone) else {
            return false;
        };
        cursor = next;
    }
    false
}

/// Whether an append can change the durable wakeup deadline.
pub fn event_affects_wakeup(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::AutomationAdded
            | EventKind::AutomationUpdated
            | EventKind::AutomationRemoved
            | EventKind::AutomationFired
            | EventKind::AutomationFingerprint
            | EventKind::AutomationAutoPaused
            | EventKind::AutomationStopped
            | EventKind::BotDeleted
            | EventKind::BoardDeleted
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
            | EventKind::VaultRequestGranted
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use neha::record::{Author, AutomationOutcome, AutomationSkipReason, Event, EventKind};

    use super::{
        Id, Timestamp, WakeupState, has_passivation_blocking_runs,
        has_passivation_blocking_runs_with_cold, has_unfinished_work,
    };
    use crate::state::tests::{a_user, bot_chat, event};
    use crate::state::{ColdAccess as _, ReplayState, RunStatus, State};

    fn at(text: &str) -> Timestamp {
        text.parse().expect("a test instant")
    }

    fn workday_work(
        work: Id,
        owner: Id,
        bot: Id,
        chat: Id,
        time: &str,
        created_at: Timestamp,
        seq: i64,
    ) -> Event {
        let mut created = event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            json!({
                "work": work,
                "bot": bot,
                "conversation": chat,
                "creator": owner,
                "name": "Workday morning",
                "trigger": {
                    "kind": "schedule",
                    "workdays": {"calendar": "CN", "time": time}
                },
                "prompt": "Prepare the lesson plan.",
                "time_zone": "Asia/Shanghai",
            }),
            seq,
        );
        created.version = 2;
        created.at = created_at;
        created.acting = Some(owner);
        created
    }

    fn throttled_firing(work: Id, owner: Id, bot: Id, scheduled_at: Timestamp, seq: i64) -> Event {
        let mut fired = event(
            EventKind::AutomationFired,
            Author::Bot(bot),
            json!({
                "work": work,
                "scheduled_at": scheduled_at,
                "outcome": AutomationOutcome::Skipped {
                    reason: AutomationSkipReason::Throttled,
                    detail: None,
                },
            }),
            seq,
        );
        fired.at = scheduled_at;
        fired.acting = Some(owner);
        fired
    }

    fn workday_state() -> (ReplayState, Id, Id, Id) {
        let mut state = State::default();
        let owner = Id::new();
        a_user(&mut state, owner, 0);
        let bot = Id::new();
        let chat = Id::new();
        bot_chat(&mut state, owner, bot, chat, Id::new());
        (
            ReplayState::from_snapshot(state, crate::state::ColdSnapshot::default()),
            owner,
            bot,
            chat,
        )
    }

    #[test]
    fn a_workdays_wakeup_skips_the_spring_festival_break_and_compresses_occurrences() {
        let (mut state, owner, bot, chat) = workday_state();
        let work = Id::new();
        let added = workday_work(
            work,
            owner,
            bot,
            chat,
            "07:30",
            at("2026-02-13T00:00:00Z"),
            4,
        );
        state.apply(&added).unwrap();
        let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();

        // 2026-02-13 08:00 in Asia/Shanghai: the next workday local 07:30 is
        // the adjusted Saturday 2026-02-14.
        let first = at("2026-02-13T23:30:00Z");
        assert_eq!(state.automation[&work].next_due, Some(first));
        assert_eq!(
            wakeup.next_wakeup_at(state.hot(), at("2026-02-13T00:00:00Z")),
            Some(first)
        );

        // A throttled firing leaves the due instant in place and records the
        // handled occurrence. 2026-02-15..23 are holidays, so the next
        // unhandled occurrence jumps over the whole break to Tuesday 02-24.
        let fired = throttled_firing(work, owner, bot, first, 5);
        state.apply(&fired).unwrap();
        wakeup
            .apply_event(&fired, state.hot(), state.cold())
            .unwrap();
        let after_holiday = at("2026-02-23T23:30:00Z");
        assert_eq!(state.automation[&work].next_due, Some(first));
        assert_eq!(wakeup.occurrence_count(work), 1);
        assert_eq!(
            wakeup.next_wakeup_at(state.hot(), first),
            Some(after_holiday)
        );
        assert_eq!(
            crate::state::schedule::next_wakeup_at_with_cold(state.hot(), state.cold(), first),
            Some(after_holiday)
        );
        // No wakeup falls inside the holiday break.
        assert_eq!(
            wakeup.next_wakeup_at(state.hot(), at("2026-02-20T00:00:00Z")),
            Some(after_holiday)
        );

        // Handling 02-24 extends the compressed interval; 02-25 is the next
        // unhandled occurrence and both projections agree.
        let fired = throttled_firing(work, owner, bot, after_holiday, 6);
        state.apply(&fired).unwrap();
        wakeup
            .apply_event(&fired, state.hot(), state.cold())
            .unwrap();
        let next_day = at("2026-02-24T23:30:00Z");
        assert_eq!(state.automation[&work].next_due, Some(first));
        assert_eq!(wakeup.occurrence_count(work), 1);
        assert_eq!(
            wakeup.next_wakeup_at(state.hot(), after_holiday),
            Some(next_day)
        );
        assert_eq!(
            crate::state::schedule::next_wakeup_at_with_cold(
                state.hot(),
                state.cold(),
                after_holiday
            ),
            Some(next_day)
        );
    }

    #[test]
    fn a_workdays_wakeup_uses_the_national_day_holiday_and_adjusted_saturday() {
        let (mut state, owner, bot, chat) = workday_state();
        let work = Id::new();
        let added = workday_work(
            work,
            owner,
            bot,
            chat,
            "07:30",
            at("2026-09-30T02:00:00Z"),
            4,
        );
        state.apply(&added).unwrap();
        let mut wakeup = WakeupState::from_state(state.hot(), state.cold()).unwrap();

        // 2026-10-01..07 are holidays; Thursday 2026-10-08 is the next workday.
        let thursday = at("2026-10-07T23:30:00Z");
        assert_eq!(state.automation[&work].next_due, Some(thursday));
        assert_eq!(
            wakeup.next_wakeup_at(state.hot(), at("2026-10-01T00:00:00Z")),
            Some(thursday)
        );
        let fired = throttled_firing(work, owner, bot, thursday, 5);
        state.apply(&fired).unwrap();
        wakeup
            .apply_event(&fired, state.hot(), state.cold())
            .unwrap();
        let friday = at("2026-10-08T23:30:00Z");
        assert_eq!(wakeup.next_wakeup_at(state.hot(), thursday), Some(friday));
        assert_eq!(
            crate::state::schedule::next_wakeup_at_with_cold(state.hot(), state.cold(), thursday),
            Some(friday)
        );

        // Saturday 2026-10-10 is an adjusted workday, followed by Monday
        // 2026-10-12 after the ordinary Sunday.
        let fired = throttled_firing(work, owner, bot, friday, 6);
        state.apply(&fired).unwrap();
        wakeup
            .apply_event(&fired, state.hot(), state.cold())
            .unwrap();
        let saturday = at("2026-10-09T23:30:00Z");
        assert_eq!(wakeup.next_wakeup_at(state.hot(), friday), Some(saturday));
        assert_eq!(
            crate::state::schedule::next_wakeup_at_with_cold(state.hot(), state.cold(), friday),
            Some(saturday)
        );
        let fired = throttled_firing(work, owner, bot, saturday, 7);
        state.apply(&fired).unwrap();
        wakeup
            .apply_event(&fired, state.hot(), state.cold())
            .unwrap();
        let monday = at("2026-10-11T23:30:00Z");
        assert_eq!(wakeup.next_wakeup_at(state.hot(), saturday), Some(monday));
        assert_eq!(
            crate::state::schedule::next_wakeup_at_with_cold(state.hot(), state.cold(), saturday),
            Some(monday)
        );
        // Consecutive workdays compress into one handled interval.
        assert_eq!(wakeup.occurrence_count(work), 1);
    }

    #[test]
    fn committed_2028_workday_firings_replay_identically_with_or_without_the_override_table() {
        use crate::state::schedule::with_workday_overrides;
        use neha::workday_calendar::CalendarOverrides;

        let overrides = CalendarOverrides::parse(
            r#"{"CN": {"2028": {"workdays": ["2028-01-08", "2028-01-15"]}}}"#,
        )
        .expect("a valid 2028 override with adjusted Saturdays");
        let (state, work) = with_workday_overrides(overrides.clone(), || {
            let (mut state, owner, bot, chat) = workday_state();
            let work = Id::new();
            let added = workday_work(
                work,
                owner,
                bot,
                chat,
                "07:30",
                at("2027-12-30T00:00:00Z"),
                4,
            );
            state.apply(&added).unwrap();
            assert_eq!(
                state.automation[&work].next_due,
                Some(at("2027-12-30T23:30:00Z"))
            );
            // Throttled skips preserve the earliest unhandled 2027-12-31
            // occurrence. 2028-01-08 and 2028-01-15 are adjusted Saturdays
            // that only a node with the override table considers workdays.
            for (seq, scheduled_at) in [
                (5, at("2027-12-30T23:30:00Z")),
                (6, at("2028-01-07T23:30:00Z")),
                (7, at("2028-01-14T23:30:00Z")),
            ] {
                let fired = throttled_firing(work, owner, bot, scheduled_at, seq);
                state.apply(&fired).unwrap();
            }
            (state, work)
        });

        let node_a = with_workday_overrides(overrides, || {
            WakeupState::from_state(state.hot(), state.cold()).expect("the override node replays")
        });
        let node_b = with_workday_overrides(CalendarOverrides::default(), || {
            WakeupState::from_state(state.hot(), state.cold())
                .expect("the node without the override replays")
        });
        assert_eq!(
            node_a, node_b,
            "committed 2028+ firings replay identically across calendar configurations"
        );
        assert_eq!(node_b.occurrence_count(work), 3);
        assert!(node_b.occurrences[&work].contains(at("2028-01-07T23:30:00Z")));
        assert!(node_b.occurrences[&work].contains(at("2028-01-14T23:30:00Z")));
        let now = at("2028-01-16T00:00:00Z");
        assert_eq!(
            node_a.next_wakeup_at(state.hot(), now),
            node_b.next_wakeup_at(state.hot(), now)
        );
    }

    #[test]
    fn an_incremental_2028_workday_firing_is_recorded_without_the_override_table() {
        use crate::state::schedule::with_workday_overrides;
        use neha::workday_calendar::CalendarOverrides;

        let overrides = CalendarOverrides::parse(
            r#"{"CN": {"2028": {"workdays": ["2028-01-08", "2028-01-15"]}}}"#,
        )
        .expect("a valid 2028 override with adjusted Saturdays");
        let (mut state, work, owner, bot) = with_workday_overrides(overrides, || {
            let (mut state, owner, bot, chat) = workday_state();
            let work = Id::new();
            let added = workday_work(
                work,
                owner,
                bot,
                chat,
                "07:30",
                at("2027-12-30T00:00:00Z"),
                4,
            );
            state.apply(&added).unwrap();
            (state, work, owner, bot)
        });

        // 2028-01-08 07:30 Asia/Shanghai is an adjusted Saturday workday on
        // the override node but a Saturday fallback on this node.
        let fired = throttled_firing(work, owner, bot, at("2028-01-07T23:30:00Z"), 5);
        let mut wakeup = with_workday_overrides(CalendarOverrides::default(), || {
            WakeupState::from_state(state.hot(), state.cold()).unwrap()
        });
        state.apply(&fired).unwrap();
        with_workday_overrides(CalendarOverrides::default(), || {
            wakeup
                .apply_event(&fired, state.hot(), state.cold())
                .unwrap();
        });
        assert_eq!(wakeup.occurrence_count(work), 1);
        assert!(wakeup.occurrences[&work].contains(at("2028-01-07T23:30:00Z")));
        let rebuilt = with_workday_overrides(CalendarOverrides::default(), || {
            WakeupState::from_state(state.hot(), state.cold()).unwrap()
        });
        assert_eq!(wakeup, rebuilt);
    }

    fn run_view(
        id: Id,
        status: RunStatus,
        subagent: Option<Id>,
        delivered: bool,
    ) -> crate::state::RunView {
        let mut view: crate::state::RunView = serde_json::from_value(json!({
            "id": id,
            "chat": Id::new(),
            "bot": Id::new(),
            "acting": Id::new(),
            "command": Id::new(),
            "message": Id::new(),
            "seq": "1",
            "status": status,
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
        }))
        .unwrap();
        view.subagent = subagent;
        view.delivered = delivered;
        view
    }

    #[test]
    fn a_drain_checkpoint_makes_an_unfinished_run_due_now() {
        let mut state = State::default();
        let run = Id::new();
        state
            .runs
            .insert(run, run_view(run, RunStatus::Running, None, false));
        let wakeup = WakeupState::default();
        let now = Timestamp::now();

        assert!(
            has_unfinished_work(&state),
            "a Running Run is work a new owner resumes"
        );
        assert_eq!(
            wakeup.next_wakeup_at(&state, now),
            None,
            "an ordinary checkpoint keeps the record's own schedule"
        );
        assert_eq!(
            wakeup.next_wakeup_at_for_drain(&state, now),
            Some(now),
            "a handoff wakes the new owner at once"
        );
    }

    #[test]
    fn a_drain_checkpoint_makes_an_undelivered_subagent_due_now() {
        let mut state = State::default();
        let run = Id::new();
        state.runs.insert(
            run,
            run_view(run, RunStatus::Succeeded, Some(Id::new()), false),
        );
        let wakeup = WakeupState::default();
        let now = Timestamp::now();

        assert!(has_unfinished_work(&state));
        assert_eq!(wakeup.next_wakeup_at(&state, now), None);
        assert_eq!(wakeup.next_wakeup_at_for_drain(&state, now), Some(now));
    }

    #[test]
    fn a_drain_checkpoint_ignores_finished_work_with_no_reader() {
        let mut state = State::default();
        let run = Id::new();
        state.runs.insert(
            run,
            run_view(run, RunStatus::Succeeded, Some(Id::new()), true),
        );
        let wakeup = WakeupState::default();
        let now = Timestamp::now();

        assert!(!has_unfinished_work(&state));
        assert_eq!(wakeup.next_wakeup_at_for_drain(&state, now), None);
    }

    #[test]
    fn a_drain_checkpoint_ignores_ordinary_human_waits_and_cancelled_subagents() {
        let now = Timestamp::now();
        let wakeup = WakeupState::default();

        // Ordinary human Approval/Question/Credential wait: must not force a
        // due-now wake (unattended waits publish `expires_at` via `next_wakeup_at`).
        let mut state = State::default();
        let run = Id::new();
        let mut waiting = run_view(run, RunStatus::Waiting, None, false);
        waiting.question = Some(Id::new());
        state.runs.insert(run, waiting);
        assert!(!has_unfinished_work(&state));
        assert_eq!(wakeup.next_wakeup_at_for_drain(&state, now), None);

        // Cancelled Subagents do not trigger a parent delivery Run.
        let mut cancelled_state = State::default();
        let child = Id::new();
        cancelled_state.runs.insert(
            child,
            run_view(child, RunStatus::Cancelled, Some(Id::new()), false),
        );
        assert!(!has_unfinished_work(&cancelled_state));
        assert_eq!(wakeup.next_wakeup_at_for_drain(&cancelled_state, now), None);
    }

    #[test]
    fn a_drain_checkpoint_wakes_for_startup_screen_resumes_and_denied_approvals() {
        let now = Timestamp::now();
        let wakeup = WakeupState::default();

        // A screen Control wait ends on Space restart and must resume immediately.
        let mut screen_state = State::default();
        let run = Id::new();
        let mut screen_wait = run_view(run, RunStatus::Waiting, None, false);
        screen_wait.waiting = Some(crate::state::RunWaitView {
            request: Some(Id::new()),
            reason: neha::record::RunWaitReason::Control,
            text: None,
            answer: None,
            computer: None,
        });
        screen_state.runs.insert(run, screen_wait);
        assert!(has_unfinished_work(&screen_state));
        assert_eq!(
            wakeup.next_wakeup_at_for_drain(&screen_state, now),
            Some(now)
        );

        // A denied-Approval half-state (`status == Waiting`, latest approval denied)
        // needs the new Owner to finish failing the Run.
        let mut denied_state = ReplayState::default();
        let denied_run = Id::new();
        let approval_id = Id::new();
        let mut denied = run_view(denied_run, RunStatus::Waiting, None, false);
        denied.approval = Some(approval_id);
        denied_state.runs.insert(denied_run, denied);
        denied_state
            .cold_mut()
            .push_approval(crate::state::ApprovalView {
                approval: approval_id,
                run: denied_run,
                chat: Id::new(),
                thread: None,
                subagent_title: None,
                bot: Id::new(),
                acting: Id::new(),
                computer: Id::new(),
                transfer_from: None,
                app: None,
                action: Id::new(),
                step: 1,
                index: 0,
                call: "call-1".to_owned(),
                tool: "run_shell".to_owned(),
                arguments: json!({}),
                summary: "Run command".to_owned(),
                reason: neha::record::ApprovalReason::Rule,
                ambiguous: false,
                rule: None,
                lasting_scope: None,
                lasting_scope_display: None,
                server: None,
                skill: None,
                script: None,
                script_sha256: None,
                grant_folder: None,
                read_grant_folder: None,
                cwd: None,
                path_style: None,
                ssh_settings: None,
                transfer_from_settings: None,
                ssh_host_key_fingerprint: None,
                mcp_url_plan: None,
                cautions: Vec::new(),
                decided: Some(false),
                expires_at: None,
                review_reason: None,
                review_context: None,
                review_unavailable: false,
                review_failed: false,
                http_fill_origin: None,
                outgoing_draft: None,
                decided_outgoing_draft: None,
                expired: false,
                handoff: false,
                seq: neha::seq::Seq::ZERO,
            });
        let denied_wakeup =
            WakeupState::from_state(denied_state.hot(), denied_state.cold()).unwrap();
        assert!(denied_wakeup.has_unfinished_work(denied_state.hot()));
        assert_eq!(
            denied_wakeup.next_wakeup_at_for_drain(&denied_state, now),
            Some(now)
        );
    }

    #[test]
    fn passivation_blocking_runs_distinguishes_human_waits_from_due_or_resumable_work() {
        let now = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let future = Timestamp::from_microseconds(now.as_microseconds() + 60_000_000).unwrap();
        let past = Timestamp::from_microseconds(now.as_microseconds() - 1_000_000).unwrap();

        let make_approval =
            |approval: Id, run: Id, expires_at: Option<Timestamp>| crate::state::ApprovalView {
                approval,
                run,
                chat: Id::new(),
                thread: None,
                subagent_title: None,
                bot: Id::new(),
                acting: Id::new(),
                computer: Id::new(),
                transfer_from: None,
                app: None,
                action: Id::new(),
                step: 1,
                index: 0,
                call: "call-1".to_owned(),
                tool: "run_shell".to_owned(),
                arguments: json!({}),
                summary: "Run command".to_owned(),
                reason: neha::record::ApprovalReason::Rule,
                ambiguous: false,
                rule: None,
                lasting_scope: None,
                lasting_scope_display: None,
                server: None,
                skill: None,
                script: None,
                script_sha256: None,
                grant_folder: None,
                read_grant_folder: None,
                cwd: None,
                path_style: None,
                ssh_settings: None,
                transfer_from_settings: None,
                ssh_host_key_fingerprint: None,
                mcp_url_plan: None,
                cautions: Vec::new(),
                decided: None,
                expires_at,
                review_reason: None,
                review_context: None,
                review_unavailable: false,
                review_failed: false,
                http_fill_origin: None,
                outgoing_draft: None,
                decided_outgoing_draft: None,
                expired: false,
                handoff: false,
                seq: neha::seq::Seq::ZERO,
            };

        // 1. Queued and Running always block passivation.
        for status in [RunStatus::Queued, RunStatus::Running] {
            let mut state = State::default();
            let run = Id::new();
            state.runs.insert(run, run_view(run, status, None, false));
            assert!(
                has_passivation_blocking_runs(&state, now),
                "{status:?} must block passivation"
            );
        }

        // 2. Attended Approval/Question/Credential waits (no expires_at) allow passivation.
        {
            let mut state = ReplayState::default();
            let run = Id::new();
            let approval = Id::new();
            let mut view = run_view(run, RunStatus::Waiting, None, false);
            view.approval = Some(approval);
            state.runs.insert(run, view);
            state
                .cold_mut()
                .push_approval(make_approval(approval, run, None));
            assert!(!has_passivation_blocking_runs_with_cold(
                &state,
                state.cold(),
                now
            ));
        }

        // 3. Future unattended waits allow passivation; due (expires_at <= now) waits block it.
        for expires_at in [Some(future), Some(now), Some(past)] {
            let expected_block = expires_at.is_some_and(|at| at <= now);

            // Approval
            let mut state = ReplayState::default();
            let run = Id::new();
            let approval = Id::new();
            let mut view = run_view(run, RunStatus::Waiting, None, false);
            view.approval = Some(approval);
            state.runs.insert(run, view);
            state
                .cold_mut()
                .push_approval(make_approval(approval, run, expires_at));
            assert_eq!(
                has_passivation_blocking_runs_with_cold(&state, state.cold(), now),
                expected_block,
                "approval expires_at={expires_at:?}"
            );

            // Question
            let mut q_state = State::default();
            let q_run = Id::new();
            let q_id = Id::new();
            let mut q_view = run_view(q_run, RunStatus::Waiting, None, false);
            q_view.question = Some(q_id);
            q_state.runs.insert(q_run, q_view);
            q_state.questions.insert(
                q_id,
                crate::state::QuestionView {
                    question: q_id,
                    message: Id::new(),
                    run: q_run,
                    chat: Id::new(),
                    bot: Id::new(),
                    acting: Id::new(),
                    step: 1,
                    index: 0,
                    call: "ask-1".to_owned(),
                    input: neha::record::QuestionInput {
                        text: "Proceed?".to_owned(),
                        options: None,
                        multi: None,
                        fields: None,
                        detail: None,
                    },
                    decision: None,
                    answer: None,
                    expired: false,
                    closed: false,
                    expires_at,
                    seq: neha::seq::Seq::ZERO,
                },
            );
            assert_eq!(
                has_passivation_blocking_runs(&q_state, now),
                expected_block,
                "question expires_at={expires_at:?}"
            );

            // Credential (VaultRequest)
            let mut v_state = ReplayState::default();
            let v_run = Id::new();
            let v_id = Id::new();
            let mut v_view = run_view(v_run, RunStatus::Waiting, None, false);
            v_view.vault_request = Some(v_id);
            v_state.runs.insert(v_run, v_view);
            v_state.cold_mut().insert_vault_request(
                v_id,
                crate::state::VaultRequestView {
                    request: v_id,
                    run: v_run,
                    chat: Id::new(),
                    bot: Id::new(),
                    acting: Id::new(),
                    step: 1,
                    index: 0,
                    call: "vault-1".to_owned(),
                    kind: neha::vault::VaultKind::Secret,
                    name: "API_KEY".to_owned(),
                    label: "API Key".to_owned(),
                    purpose: "Need API key".to_owned(),
                    replace: None,
                    template: None,
                    schema: None,
                    defaults: None,
                    ephemeral_only: false,
                    granted_entry: None,
                    granted_persistent: false,
                    saved: false,
                    declined: false,
                    expired: false,
                    answered: false,
                    expires_at,
                    seq: neha::seq::Seq::ZERO,
                },
            );
            assert_eq!(
                has_passivation_blocking_runs_with_cold(&v_state, v_state.cold(), now),
                expected_block,
                "vault_request expires_at={expires_at:?}"
            );
        }

        // 4. Screen Control and declined Takeover(NotNow) block; unanswered/accepted Takeover allow.
        for (reason, answer, expected_block) in [
            (neha::record::RunWaitReason::Control, None, true),
            (
                neha::record::RunWaitReason::ControlRequest,
                Some(neha::record::ControlAnswer::NotNow),
                true,
            ),
            (neha::record::RunWaitReason::ControlRequest, None, false),
            (
                neha::record::RunWaitReason::ControlRequest,
                Some(neha::record::ControlAnswer::TakeControl),
                false,
            ),
        ] {
            let mut state = State::default();
            let run = Id::new();
            let mut view = run_view(run, RunStatus::Waiting, None, false);
            view.waiting = Some(crate::state::RunWaitView {
                request: Some(Id::new()),
                reason,
                text: None,
                answer,
                computer: None,
            });
            state.runs.insert(run, view);
            assert_eq!(
                has_passivation_blocking_runs(&state, now),
                expected_block,
                "screen wait reason={reason:?} answer={answer:?}"
            );
        }

        // 5. Undelivered Succeeded/Failed Subagent blocks; delivered or Cancelled Subagent allows.
        for (status, delivered, expected_block) in [
            (RunStatus::Succeeded, false, true),
            (RunStatus::Failed, false, true),
            (RunStatus::Succeeded, true, false),
            (RunStatus::Cancelled, false, false),
        ] {
            let mut state = State::default();
            let run = Id::new();
            state
                .runs
                .insert(run, run_view(run, status, Some(Id::new()), delivered));
            assert_eq!(
                has_passivation_blocking_runs(&state, now),
                expected_block,
                "subagent status={status:?} delivered={delivered}"
            );
        }
    }

    #[test]
    fn from_hot_and_projections_ignores_orphaned_quiet_runs_and_reports_overdue_wakeup() {
        use std::collections::HashMap;

        use neha::record::RunOrigin;

        use super::{WakeupHydration, WakeupQuietRun};

        let mut state = State::default();
        let deleted_work = Id::new();
        let scheduled = Timestamp::from_microseconds(10_000_000).unwrap();
        // `queued_stale_deadline` floors at `scheduled + 1 day` (`86_400s`).
        let stale_deadline = Timestamp::from_microseconds(86_410_000_000).unwrap();
        let now = Timestamp::from_microseconds(90_000_000_000).unwrap();
        let bot = Id::new();
        let chat = Id::new();
        let queued_run = Id::new();
        let mut run = run_view(queued_run, RunStatus::Queued, None, false);
        run.origin = RunOrigin::Automation;
        run.automation = Some(Id::new());
        run.automation_interval = Some(300);
        run.automation_scheduled_at = Some(scheduled);
        state.runs.insert(queued_run, run);

        // Feed > MAX_ORPHAN_QUIET_OCCURRENCES (256) orphaned quiet runs for a
        // deleted Automation so reverting the orphan-skip fix deterministically
        // fails with capacity overflow.
        let quiet_runs = (0..300_i64)
            .map(|idx| WakeupQuietRun {
                run: Id::new(),
                work: deleted_work,
                bot,
                chat,
                scheduled_at: Timestamp::from_microseconds(
                    scheduled.as_microseconds() + idx * 300_000_000,
                )
                .unwrap(),
            })
            .collect();
        let hydration = WakeupHydration {
            automation_firings: HashMap::new(),
            quiet_runs,
            pending_expiries: Vec::new(),
            denied_waiting_runs: Vec::new(),
        };
        let wakeup = WakeupState::from_hot_and_projections(&state, &hydration)
            .expect("orphaned quiet runs for removed Automation must not fail hydration");
        assert_eq!(wakeup.orphan_quiet_count(), 0);
        assert_eq!(wakeup.next_wakeup_at(&state, now), None);
        assert_eq!(
            wakeup.next_wakeup_at_including_overdue(&state, now),
            Some(stale_deadline)
        );
    }
}
