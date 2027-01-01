use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
#[cfg(feature = "test-support")]
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::Duration;

use neha::id::Id;
use neha::record::RunOrigin;
use neha::seq::Seq;
use tokio::sync::{Notify, broadcast, watch};
use tokio::task::JoinHandle;
use tracing::Instrument as _;

use crate::error::BotError;
use crate::ports::{BotLinksPort, PlaneHolder};
use crate::run::is_restart_recovered_unknown;
use crate::run::lifecycle::{
    StartRunOutcome, fail_denied_run, fail_queued_run, resume_pending_with_billing, start_run,
};
use neha::diagnostics::scrub_error;
use neha_record::state::{RunStatus, RunView};
use neha_record::store::read::{LaneRunQuery, LaneRuns, PendingDeliveryQuery};

use super::*;

pub(super) struct Pump {
    /// Wakes the pump when the record may hold a run for its lane.
    pub(super) wake: Arc<Notify>,
    /// Whether a wake arrived for the currently installed worker and has not
    /// yet been observed by that worker's lane read.
    pub(super) wake_pending: bool,
    /// The Run this pump is executing, if any.
    ///
    /// A send reads it under the Bot's gate. Only one Run executes per
    /// `(bot, chat)` Main lane at a time, so the marker is the unique steer
    /// target for that Conversation; a Run whose approval was allowed while
    /// another Run works is `Running` without holding it.
    pub(super) active_run: Option<Id>,
    pub(super) worker: Option<(u64, JoinHandle<()>)>,
}

impl Pump {
    pub(super) fn new() -> Self {
        Self {
            wake: Arc::new(Notify::new()),
            wake_pending: false,
            active_run: None,
            worker: None,
        }
    }
}

/// Outcome of checking whether an idle Subagent lane may retire.
pub(super) enum SubagentRetire {
    /// The lane removed its entry (or was replaced) and the worker must exit.
    Retired,
    /// The lane still has active/queued work it cannot start now and may park.
    Park,
    /// A wake arrived concurrently; continue the inner loop immediately.
    Continue,
}

impl RunQueue {
    fn next_worker_id(&self) -> u64 {
        self.next_worker_id.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn clear_wake_pending(&self, bot: Id, lane: Lane, worker_id: u64) {
        match lane {
            Lane::Main(chat, thread) => {
                if let Ok(mut bots) = self.bots.lock()
                    && let Some(pump) = bots.get_mut(&(bot, chat, thread))
                    && pump.worker.as_ref().is_some_and(|(id, _)| *id == worker_id)
                {
                    pump.wake_pending = false;
                }
            }
            Lane::Subagent(subagent) => {
                if let Ok(mut subagents) = self.subagents.lock()
                    && let Some(pump) = subagents.get_mut(&(bot, subagent))
                    && pump.worker.as_ref().is_some_and(|(id, _)| *id == worker_id)
                {
                    pump.wake_pending = false;
                }
            }
        }
    }

    fn has_wake_pending(&self, bot: Id, lane: Lane, worker_id: u64) -> bool {
        match lane {
            Lane::Main(chat, thread) => self.bots.lock().ok().is_some_and(|bots| {
                bots.get(&(bot, chat, thread)).is_some_and(|pump| {
                    pump.wake_pending
                        && pump.worker.as_ref().is_some_and(|(id, _)| *id == worker_id)
                })
            }),
            Lane::Subagent(subagent) => self.subagents.lock().ok().is_some_and(|subagents| {
                subagents.get(&(bot, subagent)).is_some_and(|pump| {
                    pump.wake_pending
                        && pump.worker.as_ref().is_some_and(|(id, _)| *id == worker_id)
                })
            }),
        }
    }

    /// Starts the Pod drain: no new Run, Step, Model attempt, or Action starts.
    ///
    /// Unlike [`Self::stop`], a drain does not abort a pump or abandon the Run
    /// it works: the current Model attempt or Action finishes, and the Run
    /// stays `Running` in the record for its new owner to resume. A pump that
    /// was waiting for the next queued Run stops at its next check.
    pub fn begin_drain(&self) {
        let _gate = self.drain_gate.lock().expect("drain gate");
        self.draining.store(true, Ordering::SeqCst);
        let _ = self.drain.send_replace(true);
    }

    /// Returns whether the Pod began draining.
    pub fn draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }

    /// Takes one Run execution slot unless the Pod is draining.
    ///
    /// The caller holds the returned guard until the Run's pump work ends;
    /// [`Self::wait_for_drain`] waits for the last guard to drop. The drain
    /// gate makes the check and the count change atomic with
    /// [`Self::begin_drain`], so no execution begins after a drain returns.
    pub(super) fn begin_work(&self) -> Option<DrainWork<'_>> {
        let _gate = self.drain_gate.lock().expect("drain gate");
        if self.draining.load(Ordering::SeqCst) {
            return None;
        }
        *self.active_work.lock().expect("drain accounting") += 1;
        Some(DrainWork { runs: self })
    }

    /// Subscribes to the Space stop signal.
    ///
    /// A lazy Computer wait ends when the Space stops, so it must observe the
    /// same transition every pump observes.
    pub fn stop_changes(&self) -> watch::Receiver<bool> {
        self.stop.subscribe()
    }

    /// Subscribes to the Pod drain signal.
    pub fn drain_changes(&self) -> watch::Receiver<bool> {
        self.drain.subscribe()
    }

    /// Ends one Run execution and wakes a drain waiter when it was the last.
    pub(super) fn end_work(&self) {
        let last = {
            let mut active = self.active_work.lock().expect("drain accounting");
            *active -= 1;
            *active == 0
        };
        if last {
            self.drain_idle.notify_waiters();
        }
    }

    /// Waits until every Run pump reached a safe point, or the budget expires.
    ///
    /// Returns `true` when no Run execution is in flight: every active pump
    /// either returned or parked, and the record is ready to hand off.
    /// Returns `false` when `budget` elapsed; the caller then falls back to
    /// [`Self::shutdown`], which aborts what is left. Call
    /// [`Self::begin_drain`] first, or a pump may still take new work.
    pub async fn wait_for_drain(&self, budget: Duration) -> bool {
        use neha::clock::ClockExt as _;
        self.clock
            .timeout(budget, async {
                loop {
                    if *self.active_work.lock().expect("drain accounting") == 0 {
                        return;
                    }
                    let idle = self.drain_idle.notified();
                    tokio::pin!(idle);
                    idle.as_mut().enable();
                    if *self.active_work.lock().expect("drain accounting") == 0 {
                        return;
                    }
                    idle.as_mut().await;
                }
            })
            .await
            .is_ok()
            || *self.active_work.lock().expect("drain accounting") == 0
    }

    /// Reclaims a deleted Bot's main pumps, any Subagent pumps, delivery
    /// coordinator, and first-use claims so deleted Bots leave no idle Tokio
    /// tasks or map rows.
    pub async fn retire_bot(&self, bot: Id) {
        let workers: Vec<JoinHandle<()>> = {
            let mut bots = self.bots.lock().expect("run queue lock");
            let mut workers = Vec::new();
            let bot_keys: Vec<(Id, Id, Option<Id>)> =
                bots.keys().copied().filter(|(b, _, _)| *b == bot).collect();
            for key in bot_keys {
                if let Some(pump) = bots.remove(&key)
                    && let Some((_, worker)) = pump.worker
                {
                    workers.push(worker);
                }
            }
            let mut subagents = self.subagents.lock().expect("subagent queue lock");
            let keys: Vec<(Id, Id)> = subagents
                .keys()
                .copied()
                .filter(|(b, _)| *b == bot)
                .collect();
            for key in keys {
                if let Some(pump) = subagents.remove(&key)
                    && let Some((_, worker)) = pump.worker
                {
                    workers.push(worker);
                }
            }
            let mut deliveries = self.deliveries.lock().expect("delivery coordinator lock");
            if let Some(coordinator) = deliveries.remove(&bot)
                && let Some(worker) = coordinator.worker
            {
                workers.push(worker);
            }
            workers
        };
        self.parked_wake_attempts
            .lock()
            .expect("parked wake attempts lock")
            .remove(&bot);
        let released: Vec<watch::Sender<u64>> = {
            let mut claims = self.first_use.lock().expect("first-use lock");
            let keys: Vec<FirstUseKey> = claims
                .keys()
                .copied()
                .filter(|(b, _, _)| *b == bot)
                .collect();
            keys.into_iter()
                .filter_map(|key| claims.remove(&key).map(|(_, _, sender)| sender))
                .collect()
        };
        for sender in released {
            let _ = sender.send_replace(0);
        }
        for worker in workers {
            worker.abort();
            let _ = worker.await;
        }
        self.retire_bot_dispatch(bot);
    }

    /// Waits until this Bot may take the next place in its queue.
    ///
    /// The caller holds the guard while it computes the place, records the
    /// run, and wakes the pump, so two commands never read the same place.
    ///
    /// Global lock order: this Bot admit lock comes before the command plane's
    /// computer-assignment lock.
    pub async fn admit(&self, bot: Id) -> neha_record::locks::OwnedLockGuard<()> {
        #[cfg(feature = "test-support")]
        let waiting = AdmitWaiter::new(bot);
        let admit = self.admits.lock(neha_record::locks::Rank::Admit, bot).await;
        #[cfg(feature = "test-support")]
        drop(waiting);

        admit
    }

    /// Returns this Bot's gate over its runs' lives.
    ///
    /// Every writer of a run's events holds the gate while it reads the run's
    /// status and records its events: the run's own loop, a stop, a start, and
    /// a run's end. The record therefore never holds an event a run wrote after
    /// it ended, and a stop is never overwritten by the step it interrupted.
    pub async fn gate(&self, bot: Id) -> neha_record::locks::OwnedLockGuard<()> {
        #[cfg(feature = "test-support")]
        let waiting = GateWaiter::new(bot);
        let gate = self.gates.lock(neha_record::locks::Rank::Gate, bot).await;
        #[cfg(feature = "test-support")]
        drop(waiting);

        gate
    }

    /// Returns the Run this Bot's pump is executing in `(chat, thread)`, when one is.
    ///
    /// The caller holds the Bot's gate for the answer to be the one a steer
    /// decision and a finish guard agree on. A marker left by a finished task
    /// is not activity, matching [`Self::has_active_run`].
    #[must_use]
    pub fn active_run(&self, bot: Id, chat: Id, thread: Option<Id>) -> Option<Id> {
        self.bots
            .lock()
            .expect("run queue lock")
            .get(&(bot, chat, thread))
            .filter(|pump| {
                pump.worker
                    .as_ref()
                    .is_some_and(|(_, worker)| !worker.is_finished())
            })
            .and_then(|pump| pump.active_run)
    }

    /// Returns the Run this Bot's pump is actively executing in `(chat, thread)`,
    /// also matching a Group `Automation` Run that started on `(bot, chat, None)`
    /// and backfilled its `run.thread_id` to `Some(thread)` mid-run.
    ///
    /// Lock order: caller holds `state`, this acquires `bots`.
    #[must_use]
    pub fn active_run_for_thread(
        &self,
        state: &neha_record::state::State,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
    ) -> Option<Id> {
        if let Some(run) = self.active_run(bot, chat, thread) {
            return Some(run);
        }
        if thread.is_some()
            && let Some(run) = self.active_run(bot, chat, None)
            && state
                .runs
                .get(&run)
                .is_some_and(|view| view.thread_id == thread)
        {
            return Some(run);
        }
        None
    }

    /// Returns whether one Main lane still has an open Run, either actively
    /// executing on a pump or projected as `Running` / `Waiting` in `state`.
    ///
    /// Lock order: caller holds `state`, this acquires `bots`.
    pub(crate) fn main_lane_busy(
        &self,
        state: &neha_record::state::State,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
    ) -> bool {
        self.active_run_for_thread(state, bot, chat, thread)
            .is_some()
            || state.runs.values().any(|run| {
                run.bot == bot
                    && run.chat == chat
                    && run.thread_id == thread
                    && run.subagent.is_none()
                    && matches!(run.status, RunStatus::Running | RunStatus::Waiting)
            })
    }

    /// Returns any executing Main-lane Run for `bot` across its Conversation
    /// and Thread lanes, for tests that only hold a Bot ID.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn any_active_main_run_for_test(&self, bot: Id) -> Option<Id> {
        self.bots
            .lock()
            .expect("run queue lock")
            .iter()
            .filter(|((b, _, _), pump)| {
                *b == bot
                    && pump
                        .worker
                        .as_ref()
                        .is_some_and(|(_, worker)| !worker.is_finished())
            })
            .find_map(|(_, pump)| pump.active_run)
    }

    /// Returns how many Main-lane Runs `bot` is actively executing across all
    /// Conversations and Threads right now, optionally excluding one Run ID.
    ///
    /// Waiting Runs and Subagent Runs are never counted here.
    #[must_use]
    pub fn executing_main_count(&self, bot: Id, exclude: Option<Id>) -> usize {
        self.bots
            .lock()
            .expect("run queue lock")
            .iter()
            .filter(|((b, _, _), pump)| {
                *b == bot
                    && pump.active_run.is_some_and(|id| Some(id) != exclude)
                    && pump
                        .worker
                        .as_ref()
                        .is_some_and(|(_, worker)| !worker.is_finished())
            })
            .count()
    }

    /// Returns whether this exact run still has a live pump task. A marker left
    /// by a finished task is not activity.
    pub fn has_active_run(&self, run: Id) -> bool {
        let live = |pump: &Pump| {
            pump.active_run == Some(run)
                && pump
                    .worker
                    .as_ref()
                    .is_some_and(|(_, worker)| !worker.is_finished())
        };
        self.bots.lock().expect("run queue lock").values().any(live)
            || self
                .subagents
                .lock()
                .expect("subagent queue lock")
                .values()
                .any(live)
    }

    /// Marks one Run as the Bot's executing Run.
    ///
    /// The caller holds the Bot's gate: a send that reads the marker and
    /// records a steer holds the same gate, so the marker it saw is the one
    /// the pump set.
    pub fn set_active(&self, bot: Id, lane: Lane, run: Id) {
        match lane {
            Lane::Main(chat, thread) => {
                let mut bots = self.bots.lock().expect("run queue lock");
                bots.entry((bot, chat, thread))
                    .or_insert_with(Pump::new)
                    .active_run = Some(run);
            }
            Lane::Subagent(subagent) => {
                if let Some(pump) = self
                    .subagents
                    .lock()
                    .expect("subagent queue lock")
                    .get_mut(&(bot, subagent))
                {
                    pump.active_run = Some(run);
                }
            }
        }
    }

    /// Marks one Run as the lane's executing Run and returns the guard that
    /// clears the marker when the pump leaves it.
    pub(super) fn set_active_guarded(&self, bot: Id, lane: Lane, run: Id) -> ActiveRunGuard<'_> {
        self.set_active(bot, lane, run);
        ActiveRunGuard {
            runs: self,
            bot,
            lane,
            run,
            settle_dispatch: !lane.is_main(),
        }
    }

    /// Marks a starting Run's lane active before `RunStarted` commits.
    ///
    /// Dispatch settlement stays unarmed until [`ActiveRunGuard::arm_subagent_settle`]
    /// is called after `RunStarted` commits so a failed or aborted start falls
    /// back to `UnstartedSubagentDispatch` instead of prematurely settling the
    /// queued Run.
    pub(crate) fn set_active_run_guarded(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        run: Id,
        subagent: Option<Id>,
    ) -> ActiveRunGuard<'_> {
        let lane = Lane::for_run(chat, thread, subagent);
        self.set_active(bot, lane, run);
        ActiveRunGuard {
            runs: self,
            bot,
            lane,
            run,
            settle_dispatch: false,
        }
    }

    /// Returns the raw active-Run marker of one `(bot, chat, thread)` main pump, for
    /// tests that must tell a cleared marker from a hidden finished worker.
    #[cfg(any(test, feature = "test-support"))]
    pub fn active_run_marker_for_test(&self, bot: Id, chat: Id, thread: Option<Id>) -> Option<Id> {
        self.bots
            .lock()
            .expect("run queue lock")
            .get(&(bot, chat, thread))
            .and_then(|pump| pump.active_run)
    }

    /// Makes the next lane read of one Bot fail, for retry tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_lane_runs_for_test(&self, bot: Id, count: usize) {
        let mut failures = LANE_RUNS_FAILURES.lock().expect("lane failure lock");
        failures.get_or_insert_with(HashMap::new).insert(bot, count);
    }

    /// Makes the next pump of one Bot panic after it starts a Run, for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn panic_after_start_for_test(&self, bot: Id) {
        let mut flags = PANIC_AFTER_START.lock().expect("pump panic flag lock");
        flags.get_or_insert_with(HashMap::new).insert(bot, 1);
    }

    /// Starts one Subagent lane for a test without a full command.
    #[cfg(any(test, feature = "test-support"))]
    pub fn enqueue_subagent_for_test(&self, deps: &RunDeps, bot: Id, subagent: Id) {
        self.enqueue_subagent_deps(deps, bot, subagent);
    }

    /// Returns how many Subagent lanes the queue holds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn subagent_lanes_for_test(&self) -> usize {
        self.subagents.lock().expect("subagent queue lock").len()
    }

    /// Returns how many Main Bot lanes the queue holds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn bot_lanes_for_test(&self) -> usize {
        self.bots.lock().expect("run queue lock").len()
    }

    /// Clears the Bot's executing Run when it is the one named.
    ///
    /// A later Run that already set the marker is left alone: the named Run
    /// ended or went to wait, and the marker now describes the next one.
    pub fn clear_active(&self, bot: Id, lane: Lane, run: Id) {
        match lane {
            Lane::Main(chat, thread) => {
                let mut bots = self.bots.lock().expect("run queue lock");
                if let Some(pump) = bots.get_mut(&(bot, chat, thread))
                    && pump.active_run == Some(run)
                {
                    pump.active_run = None;
                }
            }
            Lane::Subagent(subagent) => {
                if let Some(pump) = self
                    .subagents
                    .lock()
                    .expect("subagent queue lock")
                    .get_mut(&(bot, subagent))
                    && pump.active_run == Some(run)
                {
                    pump.active_run = None;
                }
            }
        }
    }

    /// Clears the marker of a Run whatever lane it was in.
    pub fn clear_active_run(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        run: Id,
        subagent: Option<Id>,
    ) {
        self.clear_active(bot, Lane::for_run(chat, thread, subagent), run);
    }

    /// Marks a Run's lane active, choosing the lane from its Conversation, Thread, and Subagent.
    pub fn set_active_run(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        run: Id,
        subagent: Option<Id>,
    ) {
        self.set_active(bot, Lane::for_run(chat, thread, subagent), run);
    }

    /// Retires a Main `(bot, chat, thread)` lane that has drained, removing its
    /// pump and Task so idle Conversations and Threads do not leak pumps.
    async fn retire_main_lane(
        &self,
        deps: &RunDeps,
        (bot, chat, thread): MainLaneKey,
        worker_id: u64,
        wake: &Arc<Notify>,
        lane: &LaneRuns,
    ) -> SubagentRetire {
        let hot_has_work = deps.plane.state.read().ok().is_some_and(|state| {
            let queued_live = lane.queued.is_some_and(|id| {
                state.runs.get(&id).is_some_and(|run| {
                    run.bot == bot
                        && run.chat == chat
                        && run.thread_id == thread
                        && run.subagent.is_none()
                        && run.status == RunStatus::Queued
                })
            });
            let any_active = state.runs.values().any(|run| {
                run.bot == bot
                    && run.chat == chat
                    && run.thread_id == thread
                    && run.subagent.is_none()
                    && run.status.is_active()
            });
            queued_live || any_active
        });
        if hot_has_work {
            return SubagentRetire::Park;
        }
        {
            let mut bots = self.bots.lock().expect("run queue lock");
            let Some(pump) = bots.get(&(bot, chat, thread)) else {
                return SubagentRetire::Retired;
            };
            if !Arc::ptr_eq(&pump.wake, wake)
                || !pump.worker.as_ref().is_none_or(|(id, _)| *id == worker_id)
            {
                return SubagentRetire::Retired;
            }
            if pump.wake_pending {
                return SubagentRetire::Continue;
            }
            bots.remove(&(bot, chat, thread));
        }
        let read = deps
            .plane
            .store
            .reader()
            .lane_runs(LaneRunQuery {
                bot,
                chat: Some(chat),
                thread,
                subagent: None,
            })
            .await;
        match read {
            Ok(lane) if lane.queued.is_none() => SubagentRetire::Retired,
            _ => {
                self.wake_main(deps, bot, chat, thread);
                SubagentRetire::Retired
            }
        }
    }

    /// Retires a Subagent lane that has drained, removing its pump and Task.
    ///
    /// The lane's pass read the projection before it decided there was no
    /// work. A Run may still be recorded between that read and this removal;
    /// the pump is removed first and the projection is read again, and work
    /// that appeared starts a fresh pump instead of losing the wake that only
    /// this lane could consume. Returns whether the lane is gone.
    async fn retire_subagent_lane(
        &self,
        deps: &RunDeps,
        bot: Id,
        subagent: Id,
        worker_id: u64,
        wake: &Arc<Notify>,
        lane: &LaneRuns,
    ) -> SubagentRetire {
        let hot_has_work = deps.plane.state.read().ok().is_some_and(|state| {
            let queued_live = lane.queued.is_some_and(|id| {
                state.runs.get(&id).is_some_and(|run| {
                    run.bot == bot
                        && run.subagent == Some(subagent)
                        && run.status == RunStatus::Queued
                })
            });
            let active_live = lane.active_run.is_some_and(|id| {
                state.runs.get(&id).is_some_and(|run| {
                    run.bot == bot
                        && run.subagent == Some(subagent)
                        && run.status.is_active()
                        && run.status != RunStatus::Queued
                })
            });
            queued_live || active_live
        });
        if hot_has_work {
            return SubagentRetire::Park;
        }
        {
            let mut subagents = self.subagents.lock().expect("subagent queue lock");
            let Some(pump) = subagents.get(&(bot, subagent)) else {
                return SubagentRetire::Retired;
            };
            if !Arc::ptr_eq(&pump.wake, wake)
                || !pump.worker.as_ref().is_none_or(|(id, _)| *id == worker_id)
            {
                return SubagentRetire::Retired;
            }
            if pump.wake_pending {
                return SubagentRetire::Continue;
            }
            subagents.remove(&(bot, subagent));
        }
        let read = deps
            .plane
            .store
            .reader()
            .lane_runs(LaneRunQuery {
                bot,
                chat: None,
                thread: None,
                subagent: Some(subagent),
            })
            .await;
        match read {
            Ok(lane) if lane.queued.is_none() && lane.active_run.is_none() => {
                SubagentRetire::Retired
            }
            _ => {
                // Work appeared after this pass read the lane, or the read
                // failed. Start the lane again so the Run keeps a pump; a
                // shutdown refuses the start and leaves the record for the
                // next Space start.
                self.enqueue_subagent_deps(deps, bot, subagent);
                SubagentRetire::Retired
            }
        }
    }

    /// Returns whether a Bot's admit lock is held, for lock-order tests.
    #[cfg(feature = "test-support")]
    pub fn admit_held_for_test(&self, bot: Id) -> bool {
        self.admits.is_held(bot)
    }

    /// Wakes all active Main `(bot, chat, thread)` lanes, Subagent lanes, and
    /// the per-Bot delivery reconciliation coordinator.
    ///
    /// The record already holds the run, so a lost wake-up, or a pump that
    /// ended after a store failure, is healed by the next wake or start.
    pub fn enqueue_deps(&self, deps: &RunDeps, bot: Id) {
        let mut lanes: Vec<(Id, Option<Id>)> = {
            let Ok(state) = deps.plane.state.read() else {
                return;
            };
            if !Self::bot_has_live_state(&state, bot) {
                return;
            }
            state
                .runs
                .values()
                .filter(|run| run.bot == bot && run.subagent.is_none() && run.status.is_active())
                .map(|run| (run.chat, run.thread_id))
                .collect()
        };
        {
            let bots = self.bots.lock().expect("run queue lock");
            for (b, chat, thread) in bots.keys().copied() {
                if b == bot {
                    lanes.push((chat, thread));
                }
            }
        }
        lanes.sort_unstable();
        lanes.dedup();
        for (chat, thread) in lanes {
            self.wake_main(deps, bot, chat, thread);
        }
        self.wake_mains_from_projection(deps, bot, None, false);
        self.reconcile_deliveries_for_bot(deps, bot);
        self.wake_subagents_from_projection(deps, bot, None, false);
    }

    /// Returns whether `bot` still exists or still holds an active Run.
    pub(super) fn bot_has_live_state(state: &neha_record::state::State, bot: Id) -> bool {
        state.bots.contains_key(&bot)
            || state
                .runs
                .values()
                .any(|run| run.bot == bot && run.status.is_active())
    }

    /// Holds the cancellation channel of one in-flight Run until the guard
    /// drops.
    ///
    /// The pump and the Run's execution each hold one guard; the channel is
    /// removed when the last one drops, so a later Run of the same Bot never
    /// inherits a stale cancellation.
    pub fn hold_cancel(&self, run: Id) -> (CancelHold<'_>, RunCancel) {
        let mut cancels = self.cancels.lock().expect("run cancel lock");
        let entry = cancels.entry(run).or_insert_with(|| {
            let (sender, _) = watch::channel(false);
            CancelEntry { sender, holders: 0 }
        });
        entry.holders += 1;
        let cancel = RunCancel {
            state: entry.sender.subscribe(),
        };
        (CancelHold { runs: self, run }, cancel)
    }

    /// Signals the cancellation channel of one in-flight Run, when one is held.
    ///
    /// A Run with no held channel is between executions: its stop command
    /// already recorded the terminal end, so its next start sees the record and
    /// never runs.
    pub fn cancel_run(&self, run: Id) {
        {
            let cancels = self.cancels.lock().expect("run cancel lock");
            if let Some(entry) = cancels.get(&run) {
                entry.sender.send_replace(true);
            }
        }
        self.forget_recovery_jitter(run);
    }

    pub(super) fn release_cancel(&self, run: Id) {
        let mut cancels = self.cancels.lock().expect("run cancel lock");
        let Some(entry) = cancels.get_mut(&run) else {
            return;
        };
        entry.holders = entry.holders.saturating_sub(1);
        if entry.holders == 0 {
            cancels.remove(&run);
        }
    }

    /// Makes the next executions of one Bot fail after they start, for tests
    /// of the pump's terminal-error path.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_execution_after_start_for_test(&self, bot: Id, count: usize) {
        let mut flags = FAIL_EXECUTION_AFTER_START
            .lock()
            .expect("pump failure flag lock");
        flags.get_or_insert_with(HashMap::new).insert(bot, count);
    }

    /// Wakes one `(bot, chat, thread)` Main pump, starting it when not running.
    pub fn wake_main(&self, deps: &RunDeps, bot: Id, chat: Id, thread: Option<Id>) {
        if !deps
            .plane
            .state
            .read()
            .is_ok_and(|state| Self::bot_has_live_state(&state, bot))
        {
            return;
        }
        {
            let mut bots = self.bots.lock().expect("run queue lock");
            // A shutdown that began before this call must not see a new pump.
            if *self.stop.borrow() || deps.is_closed() || self.draining() {
                return;
            }
            let pump = bots.entry((bot, chat, thread)).or_insert_with(Pump::new);
            if pump
                .worker
                .as_ref()
                .is_some_and(|(_, handle)| handle.is_finished())
            {
                pump.worker = None;
            }
            if pump.worker.is_none() {
                let wake = Arc::clone(&pump.wake);
                let stop = self.stop.subscribe();
                let worker_id = self.next_worker_id();
                pump.wake_pending = false;
                pump.worker = Some((
                    worker_id,
                    tokio::spawn(work(
                        deps.clone(),
                        bot,
                        Lane::Main(chat, thread),
                        worker_id,
                        wake,
                        stop,
                    )),
                ));
            } else {
                pump.wake_pending = true;
            }
            pump.wake.notify_one();
        }
    }

    /// Wakes the other Main `(bot, chat, thread)` lanes that hold queued or
    /// resumable work, after a Main Run releases a per-Bot concurrency slot.
    pub fn wake_queued_mains(&self, deps: &RunDeps, bot: Id, except: Option<(Id, Option<Id>)>) {
        // Strict global FIFO fairness: each lane is ordered by the `seq` of
        // its earliest executable Run (queued or parked resumable), so a lane
        // with a smaller UUID cannot jump ahead of an older queued lane. Only
        // as many lanes as there are free per-Bot concurrency slots wake; the
        // remaining lanes wake when the next slot frees. Runs that cannot
        // start now (an offline Local Automation, a ProcessEvent deferred
        // behind a Waiting ProcessEvent) never consume a wake slot, and
        // confirmed startable queued lanes take precedence over parked
        // resumable Running lanes whose readiness needs SQL wait rows.
        //
        // A fresh wake pass starts a new cascade cycle, so a parked lane that
        // could not resume earlier is retried when a slot frees or an event
        // arrives.
        self.parked_wake_attempts
            .lock()
            .expect("parked wake attempts lock")
            .remove(&bot);
        let (wake_lanes, limit) = self.collect_hot_main_wake_lanes(deps, bot, except);
        let available_slots = limit.saturating_sub(self.executing_main_count(bot, None));
        let selected = selected_main_wake_lanes(wake_lanes, available_slots);
        self.record_main_wake_attempts(bot, &selected);
        for (chat, thread) in selected {
            self.wake_main(deps, bot, chat, thread);
        }
        self.wake_mains_from_projection(deps, bot, except, true);
    }

    /// Collects the hot-state Main wake lanes for `bot` and stamps parked
    /// resumable Runs as active, along with the Bot's Main concurrency limit.
    fn collect_hot_main_wake_lanes(
        &self,
        deps: &RunDeps,
        bot: Id,
        except: Option<MainWakeLane>,
    ) -> (MainWakeLanes, usize) {
        let (mut wake_lanes, limit) = deps
            .plane
            .state
            .read()
            .ok()
            .map(|state| {
                let candidates = state
                    .runs
                    .values()
                    .map(|run| (run.id, (run.chat, run.thread_id)));
                let lanes = collect_main_wake_lanes(
                    &state,
                    deps.plane.links.as_ref(),
                    bot,
                    except,
                    candidates,
                    &|run| self.has_active_run(run),
                );
                let limit = deps
                    .plane
                    .automation
                    .effective_limits(&state)
                    .max_concurrent_runs_per_bot as usize;
                (lanes, limit)
            })
            .unwrap_or_default();
        let parked_running = std::mem::take(&mut wake_lanes.parked_runs);
        if !parked_running.is_empty()
            && let Ok(mut state) = deps.plane.state.write()
        {
            let now = deps.plane.expiry.clock().now();
            for run in parked_running {
                if state
                    .runs
                    .get(&run)
                    .is_some_and(|view| view.status == RunStatus::Running)
                {
                    state.run_activity.insert(run, now);
                }
            }
        }
        (wake_lanes, limit)
    }

    /// Records the Main lanes woken in this cycle so a cascade cannot retry
    /// them.
    pub(super) fn record_main_wake_attempts(&self, bot: Id, lanes: &[MainWakeLane]) {
        if lanes.is_empty() {
            return;
        }
        let mut attempts = self
            .parked_wake_attempts
            .lock()
            .expect("parked wake attempts lock");
        attempts
            .entry(bot)
            .or_default()
            .extend(lanes.iter().copied());
    }

    /// Wakes the next parked Main lane(s) after `current` parked without
    /// resuming, excluding every lane already attempted in this wake cycle.
    fn cascade_parked_main_wake(&self, deps: &RunDeps, bot: Id, current: MainWakeLane) {
        if *self.stop.borrow() || deps.is_closed() || self.draining() {
            return;
        }
        // A full Bot has no wake slot to offer; skip the state scan and the
        // parked-Run activity stamping instead of recording an empty attempt.
        if main_wake_slots(
            self.main_wake_limit(deps),
            self.executing_main_count(bot, None),
        )
        .is_none()
        {
            return;
        }
        let (wake_lanes, limit) = self.collect_hot_main_wake_lanes(deps, bot, Some(current));
        let Some(available_slots) = main_wake_slots(limit, self.executing_main_count(bot, None))
        else {
            return;
        };
        let selected = {
            let mut attempts = self
                .parked_wake_attempts
                .lock()
                .expect("parked wake attempts lock");
            let attempted = attempts.entry(bot).or_default();
            attempted.insert(current);
            let selected = cascade_main_wake_lanes(wake_lanes, available_slots, attempted);
            attempted.extend(selected.iter().copied());
            selected
        };
        for (chat, thread) in selected {
            self.wake_main(deps, bot, chat, thread);
        }
    }

    /// The Bot's effective Main concurrency limit, read from Hot state.
    fn main_wake_limit(&self, deps: &RunDeps) -> usize {
        deps.plane
            .state
            .read()
            .ok()
            .map(|state| {
                deps.plane
                    .automation
                    .effective_limits(&state)
                    .max_concurrent_runs_per_bot as usize
            })
            .unwrap_or(0)
    }

    /// Wakes active Main `(bot, chat, thread)` lanes using the partial active-Bot
    /// index so cold/evicted queued Runs are never stranded.
    fn wake_mains_from_projection(
        &self,
        deps: &RunDeps,
        bot: Id,
        except: Option<(Id, Option<Id>)>,
        queued_only: bool,
    ) {
        let mut tasks = self.wake_tasks.lock().expect("wake tasks lock");
        tasks.retain(|handle| !handle.is_finished());
        if *self.stop.borrow() || deps.is_closed() || self.draining() {
            return;
        }
        let deps = deps.clone();
        tasks.push(tokio::spawn(async move {
            if *deps.plane.runs.stop.borrow() || deps.is_closed() {
                return;
            }
            let candidates = match deps.plane.store.reader().active_main_runs(bot).await {
                Ok(rows) => rows,
                Err(error) => {
                    if *deps.plane.runs.stop.borrow() || deps.is_closed() {
                        return;
                    }
                    deps.plane.host.store_error("active_main_runs");
                    tracing::warn!(
                        target: "neha::store",
                        event = "store.fail",
                        operation = "active_main_runs",
                        bot_id = %bot,
                        error_message = scrub_error(&error.to_string()).as_str(),
                        "cannot read active Main lanes"
                    );
                    return;
                }
            };
            if *deps.plane.runs.stop.borrow() || deps.is_closed() || candidates.is_empty() {
                return;
            }
            let (wake_lanes, limit) = {
                let Ok(state) = deps.plane.state.read() else {
                    return;
                };
                let lanes = collect_main_wake_lanes(
                    &state,
                    deps.plane.links.as_ref(),
                    bot,
                    except,
                    candidates
                        .into_iter()
                        .map(|entry| (entry.run, (entry.chat, entry.thread))),
                    &|run| deps.plane.runs.has_active_run(run),
                );
                let limit = deps
                    .plane
                    .automation
                    .effective_limits(&state)
                    .max_concurrent_runs_per_bot as usize;
                (lanes, limit)
            };
            let selected = if queued_only {
                let available =
                    limit.saturating_sub(deps.plane.runs.executing_main_count(bot, None));
                selected_main_wake_lanes(wake_lanes, available)
            } else {
                selected_main_wake_lanes(wake_lanes, usize::MAX)
            };
            for (chat, thread) in selected {
                deps.plane.runs.wake_main(&deps, bot, chat, thread);
            }
        }));
    }

    /// Wakes the Subagent lanes that hold queued work, optionally excepting
    /// the lane that just released a concurrency slot.
    pub fn wake_queued_subagents(&self, deps: &RunDeps, bot: Id, except: Option<Id>) {
        self.wake_subagents_from_projection(deps, bot, except, true);
    }

    /// Wakes active Subagent lanes of `bot` using the partial Subagent index,
    /// without scanning every Hot Run.
    ///
    /// A short background task queries `runs_active_subagent` and verifies
    /// each candidate against Hot so only lanes matching `queued_only` are
    /// started or woken.
    fn wake_subagents_from_projection(
        &self,
        deps: &RunDeps,
        bot: Id,
        except: Option<Id>,
        queued_only: bool,
    ) {
        let mut tasks = self.wake_tasks.lock().expect("wake tasks lock");
        tasks.retain(|handle| !handle.is_finished());
        if *self.stop.borrow() || deps.is_closed() || self.draining() {
            return;
        }
        let deps = deps.clone();
        tasks.push(tokio::spawn(async move {
            if *deps.plane.runs.stop.borrow() || deps.is_closed() {
                return;
            }
            let candidates = match deps.plane.store.reader().active_subagent_runs(bot).await {
                Ok(rows) => rows,
                Err(error) => {
                    if *deps.plane.runs.stop.borrow() || deps.is_closed() {
                        return;
                    }
                    deps.plane.host.store_error("active_subagent_runs");
                    tracing::warn!(
                        target: "neha::store",
                        event = "store.fail",
                        operation = "active_subagent_runs",
                        bot_id = %bot,
                        error_message = scrub_error(&error.to_string()).as_str(),
                        "cannot read active Subagent lanes"
                    );
                    return;
                }
            };
            if *deps.plane.runs.stop.borrow() || deps.is_closed() || candidates.is_empty() {
                return;
            }
            let mut subagents = {
                let Ok(state) = deps.plane.state.read() else {
                    return;
                };
                candidates
                    .into_iter()
                    .filter(|entry| Some(entry.subagent) != except)
                    .filter(|entry| {
                        state.runs.get(&entry.run).is_some_and(|run| {
                            run.bot == bot
                                && run.subagent == Some(entry.subagent)
                                && if queued_only {
                                    run.status == RunStatus::Queued
                                } else {
                                    run.status.is_active()
                                }
                        })
                    })
                    .map(|entry| entry.subagent)
                    .collect::<Vec<_>>()
            };
            subagents.sort_unstable();
            subagents.dedup();
            for subagent in subagents {
                deps.plane.runs.enqueue_subagent_deps(&deps, bot, subagent);
            }
        }));
    }

    /// Wakes one Subagent lane, starting its pump when it is not running.
    pub(super) fn enqueue_subagent_deps(&self, deps: &RunDeps, bot: Id, subagent: Id) {
        if !deps
            .plane
            .state
            .read()
            .is_ok_and(|state| Self::bot_has_live_state(&state, bot))
        {
            return;
        }
        let mut subagents = self.subagents.lock().expect("subagent queue lock");
        if *self.stop.borrow() || deps.is_closed() || self.draining() {
            return;
        }
        let pump = subagents.entry((bot, subagent)).or_insert_with(Pump::new);
        if pump
            .worker
            .as_ref()
            .is_some_and(|(_, handle)| handle.is_finished())
        {
            pump.worker = None;
        }
        if pump.worker.is_none() {
            let wake = Arc::clone(&pump.wake);
            let stop = self.stop.subscribe();
            let worker_id = self.next_worker_id();
            pump.wake_pending = false;
            pump.worker = Some((
                worker_id,
                tokio::spawn(work(
                    deps.clone(),
                    bot,
                    Lane::Subagent(subagent),
                    worker_id,
                    wake,
                    stop,
                )),
            ));
        } else {
            pump.wake_pending = true;
        }
        pump.wake.notify_one();
    }

    /// Wakes every Bot that has a run waiting in the record.
    ///
    /// A start after a stop and a Computer connecting or leaving need it: the
    /// pumps then work the record in its own order, so no wake-up has to be
    /// remembered.
    pub fn wake_all_deps(&self, deps: &RunDeps) {
        if *self.stop.borrow() || deps.is_closed() || self.draining() {
            return;
        }
        let denied_waiting = deps.plane.store.denied_waiting_runs().unwrap_or_default();
        let (bots, check_bots): (Vec<Id>, Vec<Id>) = {
            let Ok(state) = deps.plane.state.read() else {
                return;
            };
            let mut bots: Vec<Id> = state
                .runs
                .values()
                .filter(|run| {
                    run.status == RunStatus::Queued
                        || run.status == RunStatus::Running
                        || (run.status == RunStatus::Waiting && denied_waiting.contains(&run.id))
                        // A finished Subagent with no delivery Run is the
                        // crash-recovery case: the main pump reconciles it.
                        || (run.subagent.is_some()
                            && run.status.is_terminal()
                            && run.status != RunStatus::Cancelled
                            && !run.delivered)
                })
                .map(|run| run.bot)
                .collect();
            bots.sort_unstable();
            bots.dedup();
            // Evicted terminal Subagent Runs live in `runs`, not Hot
            // `state.runs`; check the remaining Bots asynchronously through
            // `wake_tasks` so a cold open or handoff still reconciles them.
            let check_bots: Vec<Id> = state
                .bots
                .keys()
                .copied()
                .filter(|bot| bots.binary_search(bot).is_err())
                .collect();
            (bots, check_bots)
        };
        for bot in bots {
            self.enqueue_deps(deps, bot);
        }
        if !check_bots.is_empty()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let mut tasks = self.wake_tasks.lock().expect("wake tasks lock");
            tasks.retain(|task| !task.is_finished());
            if *self.stop.borrow() || deps.is_closed() || self.draining() {
                return;
            }
            let deps = deps.clone();
            tasks.push(handle.spawn(async move {
                if *deps.plane.runs.stop.borrow() || deps.is_closed() || deps.plane.runs.draining()
                {
                    return;
                }
                for bot in check_bots {
                    if *deps.plane.runs.stop.borrow()
                        || deps.is_closed()
                        || deps.plane.runs.draining()
                    {
                        return;
                    }
                    let pending = match deps
                        .plane
                        .store
                        .reader()
                        .pending_deliveries(PendingDeliveryQuery {
                            bot,
                            chat: None,
                            acting: None,
                            cancelled: false,
                        })
                        .await
                    {
                        Ok(rows) => rows,
                        Err(_) => continue,
                    };
                    let has_pending = deps.plane.state.read().is_ok_and(|state| {
                        pending.iter().any(|child| {
                            // A child may have completed in a Board Thread before restart.
                            state.bots.contains_key(&child.bot)
                                && neha_record::state::StateAccess::container_kind(
                                    &*state, child.chat,
                                )
                                .is_some()
                        })
                    });
                    if has_pending {
                        deps.plane.runs.enqueue_deps(&deps, bot);
                    }
                }
            }));
        }
    }

    /// Stops every pump without waiting for the run it works to finish.
    pub async fn shutdown(&self) {
        self.stop();
        let workers: Vec<JoinHandle<()>> = {
            let mut bots = self.bots.lock().expect("run queue lock");
            let mut workers: Vec<JoinHandle<()>> = bots
                .drain()
                .filter_map(|(_, pump)| pump.worker.map(|(_, worker)| worker))
                .collect();
            let mut subagents = self.subagents.lock().expect("subagent queue lock");
            workers.extend(
                subagents
                    .drain()
                    .filter_map(|(_, pump)| pump.worker.map(|(_, worker)| worker)),
            );
            let mut deliveries = self.deliveries.lock().expect("delivery coordinator lock");
            workers.extend(deliveries.drain().filter_map(|(_, coord)| coord.worker));
            let mut wake_tasks = self.wake_tasks.lock().expect("wake tasks lock");
            workers.extend(wake_tasks.drain(..));
            workers
        };
        self.parked_wake_attempts
            .lock()
            .expect("parked wake attempts lock")
            .clear();
        for worker in workers {
            worker.abort();
            let _ = worker.await;
        }
        // Drain background compaction tasks after pump workers finish so a
        // pump racing `shutdown()` cannot leave an un-awaited task behind.
        let bg_tasks: Vec<JoinHandle<()>> = {
            let mut tasks = self
                .bg_compactions
                .tasks
                .lock()
                .expect("background compactions lock");
            tasks.drain(..).collect()
        };
        for task in bg_tasks {
            task.abort();
            let _ = task.await;
        }
    }

    /// Stops admission and aborts every current pump without waiting.
    ///
    /// Fatal close calls this from a synchronous handler. The normal shutdown
    /// path still joins the same handles after they have been aborted.
    pub fn stop(&self) {
        let _ = self.stop.send_replace(true);
        let bots = self.bots.lock().expect("run queue lock");
        for pump in bots.values() {
            if let Some((_, worker)) = &pump.worker {
                worker.abort();
            }
        }
        let subagents = self.subagents.lock().expect("subagent queue lock");
        for pump in subagents.values() {
            if let Some((_, worker)) = &pump.worker {
                worker.abort();
            }
        }
        let deliveries = self.deliveries.lock().expect("delivery coordinator lock");
        for coord in deliveries.values() {
            if let Some(worker) = &coord.worker {
                worker.abort();
            }
        }
        let wake_tasks = self.wake_tasks.lock().expect("wake tasks lock");
        for task in wake_tasks.iter() {
            task.abort();
        }
        let bg_tasks = self
            .bg_compactions
            .tasks
            .lock()
            .expect("background compactions lock");
        for task in bg_tasks.iter() {
            task.abort();
        }
    }

    /// Joins existing pumps without sending another stop, for fatal-path tests.
    #[cfg(feature = "test-support")]
    pub async fn join_pumps_for_test(&self) {
        let workers: Vec<JoinHandle<()>> = {
            let mut bots = self.bots.lock().expect("run queue lock");
            let mut workers: Vec<JoinHandle<()>> = bots
                .values_mut()
                .filter_map(|pump| pump.worker.take().map(|(_, worker)| worker))
                .collect();
            let mut subagents = self.subagents.lock().expect("subagent queue lock");
            workers.extend(
                subagents
                    .values_mut()
                    .filter_map(|pump| pump.worker.take().map(|(_, worker)| worker)),
            );
            let mut deliveries = self.deliveries.lock().expect("delivery coordinator lock");
            workers.extend(
                deliveries
                    .values_mut()
                    .filter_map(|coord| coord.worker.take()),
            );
            let mut wake_tasks = self.wake_tasks.lock().expect("wake tasks lock");
            workers.extend(wake_tasks.drain(..));
            workers
        };
        for worker in workers {
            let _ = worker.await;
        }
        let bg_tasks: Vec<JoinHandle<()>> = self
            .bg_compactions
            .tasks
            .lock()
            .expect("background compactions lock")
            .drain(..)
            .collect();
        for task in bg_tasks {
            task.abort();
            let _ = task.await;
        }
    }
}

/// A test seam: counts the callers queued for one Bot's admit lock.
///
/// A command that takes the lock can be interleaved with a paused run start
/// deterministically: a test waits until the command is queued on the lock
/// instead of sleeping and hoping.
#[cfg(feature = "test-support")]
pub(super) static ADMIT_WAITERS: Mutex<Option<HashMap<Id, usize>>> = Mutex::new(None);

#[cfg(feature = "test-support")]
pub(super) struct AdmitWaiter(Id);

#[cfg(feature = "test-support")]
impl AdmitWaiter {
    pub(super) fn new(bot: Id) -> Self {
        if let Ok(mut waiters) = ADMIT_WAITERS.lock() {
            *waiters
                .get_or_insert_with(HashMap::new)
                .entry(bot)
                .or_insert(0) += 1;
        }
        Self(bot)
    }
}

#[cfg(feature = "test-support")]
impl Drop for AdmitWaiter {
    fn drop(&mut self) {
        if let Ok(mut waiters) = ADMIT_WAITERS.lock()
            && let Some(counts) = waiters.as_mut()
            && let Some(count) = counts.get_mut(&self.0)
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.0);
            }
        }
    }
}

/// Returns how many callers wait for one Bot's admit lock.
#[cfg(feature = "test-support")]
pub fn admit_waiters(bot: Id) -> usize {
    ADMIT_WAITERS
        .lock()
        .ok()
        .and_then(|waiters| {
            waiters
                .as_ref()
                .and_then(|counts| counts.get(&bot).copied())
        })
        .unwrap_or(0)
}
/// A test seam: counts the callers queued for one Bot's gate.
#[cfg(feature = "test-support")]
pub(super) static GATE_WAITERS: Mutex<Option<HashMap<Id, usize>>> = Mutex::new(None);

#[cfg(feature = "test-support")]
pub(super) struct GateWaiter(Id);

#[cfg(feature = "test-support")]
impl GateWaiter {
    pub(super) fn new(bot: Id) -> Self {
        if let Ok(mut waiters) = GATE_WAITERS.lock() {
            *waiters
                .get_or_insert_with(HashMap::new)
                .entry(bot)
                .or_insert(0) += 1;
        }
        Self(bot)
    }
}

#[cfg(feature = "test-support")]
impl Drop for GateWaiter {
    fn drop(&mut self) {
        if let Ok(mut waiters) = GATE_WAITERS.lock()
            && let Some(counts) = waiters.as_mut()
            && let Some(count) = counts.get_mut(&self.0)
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.0);
            }
        }
    }
}

/// Returns how many callers wait for one Bot's gate.
#[cfg(feature = "test-support")]
pub fn gate_waiters(bot: Id) -> usize {
    GATE_WAITERS
        .lock()
        .ok()
        .and_then(|waiters| {
            waiters
                .as_ref()
                .and_then(|counts| counts.get(&bot).copied())
        })
        .unwrap_or(0)
}

#[cfg(feature = "test-support")]
pub(super) static START_PAUSES: neha_record::pause::PauseMap<Id> =
    neha_record::pause::PauseMap::new();

/// Installs a pause for one Bot's next start.
#[cfg(feature = "test-support")]
pub fn pause_start_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
    START_PAUSES.arm(bot)
}

#[cfg(feature = "test-support")]
pub(super) async fn pause_before_start(bot: Id) {
    START_PAUSES.hit(&bot).await;
}

/// A test seam: when a test pauses a Bot, its pump waits after a resume took
/// the Bot's execution place and before its execution starts, so a stop can
/// land between them deterministically.
#[cfg(feature = "test-support")]
pub(super) static RESUME_PAUSES: neha_record::pause::PauseMap<Id> =
    neha_record::pause::PauseMap::new();

/// Installs a pause for one Bot's next resume, between its execution place
/// and its execution.
#[cfg(feature = "test-support")]
pub fn pause_resume_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
    RESUME_PAUSES.arm(bot)
}

#[cfg(feature = "test-support")]
pub(super) async fn pause_before_resume(bot: Id) {
    RESUME_PAUSES.hit(&bot).await;
}

#[cfg(feature = "test-support")]
pub(super) static WORK_PAUSES: neha_record::pause::PauseMap<Id> =
    neha_record::pause::PauseMap::new();

/// Installs a pause for one Bot's pump before it takes the Bot's admit lock.
#[cfg(feature = "test-support")]
pub fn pause_work_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
    WORK_PAUSES.arm(bot)
}

#[cfg(feature = "test-support")]
pub(super) async fn pause_work(bot: Id) {
    WORK_PAUSES.hit(&bot).await;
}

/// The injected lane-read failures by Bot, consumed once per failed read.
#[cfg(any(test, feature = "test-support"))]
pub(super) static LANE_RUNS_FAILURES: Mutex<Option<HashMap<Id, usize>>> = Mutex::new(None);

/// The Bots whose next pump panics after starting a Run, for tests.
#[cfg(any(test, feature = "test-support"))]
pub(super) static PANIC_AFTER_START: Mutex<Option<HashMap<Id, usize>>> = Mutex::new(None);

/// The Bots whose next executions fail after starting, for tests.
#[cfg(any(test, feature = "test-support"))]
pub(super) static FAIL_EXECUTION_AFTER_START: Mutex<Option<HashMap<Id, usize>>> = Mutex::new(None);

/// Consumes one injected execution failure of a Bot, when armed.
#[cfg(any(test, feature = "test-support"))]
pub(super) fn take_execution_failure(bot: Id) -> Option<BotError> {
    let mut flags = FAIL_EXECUTION_AFTER_START
        .lock()
        .expect("pump failure flag lock");
    let flags = flags.as_mut()?;
    let count = flags.get_mut(&bot)?;
    *count = count.saturating_sub(1);
    if *count == 0 {
        flags.remove(&bot);
    }
    Some(BotError::internal("injected executor failure"))
}

/// Consumes one injected lane-read failure of a Bot, when armed.
#[cfg(any(test, feature = "test-support"))]
pub(super) fn take_lane_runs_failure(bot: Id) -> bool {
    let mut failures = LANE_RUNS_FAILURES.lock().expect("lane failure lock");
    let Some(failures) = failures.as_mut() else {
        return false;
    };
    let Some(count) = failures.get_mut(&bot) else {
        return false;
    };
    if *count == 0 {
        failures.remove(&bot);
        return false;
    }
    *count -= 1;
    if *count == 0 {
        failures.remove(&bot);
    }
    true
}

/// Panics inside a test pump after it started its Run.
#[cfg(any(test, feature = "test-support"))]
pub(super) fn maybe_panic_after_start(bot: Id) {
    let fire = {
        let mut flags = PANIC_AFTER_START.lock().expect("pump panic flag lock");
        let Some(flags) = flags.as_mut() else {
            return;
        };
        let Some(count) = flags.get_mut(&bot) else {
            return;
        };
        *count = count.saturating_sub(1);
        let fire = *count == 0;
        if fire {
            flags.remove(&bot);
        }
        fire
    };
    if fire {
        panic!("the test pump panics after starting its Run");
    }
}

/// Fails the queued Runs of one Bot whose member or owner is gone.
///
/// The pump only reaches a queued Run it can start, and it skips one whose
/// Computer is offline. A member who left took their Computer with them, so
/// without this sweep their Run stays queued until that Computer returns,
/// which is never. Returns whether it failed one, so the caller re-reads the
/// queue instead of waiting for a wake that may not come.
pub(super) async fn fail_queued_runs_without_their_members(
    deps: &RunDeps,
    bot: Id,
    chat: Id,
    thread: Option<Id>,
    stop: &mut watch::Receiver<bool>,
    wake: &Notify,
) -> QueuedSweep {
    let queued = {
        let Ok(state) = deps.plane.state.read() else {
            return QueuedSweep::default();
        };
        let mut runs = state
            .runs
            .values()
            .filter(|run| {
                run.bot == bot
                    && run.chat == chat
                    && run.thread_id == thread
                    && run.subagent.is_none()
                    && run.status == RunStatus::Queued
            })
            .cloned()
            .collect::<Vec<_>>();
        runs.sort_by_key(|run| run.seq);
        runs
    };
    let mut sweep = QueuedSweep::default();
    for run in queued {
        let reason = match deps.plane.host.delegated_member_active(run.acting).await {
            Ok(true) => {
                let owner = deps
                    .plane
                    .state
                    .read()
                    .ok()
                    .and_then(|state| state.bots.get(&bot).map(|bot| bot.owner));
                let Some(owner) = owner.filter(|owner| *owner != run.acting) else {
                    continue;
                };
                match deps.plane.host.delegated_member_active(owner).await {
                    Ok(true) => continue,
                    Ok(false) => "the Bot owner's Account is disabled or has left the Space",
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::runs",
                            event = "run.owner_check.failed",
                            run_id = %run.id,
                            error_message = scrub_error(&error.to_string()).as_str(),
                            "the Bot owner check failed; keeping the Run queued"
                        );
                        sweep.unresolved = true;
                        continue;
                    }
                }
            }
            Ok(false) => "the acting User is no longer active in this Space",
            Err(error) => {
                tracing::warn!(
                    target: "neha::runs",
                    event = "run.membership_check.failed",
                    run_id = %run.id,
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "the Membership check failed; keeping the Run queued"
                );
                sweep.unresolved = true;
                continue;
            }
        };
        if !fail_queued_run_retrying(deps, &run, reason, stop, wake).await {
            sweep.stopped = true;
            return sweep;
        }
        sweep.failed = true;
    }
    sweep
}

/// What one idle sweep of a Bot's queued Runs found.
#[derive(Default)]
pub(super) struct QueuedSweep {
    /// It failed at least one Run.
    failed: bool,
    /// A membership check failed, so some Runs are undecided.
    unresolved: bool,
    /// The pump must stop instead of retrying a failed write.
    stopped: bool,
}

/// Whether the pump must stop instead of retrying a failed record operation.
pub(super) fn pumping_stopped(deps: &RunDeps, stop: &watch::Receiver<bool>) -> bool {
    deps.is_closed() || *stop.borrow() || deps.plane.runs.draining()
}

/// Whether preparing a queued Run failed in a way a later pass may heal.
///
/// The Bot error hides whether an internal failure was a record read or a
/// state lock; both are worth another attempt while the Space stays open,
/// while a refused Model, missing Conversation, or quota refusal is final.
pub(super) fn recoverable_prepare_failure(error: &BotError) -> bool {
    matches!(error, BotError::Internal)
}

/// Whether a failed failure-write is a recoverable record failure.
///
/// Command-level refusals (an invalid event, an unsupported version) would
/// fail the same way on every attempt, so they keep the pump's old stop.
pub(super) fn recoverable_record_failure(error: &BotError) -> bool {
    matches!(error, BotError::Internal | BotError::Unavailable(_))
}

/// Reads a lane's projected queue, honoring the test-only failure injection.
pub(super) async fn read_lane_runs(
    deps: &RunDeps,
    bot: Id,
    lane: Lane,
) -> Result<LaneRuns, neha_record::store::StoreError> {
    #[cfg(any(test, feature = "test-support"))]
    if take_lane_runs_failure(bot) {
        return Err(neha_record::store::StoreError::Database(
            "injected lane_runs read failure".to_owned(),
        ));
    }
    deps.plane
        .store
        .reader()
        .lane_runs(LaneRunQuery {
            bot,
            chat: lane.chat(),
            thread: lane.thread(),
            subagent: lane.subagent(),
        })
        .await
}

/// Records a queued Run's failure, retrying a recoverable store failure while
/// the Space stays open. Returns `false` when the pump must stop.
pub(super) async fn fail_queued_run_retrying(
    deps: &RunDeps,
    run: &RunView,
    reason: &str,
    stop: &mut watch::Receiver<bool>,
    wake: &Notify,
) -> bool {
    let mut backoff = deps.plane.runs.retry_backoff();
    loop {
        match fail_queued_run(
            &deps.plane.store,
            &deps.plane.state,
            &deps.plane.events,
            run,
            reason,
            &deps.plane.runs,
        )
        .await
        {
            Ok(()) => {
                deps.plane.runs.note_subagent_settled(run.id);
                return true;
            }
            Err(error) => {
                deps.plane.host.store_error("fail_queued_run");
                tracing::error!(
                    target: "neha::store",
                    event = "store.fail",
                    operation = "fail_queued_run",
                    run_id = %run.id,
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "cannot fail queued run"
                );
                if !recoverable_record_failure(&error) || pumping_stopped(deps, stop) {
                    return false;
                }
                if !backoff.wait(stop, wake).await {
                    return false;
                }
                if pumping_stopped(deps, stop) {
                    return false;
                }
            }
        }
    }
}

/// Records a Run that returned a pump-level execution error as failed, so the
/// record never leaves it `Running` until the stale sweep.
///
/// The write is retried only for a recoverable record failure; `false` means
/// the pump must stop instead of moving on to later work.
pub(super) async fn fail_execution_error_retrying(
    deps: &RunDeps,
    run: &RunView,
    error: &BotError,
    stop: &mut watch::Receiver<bool>,
    wake: &Notify,
) -> bool {
    let mut backoff = deps.plane.runs.retry_backoff();
    let text = format!("I could not finish the run: {error}");
    let detail = error.to_string();
    loop {
        match crate::run::lifecycle::fail_run_after_error(
            &deps.plane.store,
            &deps.plane.state,
            run,
            &text,
            &detail,
            &deps.plane.runs,
        )
        .await
        {
            Ok(()) => return true,
            Err(failure) => {
                deps.plane.host.store_error("fail_run_after_error");
                tracing::error!(
                    target: "neha::store",
                    event = "store.fail",
                    operation = "fail_run_after_error",
                    run_id = %run.id,
                    error_message = scrub_error(&failure.to_string()).as_str(),
                    "cannot record a failed run"
                );
                if !recoverable_record_failure(&failure) || pumping_stopped(deps, stop) {
                    return false;
                }
                if !backoff.wait(stop, wake).await {
                    return false;
                }
                if pumping_stopped(deps, stop) {
                    return false;
                }
            }
        }
    }
}

/// SQL-loaded Approval and Vault request rows for one lane's candidate
/// `Running`/`Waiting` Runs, replacing Hot `state.approvals` /
/// `state.vault_requests` scans on the pump hot path.
#[derive(Default)]
pub(super) struct LaneWaitRows {
    latest_approvals: HashMap<Id, neha_record::state::ApprovalView>,
    vault_requests: HashMap<Id, Vec<neha_record::state::VaultRequestView>>,
}

impl LaneWaitRows {
    fn approval(&self, run: Id) -> Option<&neha_record::state::ApprovalView> {
        self.latest_approvals.get(&run)
    }

    fn vault_requests(&self, run: Id) -> &[neha_record::state::VaultRequestView] {
        self.vault_requests.get(&run).map_or(&[], Vec::as_slice)
    }
}

pub(super) async fn read_lane_wait_rows(
    deps: &RunDeps,
    run_ids: &[Id],
) -> Result<LaneWaitRows, BotError> {
    if run_ids.is_empty() {
        return Ok(LaneWaitRows::default());
    }
    let reader = deps.plane.store.reader();
    let latest_approvals = reader
        .latest_approvals_for_runs(run_ids)
        .await
        .map_err(BotError::from_store_error)?;
    let vault_rows = reader
        .vault_requests_for_runs(run_ids)
        .await
        .map_err(BotError::from_store_error)?;
    let mut vault_requests: HashMap<Id, Vec<neha_record::state::VaultRequestView>> = HashMap::new();
    for row in vault_rows {
        vault_requests.entry(row.run).or_default().push(row);
    }
    Ok(LaneWaitRows {
        latest_approvals,
        vault_requests,
    })
}

/// The work one Bot's pump takes next, in the order the record decides.
///
/// A resumable or recovering run that can run now resumes first. One whose
/// Computer is away is skipped instead of holding the Bot: a later move, a new
/// run, or another run's denial must still make progress. It resumes when its
/// Computer reconnects, because the run keeps the Computer it began with.
pub(super) fn next_work(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    bot: Id,
    lane: Lane,
    lane_runs: &LaneRuns,
    wait_rows: &LaneWaitRows,
) -> Option<Work> {
    if let Some(run) = next_resumable(state, links, bot, lane, wait_rows) {
        return Some(Work::Resume(run));
    }
    if let Some(run) = state
        .runs
        .values()
        .filter(|run| {
            run.bot == bot
                && lane.holds(run)
                && neha_record::state::waits::is_denied_with(run, wait_rows.approval(run.id))
        })
        .min_by_key(|run| run.seq)
    {
        return Some(Work::Deny(run.clone()));
    }
    next_queued(state, bot, links, lane, lane_runs).map(Work::Queued)
}

/// Why a Run cannot work in the directory it names, or `None` when it can.
///
/// The Computer decides whether it supports a run working directory at all;
/// the directory itself is checked in the Computer's path style.
pub(super) fn working_directory_refusal(
    state: neha_record::state::StateRef<'_>,
    links: &dyn BotLinksPort,
    computer: Id,
    cwd: Option<&str>,
) -> Option<String> {
    let cwd = cwd?;
    // An SSH Computer is dialed by this process, so its recorded view is the
    // whole declaration; every channel-reached Computer keeps the capabilities
    // its daemon reported.
    let ssh = state
        .read()
        .ok()
        .and_then(|state| state.computers.get(&computer).cloned())
        .filter(|view| view.kind == "ssh");
    let (supports_cwd, path_style) = match ssh {
        Some(view) => (view.supports_cwd, view.path_style),
        None => {
            let access = links.access_capabilities(computer);
            (access.supports_cwd, access.path_style)
        }
    };
    if !supports_cwd {
        return Some("this Computer does not support a run working directory".to_owned());
    }
    crate::run::admission::working_directory(cwd, path_style)
        .err()
        .map(|error| error.to_string())
}

/// Wakes the queued Subagent lanes and the per-Bot delivery coordinator after
/// a child terminal transition.
pub(super) fn wake_child_slot(deps: &RunDeps, bot: Id, chat: Id, thread: Option<Id>, lane: Lane) {
    if !lane.is_main() {
        // The parent reconciles a failed child; the queued lanes take the
        // released slot.
        deps.plane.runs.wake_main(deps, bot, chat, thread);
        deps.plane.runs.reconcile_deliveries_for_bot(deps, bot);
        deps.plane.runs.wake_queued_subagents(deps, bot, None);
    }
}

pub(super) async fn work(
    deps: RunDeps,
    bot: Id,
    lane: Lane,
    worker_id: u64,
    wake: Arc<Notify>,
    stop: watch::Receiver<bool>,
) {
    // `tokio::spawn` does not inherit task-locals, so the pump enters its own
    // lock-order root here before it can take an admit lock or a gate.
    neha_record::locks::pump_root(work_inner(deps, bot, lane, worker_id, wake, stop)).await;
}

/// How the pump continues after one step of its inner work loop.
pub(super) enum PumpFlow {
    /// Work the next item now.
    Continue,
    /// Park until the next wake.
    Park,
    /// Stop this pump.
    Return,
}

/// The per-pump inputs one inner work loop shares across its extracted steps.
pub(super) struct PumpTurn<'a> {
    deps: &'a RunDeps,
    bot: Id,
    lane: Lane,
    worker_id: u64,
    wake: &'a Arc<Notify>,
    stop: &'a mut watch::Receiver<bool>,
    retry_backoff: RetryBackoff,
    stale_projection_retries: u8,
    /// Read by [`PumpExitGuard`] when this pump unwinds.
    started_run: &'a mut bool,
}

pub(super) async fn work_inner(
    deps: RunDeps,
    bot: Id,
    lane: Lane,
    worker_id: u64,
    wake: Arc<Notify>,
    mut stop: watch::Receiver<bool>,
) {
    let mut exit_guard = PumpExitGuard {
        deps: deps.clone(),
        bot,
        lane,
        worker_id,
        stop: stop.clone(),
        started_run: false,
    };
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            _ = wake.notified() => {}
        }
        // A test can hold the pump here, before it takes the Bot's admit lock,
        // so a command that takes the same lock still runs while it waits.
        #[cfg(feature = "test-support")]
        if lane.is_main() {
            pause_work(bot).await;
        }
        // A wake stands for the whole backlog: keep working while the record
        // holds work of this lane. A waiting run does not hold the pump: it is
        // skipped until the acting User answers.
        let mut turn = PumpTurn {
            deps: &deps,
            bot,
            lane,
            worker_id,
            wake: &wake,
            stop: &mut stop,
            retry_backoff: deps.plane.runs.retry_backoff(),
            stale_projection_retries: 0,
            started_run: &mut exit_guard.started_run,
        };
        loop {
            // A draining Pod starts no new Run or Step; the current one was
            // allowed to reach its safe point by the code that ran it.
            if deps.is_closed() || *turn.stop.borrow() || deps.plane.runs.draining() {
                return;
            }
            #[cfg(any(test, feature = "test-support"))]
            if !lane.is_main() {
                deps.plane
                    .runs
                    .child_iterations
                    .fetch_add(1, Ordering::SeqCst);
            }
            let Some((lane_runs, wait_rows)) = turn.read_lane_snapshot().await else {
                return;
            };
            // The Bot's admit lock covers choosing the work, snapshotting the
            // Computer it starts on, and recording `RunStarted`. A `bot_moved`
            // takes the same lock, so the record's order decides which Computer
            // a run uses: a run started before the move keeps the old one, and
            // one started after it uses the new one. The lock is released
            // before any wait and before the run itself, so commands and the
            // run never block each other.
            let admit = deps.plane.runs.admit(bot).await;
            let work = deps.plane.state.read().ok().and_then(|state| {
                next_work(
                    &state,
                    deps.plane.links.as_ref(),
                    bot,
                    lane,
                    &lane_runs,
                    &wait_rows,
                )
            });
            let Some(work) = work else {
                drop(admit);
                match turn.handle_idle_lane(&lane_runs).await {
                    PumpFlow::Continue => continue,
                    PumpFlow::Park => break,
                    PumpFlow::Return => return,
                }
            };
            turn.stale_projection_retries = 0;
            let flow = match work {
                Work::Deny(run) => {
                    drop(admit);
                    turn.run_denied_work(run).await
                }
                Work::Resume(run) => {
                    drop(admit);
                    turn.run_resumed_work(run).await
                }
                Work::Queued(run) => turn.run_queued_work(admit, run).await,
            };
            match flow {
                PumpFlow::Continue => {}
                PumpFlow::Park => break,
                PumpFlow::Return => return,
            }
        }
    }
}

impl PumpTurn<'_> {
    /// Reads one lane's projected queue and the wait rows its candidates need.
    ///
    /// Returns `None` when the pump must stop: a record failure outlived its
    /// retry delays, or the stop signal arrived while backing off.
    async fn read_lane_snapshot(&mut self) -> Option<(LaneRuns, LaneWaitRows)> {
        let deps = self.deps;
        let bot = self.bot;
        let lane = self.lane;
        let lane_runs = {
            let mut backoff = deps.plane.runs.retry_backoff();
            loop {
                *self.started_run = false;
                deps.plane
                    .runs
                    .clear_wake_pending(bot, lane, self.worker_id);
                match read_lane_runs(deps, bot, lane).await {
                    Ok(lane_runs) => break lane_runs,
                    Err(error) => {
                        deps.plane.host.store_error("lane_runs");
                        tracing::warn!(
                            target: "neha::store",
                            event = "store.fail",
                            operation = "lane_runs",
                            bot_id = %bot,
                            error_message = scrub_error(&error.to_string()).as_str(),
                            "cannot read a lane's queued Runs"
                        );
                        // The record decides which Run starts; a transient
                        // failure backs off and retries instead of parking
                        // the pump with work still queued.
                        if pumping_stopped(deps, self.stop) {
                            return None;
                        }
                        if !backoff.wait(self.stop, self.wake).await {
                            return None;
                        }
                        if pumping_stopped(deps, self.stop) {
                            return None;
                        }
                    }
                }
            }
        };
        let wait_candidates: Vec<Id> = deps
            .plane
            .state
            .read()
            .ok()
            .map(|state| {
                state
                    .runs
                    .values()
                    .filter(|run| {
                        run.bot == bot
                            && lane.holds(run)
                            && (run.status == RunStatus::Running
                                || (run.status == RunStatus::Waiting && run.approval.is_some()))
                    })
                    .map(|run| run.id)
                    .collect()
            })
            .unwrap_or_default();
        let wait_rows = {
            let mut backoff = deps.plane.runs.retry_backoff();
            loop {
                match read_lane_wait_rows(deps, &wait_candidates).await {
                    Ok(rows) => break rows,
                    Err(error) => {
                        deps.plane.host.store_error("lane_waits");
                        tracing::warn!(
                            target: "neha::store",
                            event = "store.fail",
                            operation = "lane_waits",
                            bot_id = %bot,
                            error_message = scrub_error(&error.to_string()).as_str(),
                            "cannot read a lane's wait rows"
                        );
                        if pumping_stopped(deps, self.stop) {
                            return None;
                        }
                        if !backoff.wait(self.stop, self.wake).await {
                            return None;
                        }
                        if pumping_stopped(deps, self.stop) {
                            return None;
                        }
                    }
                }
            }
        };
        Some((lane_runs, wait_rows))
    }

    /// Handles a lane whose record holds no startable work: a stale projection
    /// retry, a retiring Subagent lane, a membership sweep, or parking.
    async fn handle_idle_lane(&mut self, lane_runs: &LaneRuns) -> PumpFlow {
        let deps = self.deps;
        let bot = self.bot;
        let lane = self.lane;
        let stale_lane = deps.plane.state.read().ok().is_some_and(|state| {
            let stale_queued = lane_runs.queued.is_some_and(|projected| {
                state
                    .runs
                    .get(&projected)
                    .is_none_or(|run| run.status != RunStatus::Queued)
            });
            let stale_active = lane_runs.active_run.is_some_and(|active_id| {
                state
                    .runs
                    .get(&active_id)
                    .is_none_or(|run| !(run.status.is_active() && run.status != RunStatus::Queued))
            });
            stale_queued || stale_active
        });
        if stale_lane && self.stale_projection_retries < 4 {
            // The projected queued or active Run changed state concurrently
            // (e.g. cancelled); re-read so a later queued Run is not stranded
            // and an empty Subagent lane retires.
            self.stale_projection_retries += 1;
            return PumpFlow::Continue;
        }
        if let Lane::Subagent(subagent) = lane {
            match deps
                .plane
                .runs
                .retire_subagent_lane(deps, bot, subagent, self.worker_id, self.wake, lane_runs)
                .await
            {
                SubagentRetire::Retired => return PumpFlow::Return,
                SubagentRetire::Continue => return PumpFlow::Continue,
                SubagentRetire::Park => {
                    if deps.plane.runs.has_wake_pending(bot, lane, self.worker_id) {
                        return PumpFlow::Continue;
                    }
                    // The lane still has work it cannot start (waiting, at the
                    // limit, or offline). Park until a real wake; the caller
                    // that queued that work left a permit on this Notify.
                    return PumpFlow::Park;
                }
            }
        }
        let Lane::Main(chat, thread) = lane else {
            unreachable!("Subagent lane returned above");
        };
        // Nothing here can start: `next_queued` skips a Run whose Computer is
        // offline, so a Run whose member left would stay queued until that
        // Computer came back. Fail those here.
        let sweep =
            fail_queued_runs_without_their_members(deps, bot, chat, thread, self.stop, self.wake)
                .await;
        if sweep.stopped {
            return PumpFlow::Return;
        }
        if sweep.failed {
            self.retry_backoff.reset();
            if !pumping_stopped(deps, self.stop) {
                deps.plane.runs.reconcile_deliveries_for_bot(deps, bot);
                deps.plane
                    .runs
                    .wake_queued_mains(deps, bot, Some((chat, thread)));
                schedule_for_idle_bot(deps, bot).await;
            }
            return PumpFlow::Continue;
        }
        if sweep.unresolved {
            // A membership check failed this round. The departed Computer
            // will not wake the pump again, so ask once more instead of waiting
            // for a wake that may never come.
            if pumping_stopped(deps, self.stop) {
                return PumpFlow::Return;
            }
            if !self.retry_backoff.wait(self.stop, self.wake).await {
                return PumpFlow::Return;
            }
            return PumpFlow::Continue;
        }
        match deps
            .plane
            .runs
            .retire_main_lane(
                deps,
                (bot, chat, thread),
                self.worker_id,
                self.wake,
                lane_runs,
            )
            .await
        {
            SubagentRetire::Retired => PumpFlow::Return,
            SubagentRetire::Continue => PumpFlow::Continue,
            SubagentRetire::Park => {
                if deps.plane.runs.has_wake_pending(bot, lane, self.worker_id) {
                    return PumpFlow::Continue;
                }
                deps.plane
                    .runs
                    .cascade_parked_main_wake(deps, bot, (chat, thread));
                PumpFlow::Park
            }
        }
    }

    /// Fails a Run whose approval was denied, retrying a recoverable store
    /// failure while the Space stays open.
    async fn run_denied_work(&mut self, run: RunView) -> PumpFlow {
        let deps = self.deps;
        let bot = self.bot;
        let lane = self.lane;
        let mut backoff = deps.plane.runs.retry_backoff();
        loop {
            match fail_denied_run(&deps.plane.store, &deps.plane.state, &run, &deps.plane.runs)
                .await
            {
                Ok(_) => break,
                Err(error) => {
                    deps.plane.host.store_error("fail_denied_run");
                    tracing::error!(
                        target: "neha::store",
                        event = "store.fail",
                        operation = "fail_denied_run",
                        run_id = %run.id,
                        error_message = scrub_error(&error.to_string()).as_str(),
                        "cannot record a denied run"
                    );
                    if !recoverable_record_failure(&error) || pumping_stopped(deps, self.stop) {
                        return PumpFlow::Return;
                    }
                    if !backoff.wait(self.stop, self.wake).await {
                        return PumpFlow::Return;
                    }
                    if pumping_stopped(deps, self.stop) {
                        return PumpFlow::Return;
                    }
                }
            }
        }
        self.retry_backoff.reset();
        if !lane.is_main() {
            if let Err(error) = enqueue_delivery(deps, bot, &run).await {
                tracing::warn!(
                    target: "neha::runs",
                    event = "subagent.delivery.fail",
                    run_id = %run.id,
                    error = %error,
                    "a finished Subagent could not wake its parent"
                );
                deps.plane.runs.reconcile_deliveries_for_bot(deps, bot);
            }
        } else {
            settle_main_lane(deps, bot, run.chat, run.thread_id).await;
        }
        PumpFlow::Continue
    }

    /// Continues one Run that is ready to resume after a wait or recovery.
    async fn run_resumed_work(&mut self, run: RunView) -> PumpFlow {
        let deps = self.deps;
        let bot = self.bot;
        let lane = self.lane;
        // A recovered Run waits for its Local Computer to reconnect and for a
        // stagger slot before it takes the Bot's gate or a work slot, so the
        // wait never occupies the Bot's concurrency slot or a drain.
        if deps
            .plane
            .state
            .read()
            .ok()
            .is_some_and(|state| needs_startup_recovery_wait(&state, &run))
        {
            let (_cancel_hold, mut cancel) = deps.plane.runs.hold_cancel(run.id);
            let targets = {
                let Ok(state) = deps.plane.state.read() else {
                    return PumpFlow::Continue;
                };
                let Some(current) = state.runs.get(&run.id) else {
                    return PumpFlow::Continue;
                };
                if !needs_startup_recovery_wait(&state, current) {
                    return PumpFlow::Continue;
                }
                restart_grace_targets(&state, current)
            };
            for target in targets {
                if deps.plane.links.online(target) {
                    continue;
                }
                wait_for_local_reconnect(
                    deps.plane.runs.as_ref(),
                    deps.plane.links.as_ref(),
                    target,
                    || deps.is_closed(),
                    &mut cancel,
                )
                .await;
                if pumping_stopped(deps, self.stop) {
                    return PumpFlow::Return;
                }
                if cancel.is_cancelled() {
                    return PumpFlow::Continue;
                }
            }
            if pumping_stopped(deps, self.stop) {
                return PumpFlow::Return;
            }
            if cancel.is_cancelled() {
                return PumpFlow::Continue;
            }
            let jitter = deps.plane.runs.next_recovery_jitter(&run);
            if !jitter.is_zero() {
                wait_for_resume_jitter(
                    deps.plane.runs.as_ref(),
                    jitter,
                    || deps.is_closed(),
                    &mut cancel,
                )
                .await;
            }
            if pumping_stopped(deps, self.stop) {
                return PumpFlow::Return;
            }
            if cancel.is_cancelled() {
                // A stop can land between the check above and
                // `next_recovery_jitter`, which would leave this Run's stagger
                // slot behind after `cancel_run` already forgot it.
                deps.plane.runs.forget_recovery_jitter(run.id);
                return PumpFlow::Continue;
            }
        }
        // A drain that began after the pump picked this Run keeps it
        // resumable in the record instead of starting it here.
        let Some(_drain_work) = deps.plane.runs.begin_work() else {
            return PumpFlow::Continue;
        };
        // The target can leave between `next_resumable` and this point.
        // Re-read the newest state before the Run holds the Bot's execution
        // place, so an approval is not spent on an Action that would answer
        // offline.
        let Ok(resume_waits) = read_lane_wait_rows(deps, &[run.id]).await else {
            return PumpFlow::Continue;
        };
        let can_start = deps.plane.state.read().is_ok_and(|state| {
            state.runs.get(&run.id).is_some_and(|current| {
                let latest_approval = resume_waits.approval(current.id);
                let vault_requests = resume_waits.vault_requests(current.id);
                neha_record::state::waits::ready_to_resume_with(
                    &state,
                    current,
                    latest_approval,
                    vault_requests,
                ) && resumable_can_start_with(
                    &state,
                    deps.plane.links.as_ref(),
                    current,
                    latest_approval,
                    vault_requests,
                )
            })
        });
        if !can_start {
            if let Lane::Main(chat, thread) = lane {
                deps.plane
                    .runs
                    .wake_queued_mains(deps, bot, Some((chat, thread)));
            }
            return PumpFlow::Continue;
        }
        let recovering = deps
            .plane
            .state
            .read()
            .ok()
            .is_some_and(|state| state.is_recovering(&run));
        // The Run the pump is about to continue holds the Bot's one execution
        // place; a send that steers now joins this Run and not the sibling
        // whose approval merely made it Running.
        let (active_run, _cancel_hold, cancel) = {
            let _gate = deps.plane.runs.gate(bot).await;
            // The gate can wait behind a command; the target may have left
            // while it was held. Check once more before this Run takes the
            // execution place.
            let Ok(resume_waits) = read_lane_wait_rows(deps, &[run.id]).await else {
                return PumpFlow::Continue;
            };
            let (still_startable, thread_busy, max_main) = deps
                .plane
                .state
                .read()
                .ok()
                .map(|state| {
                    let startable = state.runs.get(&run.id).is_some_and(|current| {
                        let latest_approval = resume_waits.approval(current.id);
                        let vault_requests = resume_waits.vault_requests(current.id);
                        neha_record::state::waits::ready_to_resume_with(
                            &state,
                            current,
                            latest_approval,
                            vault_requests,
                        ) && resumable_can_start_with(
                            &state,
                            deps.plane.links.as_ref(),
                            current,
                            latest_approval,
                            vault_requests,
                        )
                    });
                    let busy = lane.is_main()
                        && deps
                            .plane
                            .runs
                            .active_run_for_thread(&state, bot, run.chat, run.thread_id)
                            .is_some_and(|active| active != run.id);
                    let max_main = deps
                        .plane
                        .automation
                        .effective_limits(&state)
                        .max_concurrent_runs_per_bot as usize;
                    (startable, busy, max_main)
                })
                .unwrap_or((
                    false,
                    false,
                    deps.plane
                        .automation
                        .resolved_base_limits()
                        .max_concurrent_runs_per_bot as usize,
                ));
            if !still_startable {
                drop(_gate);
                if let Lane::Main(chat, thread) = lane {
                    deps.plane
                        .runs
                        .wake_queued_mains(deps, bot, Some((chat, thread)));
                }
                return PumpFlow::Continue;
            }
            if thread_busy
                || (lane.is_main()
                    && deps.plane.runs.executing_main_count(bot, Some(run.id)) >= max_main)
            {
                // Either a lane-migrated Run still executes in this Thread or
                // the Bot reached its per-Bot Main concurrency limit; park
                // until a Main lane frees the slot and wakes this lane.
                return PumpFlow::Park;
            }
            // The cancellation channel exists while the gate is still held.
            // A stop records the Run's end under this gate and signals the
            // channel right after, so a stop that lands as the gate opens
            // reaches this resume instead of finding no channel to signal.
            let (cancel_hold, cancel) = deps.plane.runs.hold_cancel(run.id);
            let active_run = deps.plane.runs.set_active_guarded(bot, lane, run.id);
            if recovering && let Ok(mut state) = deps.plane.state.write() {
                state.clear_recovered(run.id);
            }
            if recovering {
                deps.plane.runs.forget_recovery_jitter(run.id);
            }
            (active_run, cancel_hold, cancel)
        };
        // Only a recovering resume has already cleared its recovery marker and
        // made strictly monotonic progress; a plain `Resumable` wait has not
        // mutated state/DB yet, so respawning on a pre-mutation panic would
        // re-select the same Run in a tight loop.
        *self.started_run = recovering;
        let started_at = deps.plane.runs.monotonic_now();
        let run_span = tracing::info_span!(
            target: "neha::runs",
            "run",
            run_id = %run.id,
            bot_id = %run.bot,
            chat_id = %run.chat,
            resumed = true,
            otel.kind = "internal",
        );
        run_span.in_scope(|| {
            tracing::info!(
                target: "neha::runs",
                event = "run.start",
                run_id = %run.id,
                bot_id = %run.bot,
                chat_id = %run.chat,
                resumed = true,
                "a run resumed"
            );
        });
        // A stop that recorded the end before the execution started left the
        // Run nothing to do: starting it would only wait out work the User
        // stopped. The channel the gate block took is signalled after that
        // end is recorded, and the record itself is the authority.
        #[cfg(feature = "test-support")]
        pause_before_resume(bot).await;
        let outcome = if run_ended_before_execution(deps, run.id, &cancel) {
            Ok(crate::run::Finished::Cancelled)
        } else {
            resume_outcome(deps, bot, &run, recovering, &run_span).await
        };
        self.settle_finished_run(&run, started_at, &run_span, true, outcome, active_run)
            .await
    }

    /// Starts one queued Run and runs it, holding `admit` from selecting it
    /// until the Run is recorded as started or put back.
    async fn run_queued_work(
        &mut self,
        admit: neha_record::locks::OwnedLockGuard<()>,
        run: RunView,
    ) -> PumpFlow {
        let deps = self.deps;
        let bot = self.bot;
        let lane = self.lane;
        if run.origin == RunOrigin::ProcessEvent
            && process_event_run_is_superseded(&deps.plane, &run)
        {
            drop(admit);
            if !settle_superseded_process_event_retrying(deps, &run, self.stop, self.wake).await {
                return PumpFlow::Return;
            }
            self.retry_backoff.reset();
            if lane.is_main() {
                settle_main_lane(deps, bot, run.chat, run.thread_id).await;
            }
            return PumpFlow::Continue;
        }
        let active = match deps.plane.host.delegated_member_active(run.acting).await {
            Ok(active) => active,
            Err(error) => {
                drop(admit);
                tracing::warn!(
                    target: "neha::runs",
                    event = "run.membership_check.failed",
                    run_id = %run.id,
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "the Membership check failed; keeping the Run queued"
                );
                if pumping_stopped(deps, self.stop) {
                    return PumpFlow::Return;
                }
                if !self.retry_backoff.wait(self.stop, self.wake).await {
                    return PumpFlow::Return;
                }
                return PumpFlow::Continue;
            }
        };
        if !active {
            drop(admit);
            if !fail_queued_run_retrying(
                deps,
                &run,
                "the acting User is no longer active in this Space",
                self.stop,
                self.wake,
            )
            .await
            {
                return PumpFlow::Return;
            }
            self.retry_backoff.reset();
            if lane.is_main() {
                settle_main_lane(deps, bot, run.chat, run.thread_id).await;
            }
            return PumpFlow::Continue;
        }
        let owner = deps
            .plane
            .state
            .read()
            .ok()
            .and_then(|state| state.bots.get(&run.bot).map(|bot| bot.owner));
        if let Some(owner) = owner.filter(|owner| *owner != run.acting) {
            let active = match deps.plane.host.delegated_member_active(owner).await {
                Ok(active) => active,
                Err(error) => {
                    drop(admit);
                    tracing::warn!(
                        target: "neha::runs",
                        event = "run.owner_check.failed",
                        run_id = %run.id,
                        error_message = scrub_error(&error.to_string()).as_str(),
                        "the Bot owner check failed; keeping the Run queued"
                    );
                    if pumping_stopped(deps, self.stop) {
                        return PumpFlow::Return;
                    }
                    if !self.retry_backoff.wait(self.stop, self.wake).await {
                        return PumpFlow::Return;
                    }
                    return PumpFlow::Continue;
                }
            };
            if !active {
                drop(admit);
                if !fail_queued_run_retrying(
                    deps,
                    &run,
                    "the Bot owner's Account is disabled or has left the Space",
                    self.stop,
                    self.wake,
                )
                .await
                {
                    return PumpFlow::Return;
                }
                self.retry_backoff.reset();
                wake_child_slot(deps, bot, run.chat, run.thread_id, lane);
                if lane.is_main() {
                    settle_main_lane(deps, bot, run.chat, run.thread_id).await;
                }
                return PumpFlow::Continue;
            }
        }
        let mut max_subagents = None;
        if lane.is_main() {
            let (thread_busy, max_main) = deps
                .plane
                .state
                .read()
                .ok()
                .map(|state| {
                    let busy = deps
                        .plane
                        .runs
                        .active_run_for_thread(&state, bot, run.chat, run.thread_id)
                        .is_some_and(|active| active != run.id);
                    let max_main = deps
                        .plane
                        .automation
                        .effective_limits(&state)
                        .max_concurrent_runs_per_bot as usize;
                    (busy, max_main)
                })
                .unwrap_or((
                    false,
                    deps.plane
                        .automation
                        .resolved_base_limits()
                        .max_concurrent_runs_per_bot as usize,
                ));
            if thread_busy || deps.plane.runs.executing_main_count(bot, Some(run.id)) >= max_main {
                // Another Run holds this Thread or the last Main concurrency
                // slot; keep this Run queued until it finishes or waits.
                drop(admit);
                return PumpFlow::Park;
            }
        } else {
            let candidates = match deps.plane.store.reader().active_subagent_runs(bot).await {
                Ok(rows) => rows,
                Err(error) => {
                    deps.plane.host.store_error("active_subagent_runs");
                    tracing::warn!(
                        target: "neha::store",
                        event = "store.fail",
                        operation = "active_subagent_runs",
                        bot_id = %bot,
                        error_message = scrub_error(&error.to_string()).as_str(),
                        "cannot read active Subagent Runs for concurrency check"
                    );
                    drop(admit);
                    if pumping_stopped(deps, self.stop) {
                        return PumpFlow::Return;
                    }
                    if !self.retry_backoff.wait(self.stop, self.wake).await {
                        return PumpFlow::Return;
                    }
                    return PumpFlow::Continue;
                }
            };
            let (at_limit, max_subagents_now) = if let Ok(state) = deps.plane.state.read() {
                let max_subagents = deps
                    .plane
                    .automation
                    .effective_limits(&state)
                    .max_concurrent_subagents as usize;
                let active = candidates
                    .iter()
                    .filter(|entry| {
                        state.runs.get(&entry.run).is_some_and(|run| {
                            run.bot == bot
                                && run.subagent == Some(entry.subagent)
                                && run.status.is_active()
                                && run.status != RunStatus::Queued
                        })
                    })
                    .count();
                (active >= max_subagents, max_subagents)
            } else {
                (
                    false,
                    deps.plane
                        .automation
                        .resolved_base_limits()
                        .max_concurrent_subagents as usize,
                )
            };
            max_subagents = Some(max_subagents_now);
            if at_limit {
                // Another lane won the last slot while this one waited for
                // admit. Keep this Run queued; the next child end wakes the
                // lane.
                drop(admit);
                return PumpFlow::Park;
            }
        }
        #[cfg(feature = "test-support")]
        pause_before_start(bot).await;
        // A Provider commit takes this lock too. The snapshot and the recorded
        // start therefore see one state, while a slow Provider read holds only
        // provider_writes.
        let commit = deps.plane.locks.provider_commit().await;
        let record = deps.plane.store.record();
        let pending = match resume_pending_with_billing(
            Some(record.as_ref()),
            &deps.plane.state,
            deps.model.as_ref(),
            deps.plane.quota.as_ref(),
            deps.plane.expiry.clock().now(),
            &run,
        )
        .await
        {
            Ok(pending) => pending,
            Err(error) => {
                drop(commit);
                drop(admit);
                if recoverable_prepare_failure(&error) && !deps.is_closed() {
                    tracing::warn!(
                        target: "neha::runs",
                        event = "run.prepare_retry",
                        run_id = %run.id,
                        error = %error,
                        "a queued Run could not be prepared; retrying"
                    );
                    if pumping_stopped(deps, self.stop) {
                        return PumpFlow::Return;
                    }
                    if !self.retry_backoff.wait(self.stop, self.wake).await {
                        return PumpFlow::Return;
                    }
                    return PumpFlow::Continue;
                }
                let reason = error.to_string();
                if !fail_queued_run_retrying(deps, &run, &reason, self.stop, self.wake).await {
                    return PumpFlow::Return;
                }
                self.retry_backoff.reset();
                wake_child_slot(deps, bot, run.chat, run.thread_id, lane);
                if lane.is_main() {
                    settle_main_lane(deps, bot, run.chat, run.thread_id).await;
                }
                return PumpFlow::Continue;
            }
        };
        // A revoke may land between selecting this run and recording its start.
        // Take the same gate the revoke holds and re-check the channel under
        // it: revocation wins leaves the run queued instead of starting and
        // failing it after the owner already saw success.
        let revoking = deps.plane.links.lock_revocations().await;
        let still_online = deps.plane.state.read().is_ok_and(|state| {
            queued_run_can_start(&state, deps.plane.links.as_ref(), &run, pending.bot.id)
        });
        if !still_online {
            drop(commit);
            drop(revoking);
            drop(admit);
            if let Lane::Main(chat, thread) = lane {
                deps.plane
                    .runs
                    .wake_queued_mains(deps, bot, Some((chat, thread)));
            }
            return PumpFlow::Continue;
        }
        let active = match deps
            .plane
            .host
            .delegated_member_active(pending.acting)
            .await
        {
            Ok(active) => active,
            Err(error) => {
                drop(commit);
                drop(revoking);
                drop(admit);
                tracing::warn!(
                    target: "neha::runs",
                    event = "run.membership_check.failed",
                    run_id = %run.id,
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "the Membership check failed; keeping the Run queued"
                );
                if pumping_stopped(deps, self.stop) {
                    return PumpFlow::Return;
                }
                if !self.retry_backoff.wait(self.stop, self.wake).await {
                    return PumpFlow::Return;
                }
                return PumpFlow::Continue;
            }
        };
        if !active {
            drop(commit);
            drop(revoking);
            drop(admit);
            if !fail_queued_run_retrying(
                deps,
                &run,
                "the acting User is no longer active in this Space",
                self.stop,
                self.wake,
            )
            .await
            {
                return PumpFlow::Return;
            }
            self.retry_backoff.reset();
            wake_child_slot(deps, bot, run.chat, run.thread_id, lane);
            if lane.is_main() {
                settle_main_lane(deps, bot, run.chat, run.thread_id).await;
            }
            return PumpFlow::Continue;
        }
        // A historical record pinned a configured folder when its owner set it,
        // and a missing folder is the Computer's to report; only the directory
        // the User named for this Run is refused here.
        let directory_refusal = if pending.cwd_configured {
            None
        } else {
            working_directory_refusal(
                &deps.plane.state,
                deps.plane.links.as_ref(),
                pending.computer,
                pending.cwd.as_deref(),
            )
        };
        if let Some(reason) = directory_refusal {
            drop(commit);
            drop(revoking);
            drop(admit);
            if !fail_queued_run_retrying(deps, &run, &reason, self.stop, self.wake).await {
                return PumpFlow::Return;
            }
            self.retry_backoff.reset();
            wake_child_slot(deps, bot, run.chat, run.thread_id, lane);
            if lane.is_main() {
                settle_main_lane(deps, bot, run.chat, run.thread_id).await;
            }
            return PumpFlow::Continue;
        }
        let dispatch_attempt = if lane.is_main() {
            DispatchAttempt::Proceed
        } else {
            deps.plane.runs.try_begin_subagent_dispatch(
                bot,
                run.id,
                &pending.provider.id.to_string(),
                &pending.model.name,
                max_subagents.unwrap_or(neha::config::DEFAULT_MAX_CONCURRENT_SUBAGENTS as usize),
            )
        };
        if let DispatchAttempt::Wait { generation, until } = dispatch_attempt {
            drop(commit);
            drop(revoking);
            drop(admit);
            drop(pending);
            let (_cancel_hold, mut cancel) = deps.plane.runs.hold_cancel(run.id);
            let still_queued = deps.plane.state.read().is_ok_and(|state| {
                state
                    .runs
                    .get(&run.id)
                    .is_some_and(|current| current.status == RunStatus::Queued)
            });
            if !still_queued {
                return PumpFlow::Continue;
            }
            if !deps
                .plane
                .runs
                .wait_subagent_dispatch(self.stop, &mut cancel, generation, until)
                .await
            {
                return PumpFlow::Return;
            }
            return PumpFlow::Continue;
        }
        let mut unstarted_dispatch =
            UnstartedSubagentDispatch::new(&deps.plane.runs, run.id, !lane.is_main());
        // The drain gate makes this check and the execution count atomic with
        // `begin_drain`: no Run starts after it returns.
        let Some(_drain_work) = deps.plane.runs.begin_work() else {
            drop(commit);
            drop(revoking);
            drop(admit);
            return PumpFlow::Continue;
        };
        // The cancellation channel exists before `RunStarted` is recorded, so
        // a stop that lands right after the start reaches the execution
        // instead of missing it.
        let (_cancel_hold, _cancel) = deps.plane.runs.hold_cancel(pending.run);
        let active_run = match start_run(
            &deps.plane.store,
            &deps.plane.state,
            &deps.plane.events,
            &pending,
            &deps.plane.runs,
            deps.plane.host.as_ref(),
            &deps.plane.expiry,
            &deps.plane.automation,
        )
        .await
        {
            // The run was stopped before it could start; the pump keeps working
            // the queue behind it.
            Ok(StartRunOutcome::NotQueued) => {
                unstarted_dispatch.disarm();
                drop(commit);
                drop(revoking);
                drop(admit);
                if !lane.is_main() {
                    deps.plane.runs.note_subagent_settled(run.id);
                }
                if lane.is_main() {
                    settle_main_lane(deps, bot, run.chat, run.thread_id).await;
                }
                return PumpFlow::Continue;
            }
            // Another Run holds this Thread or the last concurrency slot under
            // the Bot's gate; park until a Main lane releases the slot.
            Ok(StartRunOutcome::AtLimit) => {
                drop(commit);
                drop(revoking);
                drop(admit);
                return PumpFlow::Park;
            }
            Ok(StartRunOutcome::Started(active_run)) => {
                unstarted_dispatch.disarm();
                active_run
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::runs",
                    event = "run.start_retry",
                    run_id = %pending.run,
                    error = %error,
                    "a queued Run could not start; it stays queued for retry"
                );
                drop(commit);
                drop(revoking);
                drop(admit);
                drop(unstarted_dispatch);
                if pumping_stopped(deps, self.stop) {
                    return PumpFlow::Return;
                }
                if !wait_for_start_retry(&mut self.retry_backoff, self.stop, self.wake, _drain_work)
                    .await
                {
                    return PumpFlow::Return;
                }
                return PumpFlow::Continue;
            }
        };
        // `admit` is released before the Run executes: the guard is owned by
        // this step, so the compiler keeps the lock's release before
        // `finish_run` on every path out of the start.
        drop(commit);
        drop(revoking);
        drop(admit);
        *self.started_run = true;
        self.retry_backoff.reset();
        #[cfg(any(test, feature = "test-support"))]
        maybe_panic_after_start(bot);
        let started_at = deps.plane.runs.monotonic_now();
        let run_span = tracing::info_span!(
            target: "neha::runs",
            "run",
            run_id = %pending.run,
            bot_id = %pending.bot.id,
            chat_id = %pending.chat.id(),
            resumed = false,
            otel.kind = "internal",
        );
        run_span.in_scope(|| {
            tracing::info!(
                target: "neha::runs",
                event = "run.start",
                run_id = %pending.run,
                bot_id = %pending.bot.id,
                chat_id = %pending.chat.id(),
                resumed = false,
                "a run started"
            );
        });
        let outcome = {
            #[cfg(any(test, feature = "test-support"))]
            if let Some(error) = take_execution_failure(bot) {
                Err(error)
            } else if pending.quiet {
                deps.plane
                    .executor
                    .finish_quiet_run(deps, pending)
                    .instrument(run_span.clone())
                    .await
            } else {
                deps.plane
                    .executor
                    .finish_run(deps, pending)
                    .instrument(run_span.clone())
                    .await
            }
            #[cfg(not(any(test, feature = "test-support")))]
            if pending.quiet {
                deps.plane
                    .executor
                    .finish_quiet_run(deps, pending)
                    .instrument(run_span.clone())
                    .await
            } else {
                deps.plane
                    .executor
                    .finish_run(deps, pending)
                    .instrument(run_span.clone())
                    .await
            }
        };
        self.settle_finished_run(&run, started_at, &run_span, false, outcome, active_run)
            .await
    }

    /// Settles one finished Run execution shared by the resumed and queued
    /// paths: terminal logs, a stranded steer, delivery wake, slot release,
    /// and the error path.
    #[allow(clippy::too_many_arguments)]
    async fn settle_finished_run(
        &mut self,
        run: &RunView,
        started_at: std::time::Instant,
        run_span: &tracing::Span,
        resumed: bool,
        outcome: Result<crate::run::Finished, BotError>,
        active_run: ActiveRunGuard<'_>,
    ) -> PumpFlow {
        let deps = self.deps;
        let bot = self.bot;
        let lane = self.lane;
        if !lane.is_main() {
            deps.plane.runs.note_subagent_settled(run.id);
        }
        match outcome {
            Ok(crate::run::Finished::Completed(_)) => {
                log_run_finish(deps, run, started_at, run_span);
            }
            Ok(crate::run::Finished::Waiting) => {
                resume_if_free(deps, run.id).await;
                log_run_finish(deps, run, started_at, run_span);
            }
            // The stop command already recorded the end.
            Ok(crate::run::Finished::Cancelled) => {
                log_run_finish(deps, run, started_at, run_span);
            }
            // The Pod is draining: the Run keeps its place in the record, and
            // its new owner resumes it.
            Ok(crate::run::Finished::Draining) => {
                log_run_finish(deps, run, started_at, run_span);
            }
            // The execution loop continues a steered run before returning;
            // recover it here rather than leave a live Run with no pump
            // working it.
            Ok(crate::run::Finished::SteersPending) => {
                run_span.in_scope(|| {
                    tracing::error!(
                        target: "neha::runs",
                        event = "run.steer.stranded",
                        run_id = %run.id,
                        resumed,
                        "a steered run returned without continuing"
                    );
                });
                if let Ok(mut state) = deps.plane.state.write() {
                    state.mark_recovered(run.id);
                }
                deps.plane.runs.enqueue_deps(deps, bot);
            }
            Err(error) => {
                drop(active_run);
                deps.plane.runs.release_first_use_for_run(run.id);
                // The run stays in the record until its terminal failure is
                // written below; the next start reports a missing write.
                run_span.in_scope(|| {
                    let elapsed = deps
                        .plane
                        .runs
                        .monotonic_now()
                        .saturating_duration_since(started_at);
                    let duration_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
                    if resumed {
                        tracing::error!(
                            target: "neha::runs",
                            event = "run.fail",
                            run_id = %run.id,
                            resumed = true,
                            error_kind = ?error.code(),
                            duration_ms,
                            "a resumed run could not finish"
                        );
                    } else {
                        tracing::error!(
                            target: "neha::runs",
                            event = "run.fail",
                            run_id = %run.id,
                            error_kind = ?error.code(),
                            duration_ms,
                            "a run could not finish"
                        );
                    }
                });
                // A failed execution must not leave the Run `Running` until
                // the stale sweep: record its terminal failure first, then let
                // the queue move on to the work behind it.
                let recorded =
                    fail_execution_error_retrying(deps, run, &error, self.stop, self.wake).await;
                if recorded
                    && !lane.is_main()
                    && let Err(delivery_error) = enqueue_delivery(deps, bot, run).await
                {
                    tracing::warn!(
                        target: "neha::runs",
                        event = "subagent.delivery.fail",
                        run_id = %run.id,
                        error = %delivery_error,
                        "a failed Subagent could not wake its parent"
                    );
                }
                if !lane.is_main() {
                    // This lane gave up its execution place whether or not
                    // the failure reached the record: the parent that waits
                    // on this Subagent and the siblings queued behind its
                    // slot must not wait for a wake that never comes.
                    deps.plane
                        .runs
                        .wake_main(deps, bot, run.chat, run.thread_id);
                    deps.plane.runs.reconcile_deliveries_for_bot(deps, bot);
                    deps.plane
                        .runs
                        .wake_queued_subagents(deps, bot, run.subagent);
                }
                if !recorded {
                    return PumpFlow::Return;
                }
                if lane.is_main() {
                    // The settled Run released a concurrency slot and its
                    // container's scheduling slot, as any other settled Run does.
                    settle_main_lane(deps, bot, run.chat, run.thread_id).await;
                }
                self.retry_backoff.reset();
                return PumpFlow::Continue;
            }
        }
        release_first_use_if_terminal(deps, run.id);
        drop(active_run);
        if !lane.is_main()
            && let Err(error) = enqueue_delivery(deps, bot, run).await
        {
            tracing::warn!(
                target: "neha::runs",
                event = "subagent.delivery.fail",
                run_id = %run.id,
                error = %error,
                "a finished Subagent could not wake its parent"
            );
            deps.plane.runs.reconcile_deliveries_for_bot(deps, bot);
        }
        // A settled or waiting Run releases a Main concurrency slot and its
        // container's scheduling slot.
        if lane.is_main() {
            settle_main_lane(deps, bot, run.chat, run.thread_id).await;
        }
        self.retry_backoff.reset();
        PumpFlow::Continue
    }
}

/// Whether a Run's end was recorded while the pump was about to continue it.
///
/// A stop records the end under the Bot's gate and then signals the Run's
/// cancellation channel. Either fact means the Run already ended, and a
/// resume that started now would only wait out work the User stopped.
pub(super) fn run_ended_before_execution(deps: &RunDeps, run: Id, cancel: &RunCancel) -> bool {
    cancel.is_cancelled()
        || !deps.plane.state.read().is_ok_and(|state| {
            state
                .runs
                .get(&run)
                .is_some_and(|run| run.status.is_active())
        })
}

/// Runs one resumed Run's execution, or the failure a test injected for it.
///
/// The resume's future holds a finished Run's record reads; boxing it keeps
/// the pump's poll frame small.
pub(super) async fn resume_outcome(
    deps: &RunDeps,
    bot: Id,
    run: &RunView,
    recovering: bool,
    run_span: &tracing::Span,
) -> Result<crate::run::Finished, BotError> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(error) = take_execution_failure(bot) {
        return Err(error);
    }
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = bot;
    Box::pin(deps.plane.executor.resume_run(deps, run, recovering))
        .instrument(run_span.clone())
        .await
}

/// Records the end of a run, with the usage the record now holds.
pub(super) fn log_run_finish(
    deps: &RunDeps,
    run: &RunView,
    started: std::time::Instant,
    span: &tracing::Span,
) {
    let (outcome, usage) = deps
        .plane
        .state
        .read()
        .ok()
        .and_then(|state| state.runs.get(&run.id).cloned())
        .map_or(("unknown", None), |record| {
            let outcome = match record.status {
                RunStatus::Succeeded => "succeeded",
                RunStatus::Failed => "failed",
                RunStatus::Waiting => "waiting",
                RunStatus::Running => "running",
                RunStatus::Queued => "queued",
                RunStatus::Cancelled => "cancelled",
            };
            (outcome, record.usage)
        });
    let elapsed = deps
        .plane
        .runs
        .monotonic_now()
        .saturating_duration_since(started);
    let duration_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    span.in_scope(|| match usage {
        Some(usage) => tracing::info!(
            target: "neha::runs",
            event = "run.finish",
            run_id = %run.id,
            bot_id = %run.bot,
            chat_id = %run.chat,
            outcome,
            duration_ms,
            input_tokens = usage.uncached_input,
            cache_read_tokens = usage.cache_read,
            output_tokens = usage.output,
            reasoning_tokens = usage.reasoning,
            "a run finished"
        ),
        None => tracing::info!(
            target: "neha::runs",
            event = "run.finish",
            run_id = %run.id,
            bot_id = %run.bot,
            chat_id = %run.chat,
            outcome,
            duration_ms,
            "a run finished"
        ),
    });
}

/// The work one turn of a pump does.
pub(super) enum Work {
    /// Continue a run ready to resume after a settled wait or interruption.
    Resume(RunView),
    /// Fail a run whose approval was denied.
    Deny(RunView),
    /// Start the earliest queued run.
    Queued(RunView),
}

/// Returns the earliest resumable or recovering run of a Bot whose Computer is
/// online.
pub(super) fn next_resumable(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    bot: Id,
    lane: Lane,
    wait_rows: &LaneWaitRows,
) -> Option<RunView> {
    state
        .runs
        .values()
        .filter(|run| {
            run.bot == bot
                && lane.holds(run)
                && neha_record::state::waits::ready_to_resume_with(
                    state,
                    run,
                    wait_rows.approval(run.id),
                    wait_rows.vault_requests(run.id),
                )
        })
        .filter(|run| {
            resumable_can_start_with(
                state,
                links,
                run,
                wait_rows.approval(run.id),
                wait_rows.vault_requests(run.id),
            )
        })
        .min_by_key(|run| run.seq)
        .cloned()
}

/// Returns whether one Run needs the startup reconnect grace and stagger.
///
/// A runtime `RunResumed` (such as a screen hand-back) marks the Run recovered
/// without entering the startup-recovered set; it resumes immediately instead
/// of waiting for startup-only grace or drawing a startup stagger slot.
pub(super) fn needs_startup_recovery_wait(
    state: &neha_record::state::State,
    run: &RunView,
) -> bool {
    state.is_recovering(run) && state.is_startup_recovered(run.id)
}

/// Returns the Local Computers one recovering Run may wait for: the Computer
/// of its most recent unfinished or restart-closed Action (falling back to its
/// Home), followed by a different Local Home Computer.
pub(super) fn restart_grace_targets(state: &neha_record::state::State, run: &RunView) -> Vec<Id> {
    let Some(home) = run
        .computer
        .or_else(|| state.bots.get(&run.bot).map(|bot| bot.computer))
    else {
        return Vec::new();
    };
    let action_target = run
        .actions
        .iter()
        .rev()
        .find(|action| !action.finished || is_restart_recovered_unknown(action))
        .and_then(|action| action.computer)
        .unwrap_or(home);
    let mut targets = Vec::new();
    for target in [action_target, home] {
        if targets.contains(&target) {
            continue;
        }
        if state
            .computers
            .get(&target)
            .is_some_and(|computer| computer.kind == "local")
        {
            targets.push(target);
        }
    }
    targets
}

/// Waits for one recovering Run's offline Local Computer to reconnect until
/// this Space's shared startup deadline.
///
/// The wait wakes as soon as the Computer's link comes online, or immediately
/// when the Run is cancelled or the Space stops or begins draining. The caller
/// holds neither the Bot's gate nor a work slot while waiting. A link port
/// that publishes no change stream skips the wait instead of sleeping.
pub(super) async fn wait_for_local_reconnect(
    runs: &RunQueue,
    links: &dyn BotLinksPort,
    computer: Id,
    closed: impl Fn() -> bool,
    cancel: &mut RunCancel,
) {
    let deadline = runs.startup_reconnect_deadline();
    let clock = Arc::clone(&runs.clock);
    if links.online(computer)
        || closed()
        || cancel.is_cancelled()
        || clock.monotonic_now() >= deadline
    {
        return;
    }
    let Some(mut online) = links.online_changes() else {
        return;
    };
    let mut online_open = true;
    let mut stop = runs.stop_changes();
    let mut drain = runs.drain_changes();
    if *stop.borrow() || *drain.borrow() {
        return;
    }
    let sleep = clock.sleep_until_monotonic(deadline);
    tokio::pin!(sleep);
    loop {
        if links.online(computer)
            || closed()
            || cancel.is_cancelled()
            || clock.monotonic_now() >= deadline
        {
            return;
        }
        if *stop.borrow() || *drain.borrow() {
            return;
        }
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => return,
            _ = drain.wait_for(|draining| *draining) => return,
            _ = cancel.cancelled() => return,
            _ = &mut sleep => return,
            changed = recv_online(&mut online), if online_open => {
                match changed {
                    Ok(id) if id == computer && links.online(computer) => return,
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => online_open = false,
                }
            }
        }
    }
}

async fn recv_online(
    receiver: &mut broadcast::Receiver<Id>,
) -> Result<Id, broadcast::error::RecvError> {
    receiver.recv().await
}

/// Waits out one recovered Run's stagger delay, ending early on cancel, stop,
/// or drain.
async fn wait_for_resume_jitter(
    runs: &RunQueue,
    delay: Duration,
    closed: impl Fn() -> bool,
    cancel: &mut RunCancel,
) {
    if delay.is_zero() || closed() || cancel.is_cancelled() {
        return;
    }
    let mut stop = runs.stop_changes();
    let mut drain = runs.drain_changes();
    if *stop.borrow() || *drain.borrow() {
        return;
    }
    let sleep = runs.clock.sleep(delay);
    tokio::pin!(sleep);
    tokio::select! {
        biased;
        _ = stop.wait_for(|stopped| *stopped) => {}
        _ = drain.wait_for(|draining| *draining) => {}
        _ = cancel.cancelled() => {}
        _ = &mut sleep => {}
    }
}

/// Whether one Computer is ready for a Computer Action.
///
/// A reset holds every Run. A Local Computer that is offline holds only the
/// work that needs its channel; a purely textual Run never asks here.
pub fn computer_ready(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    computer: Id,
) -> bool {
    computer_ready_with_reset(
        state,
        links,
        &|computer| links.computer_resetting(computer),
        computer,
    )
}

/// Whether one Computer is ready when its reset gate comes from a caller's
/// port rather than the link table.
pub fn computer_ready_with_reset(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    resetting: &dyn Fn(Id) -> bool,
    computer: Id,
) -> bool {
    if resetting(computer) {
        return false;
    }
    !state
        .computers
        .get(&computer)
        .is_some_and(|view| view.kind == "local")
        || links.online(computer)
}

/// Whether the earliest queued Run of a Bot may start now.
///
/// Only a reset, Local Automation whose machine is offline, or a Local
/// resume that would verify an approved Computer Action / unfinished
/// `write_file` holds the queue. Every other interactive Run starts its Model
/// turn without a Computer.
pub(super) fn queued_run_can_start(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    run: &RunView,
    bot: Id,
) -> bool {
    let Some(home) = run
        .computer
        .or_else(|| state.bots.get(&bot).map(|bot| bot.computer))
    else {
        return false;
    };
    if links.computer_resetting(home) {
        return false;
    }
    run.origin != neha::record::RunOrigin::Automation || computer_ready(state, links, home)
}

/// Hot-state readiness pre-check for a parked `Running` lane before SQL wait
/// rows are read. Mirrors the home-Computer check in `resumable_can_start_with`.
pub(super) fn parked_running_may_start(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    run: &RunView,
) -> bool {
    if state.is_final_recovered(run.id) {
        return true;
    }
    let Some(home) = run
        .computer
        .or_else(|| state.bots.get(&run.bot).map(|bot| bot.computer))
    else {
        return true;
    };
    if links.computer_resetting(home) {
        return false;
    }
    run.origin != RunOrigin::Automation || computer_ready(state, links, home)
}

/// Whether a resumable Run must wait for its offline Local Computer.
///
/// The target is the Computer the recorded Approval or unfinished Action
/// names, not the Run's Home: a granted Local action approved while the Home
/// was online must still wait for its own machine. A transfer checks both
/// ends. MCP tools are never Computer actions, even when a server names one
/// `shell` or `write_file`.
#[cfg(test)]
pub(super) fn resumable_can_start(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    run: &RunView,
    latest_approval: Option<&neha_record::state::ApprovalView>,
) -> bool {
    // Hot State keeps no Vault requests; production passes SQL-loaded rows to
    // `resumable_can_start_with`.
    let vault_requests: Vec<neha_record::state::VaultRequestView> = Vec::new();
    resumable_can_start_with(state, links, run, latest_approval, &vault_requests)
}

pub(super) fn resumable_can_start_with(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    run: &RunView,
    latest_approval: Option<&neha_record::state::ApprovalView>,
    vault_requests: &[neha_record::state::VaultRequestView],
) -> bool {
    if state.is_final_recovered(run.id) {
        return true;
    }
    let Some(bot) = state.bots.get(&run.bot) else {
        return true;
    };
    let home = run.computer.unwrap_or(bot.computer);
    if links.computer_resetting(home) {
        return false;
    }
    if run.origin == neha::record::RunOrigin::Automation
        && state
            .computers
            .get(&home)
            .is_some_and(|view| view.kind == "local")
        && !links.online(home)
    {
        return false;
    }
    let mut targets: Vec<Id> = Vec::new();
    match neha_record::state::waits::classify_resume_with(
        state,
        run,
        latest_approval,
        vault_requests,
    ) {
        Some(neha_record::state::waits::ResumeKind::Resumable(
            neha_record::state::waits::ResumableWait::Approval(approval),
        )) => {
            let Some(view) = latest_approval.filter(|view| view.approval == approval) else {
                return true;
            };
            // A denied, expired, or skipped card never runs the action.
            if view.expired || view.decided == Some(false) || view.handoff {
                return true;
            }
            if view.server.is_some() || !crate::computer_access::is_computer_action_tool(&view.tool)
            {
                return true;
            }
            targets.push(view.computer);
            if view.tool == neha_loop::tools::TRANSFER_FILE {
                // The source is the Computer the card resolved, so a rename
                // between the answer and the resume cannot swap it for another
                // machine here and quiet a readiness check the dispatch will
                // then act on. Only a card written before the source was
                // recorded reads the name the call carries.
                let source = match view.transfer_from {
                    // A source the Run may no longer reach — a missing
                    // Computer, a revoked Grant, a Group Chat, or a Bot that
                    // changed hands — is answered by the resume path, so a
                    // revoked source never holds the queue for a channel that
                    // will not come back.
                    Some(source) => {
                        crate::computer_access::resolve_run_computer_use(state, run, bot, source)
                            .ok()
                            .map(|_| source)
                    }
                    None => {
                        let named = view
                            .arguments
                            .get("from_computer")
                            .and_then(|value| value.as_str());
                        crate::computer_access::resolve_named_computer(state, run, bot, named).ok()
                    }
                };
                match source {
                    Some(source) => targets.push(source),
                    // A revoked or missing source is refused by the normal
                    // resume path with a readable answer, not held forever.
                    None => return true,
                }
            }
        }
        Some(neha_record::state::waits::ResumeKind::Recovering) => {
            let Some(action) = run.actions.iter().find(|action| {
                !action.finished && action.tool == "write_file" && action.server.is_none()
            }) else {
                return true;
            };
            targets.push(action.computer.unwrap_or(home));
        }
        _ => return true,
    }
    targets
        .into_iter()
        .all(|target| computer_ready(state, links, target))
}

/// Returns whether the earliest queued run may start now.
///
/// Only a reset, Local Automation whose computer is offline, or a Local
/// resume that would verify an approved Computer Action / unfinished
/// `write_file` holds the queue. Every other interactive Run starts its Model
/// turn without a Computer.
///
/// The projection names the lane's earliest queued Run; Hot stays the authority
/// for its current fields, so a projection that races a commit can only make
/// this pass skip work that the next wake heals.
pub(super) fn next_queued(
    state: &neha_record::state::State,
    bot: Id,
    links: &dyn BotLinksPort,
    lane: Lane,
    lane_runs: &LaneRuns,
) -> Option<RunView> {
    if let Lane::Subagent(subagent) = lane
        && lane_runs.active_run.is_some_and(|active_id| {
            state.runs.get(&active_id).is_some_and(|run| {
                run.bot == bot
                    && run.subagent == Some(subagent)
                    && run.status.is_active()
                    && run.status != RunStatus::Queued
            })
        })
    {
        // The follow-up waits for its own Subagent's earlier Run to end; the
        // child never works two turns at once.
        return None;
    }
    let projected = lane_runs.queued?;
    let run = state.runs.get(&projected)?;
    if run.bot != bot || run.status != RunStatus::Queued || !lane.holds(run) {
        return None;
    }
    if run.origin == RunOrigin::ProcessEvent && waiting_process_event_in_container(state, run) {
        // A ProcessEvent Run in this container is already waiting (for example
        // on an unattended approval card). Defer newer ProcessEvent wakes until
        // it settles so two wakes do not race or post duplicate replies, while
        // still letting non-ProcessEvent Runs (such as User messages) proceed.
        return state
            .runs
            .values()
            .filter(|other| {
                other.bot == bot
                    && other.status == RunStatus::Queued
                    && lane.holds(other)
                    && !(other.origin == RunOrigin::ProcessEvent
                        && waiting_process_event_in_container(state, other))
                    && queued_run_can_start(state, links, other, bot)
            })
            .min_by_key(|other| other.seq)
            .cloned();
    }
    let run = run.clone();
    if !queued_run_can_start(state, links, &run, bot) {
        return None;
    }

    Some(run)
}

/// Whether another `ProcessEvent` Run in the same `(bot, chat, thread, acting)`
/// container is currently `Waiting`.
pub(super) fn waiting_process_event_in_container(
    state: &neha_record::state::State,
    candidate: &RunView,
) -> bool {
    state.runs.values().any(|other| {
        other.id != candidate.id
            && other.bot == candidate.bot
            && other.chat == candidate.chat
            && other.thread_id == candidate.thread_id
            && other.acting == candidate.acting
            && other.origin == RunOrigin::ProcessEvent
            && other.status == RunStatus::Waiting
    })
}

/// Whether a queued `ProcessEvent` Run has been superseded before starting.
///
/// Two cases supersede a queued wake without spending a Model turn:
/// 1. A soft silence-watch wake for a session that already has a newer queued
///    `ProcessEvent` Run (for example its terminal exit wake) in the same
///    `(bot, chat, thread, acting)` container.
/// 2. A non-user-stopped wake for a session whose terminal exit was already
///    collected (streams at end) or explicitly stopped by a foreground Run.
pub(super) fn process_event_run_is_superseded(plane: &PlaneHolder, run: &RunView) -> bool {
    let Some(session_id) = crate::run::process_wake::wake_session_id(run.input.as_deref()) else {
        return false;
    };
    if !crate::run::process_wake::is_user_stop_wake_input(run.input.as_deref())
        && plane
            .process_sessions()
            .is_exit_wake_consumed_for_session(session_id)
    {
        return true;
    }
    if !crate::run::process_wake::is_watch_wake_input(run.input.as_deref()) {
        return false;
    }
    plane
        .state
        .read()
        .is_ok_and(|state| watch_superseded_in_state(&state, run, session_id))
}

/// Whether a queued silence-watch wake for `session_id` has a newer queued
/// `ProcessEvent` Run for the same session in the same container.
pub(super) fn watch_superseded_in_state(
    state: &neha_record::state::State,
    run: &RunView,
    session_id: &str,
) -> bool {
    if !crate::run::process_wake::is_watch_wake_input(run.input.as_deref()) {
        return false;
    }
    state.runs.values().any(|other| {
        other.id != run.id
            && other.seq > run.seq
            && other.bot == run.bot
            && other.chat == run.chat
            && other.thread_id == run.thread_id
            && other.acting == run.acting
            && other.origin == RunOrigin::ProcessEvent
            && other.status == RunStatus::Queued
            && crate::run::process_wake::wake_session_id(other.input.as_deref()) == Some(session_id)
    })
}

/// Finishes a superseded queued `ProcessEvent` Run silently without calling
/// the Model, retrying recoverable record failures while the Space stays open.
pub(super) async fn settle_superseded_process_event_retrying(
    deps: &RunDeps,
    run: &RunView,
    stop: &mut watch::Receiver<bool>,
    wake: &Notify,
) -> bool {
    let mut backoff = deps.plane.runs.retry_backoff();
    loop {
        match settle_superseded_process_event(deps, run).await {
            Ok(()) => return true,
            Err(error) => {
                deps.plane
                    .host
                    .store_error("settle_superseded_process_event");
                tracing::warn!(
                    target: "neha::store",
                    event = "store.fail",
                    operation = "settle_superseded_process_event",
                    run_id = %run.id,
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "cannot settle superseded ProcessEvent run"
                );
                if !recoverable_record_failure(&error) || pumping_stopped(deps, stop) {
                    return false;
                }
                if !backoff.wait(stop, wake).await {
                    return false;
                }
                if pumping_stopped(deps, stop) {
                    return false;
                }
            }
        }
    }
}

/// Appends a silent `RunFinished(Succeeded)` for a still-queued `ProcessEvent`
/// Run that was superseded before starting.
pub(super) async fn settle_superseded_process_event(
    deps: &RunDeps,
    run: &RunView,
) -> Result<(), BotError> {
    let _gate = deps.plane.runs.gate(run.bot).await;
    let still_queued = {
        let state = deps
            .plane
            .state
            .read()
            .map_err(|_| BotError::internal("state lock"))?;
        state
            .runs
            .get(&run.id)
            .is_some_and(|view| view.status == RunStatus::Queued)
    };
    if !still_queued {
        return Ok(());
    }
    let finished = crate::run::finish_run(
        run.bot,
        run.acting,
        run.id,
        RunStatus::Succeeded,
        None,
        neha::usage::Usage::default(),
        None,
        run.tainted,
        run.external_taint,
        false,
    )
    .acting(run.acting);
    BotError::append(
        &deps.plane.store,
        Id::new(),
        format!("run.supersede:{}", run.id),
        vec![finished],
        None,
    )
    .await?;
    Ok(())
}

/// Orders Main wake lanes by each lane's earliest executable Run `seq`.
///
/// Ties break deterministically by `(chat, thread)` UUID, but the primary key
/// is always submission order so a smaller UUID cannot starve an older lane.
pub(super) fn lanes_by_earliest_seq(
    runs: impl IntoIterator<Item = ((Id, Option<Id>), neha::seq::Seq)>,
) -> Vec<(neha::seq::Seq, (Id, Option<Id>))> {
    let mut earliest = std::collections::BTreeMap::<(Id, Option<Id>), neha::seq::Seq>::new();
    for (lane, seq) in runs {
        earliest
            .entry(lane)
            .and_modify(|current| *current = (*current).min(seq))
            .or_insert(seq);
    }
    let mut ordered: Vec<(neha::seq::Seq, (Id, Option<Id>))> = earliest
        .into_iter()
        .map(|(lane, seq)| (seq, lane))
        .collect();
    ordered.sort_unstable();
    ordered
}

/// Main wake lanes split into confirmed queued work and parked resumable Runs.
#[derive(Default)]
pub(super) struct MainWakeLanes {
    /// Lanes with at least one currently startable queued Run, ordered by
    /// earliest Run `seq`.
    pub(super) confirmed: Vec<(Seq, (Id, Option<Id>))>,
    /// Lanes whose only candidate is a parked resumable Running Run, ordered
    /// by earliest Run `seq`.
    pub(super) parked: Vec<(Seq, (Id, Option<Id>))>,
    /// Parked Running Runs seen while collecting, for activity stamping.
    pub(super) parked_runs: Vec<Id>,
}

/// One Main lane `(chat, thread)`.
pub(super) type MainWakeLane = (Id, Option<Id>);

/// Queued Main Runs per lane, collected for one wake pass.
pub(super) type MainLaneQueuedRuns = std::collections::BTreeMap<MainWakeLane, Vec<(Seq, Id)>>;

/// Collects the Main lanes a wake pass may wake now.
///
/// Queued Runs that cannot start now (`queued_run_can_start` false, or a
/// ProcessEvent deferred behind a Waiting ProcessEvent in the same container)
/// and Waiting Runs are excluded so they never consume a wake slot. A lane
/// with startable queued work is confirmed; a lane with only a parked
/// resumable Running Run is unconfirmed because its SQL wait rows decide
/// whether it can resume.
pub(super) fn collect_main_wake_lanes(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    bot: Id,
    except: Option<(Id, Option<Id>)>,
    candidate_runs: impl IntoIterator<Item = (Id, (Id, Option<Id>))>,
    is_active_run: &dyn Fn(Id) -> bool,
) -> MainWakeLanes {
    let mut occupied = std::collections::BTreeSet::new();
    for run in state.runs.values() {
        if run.bot == bot
            && run.subagent.is_none()
            && run.status == RunStatus::Running
            && is_active_run(run.id)
        {
            occupied.insert((run.chat, run.thread_id));
        }
    }
    let mut queued_by_lane = MainLaneQueuedRuns::new();
    let mut parked = Vec::new();
    let mut parked_runs = Vec::new();
    for (run_id, lane) in candidate_runs {
        if Some(lane) == except || occupied.contains(&lane) {
            continue;
        }
        let Some(run) = state.runs.get(&run_id) else {
            continue;
        };
        if run.bot != bot || run.subagent.is_some() {
            continue;
        }
        match run.status {
            RunStatus::Queued => {
                queued_by_lane
                    .entry(lane)
                    .or_default()
                    .push((run.seq, run.id));
            }
            RunStatus::Running if !is_active_run(run.id) => {
                if parked_running_may_start(state, links, run) {
                    parked.push((lane, run.seq));
                }
                parked_runs.push(run.id);
            }
            _ => {}
        }
    }
    let mut confirmed = Vec::new();
    for (lane, mut runs) in queued_by_lane {
        runs.sort_unstable();
        let Some((earliest_seq, earliest_id)) = runs.first().copied() else {
            continue;
        };
        let Some(earliest) = state.runs.get(&earliest_id) else {
            continue;
        };
        let deferred_process_event = earliest.origin == RunOrigin::ProcessEvent
            && waiting_process_event_in_container(state, earliest);
        let startable_seq = if deferred_process_event {
            // `next_queued` falls back to another startable queued Run in the
            // same lane when the earliest ProcessEvent is deferred.
            runs.iter().skip(1).find_map(|(seq, id)| {
                let run = state.runs.get(id)?;
                let deferred = run.origin == RunOrigin::ProcessEvent
                    && waiting_process_event_in_container(state, run);
                (!deferred && queued_run_can_start(state, links, run, bot)).then_some(*seq)
            })
        } else if queued_run_can_start(state, links, earliest, bot) {
            Some(earliest_seq)
        } else {
            None
        };
        if let Some(seq) = startable_seq {
            confirmed.push((lane, seq));
        }
    }
    let mut confirmed_lanes = lanes_by_earliest_seq(confirmed);
    let mut confirmed_seq: std::collections::HashMap<(Id, Option<Id>), Seq> = confirmed_lanes
        .iter()
        .map(|(seq, lane)| (*lane, *seq))
        .collect();
    let mut parked_only = Vec::new();
    for (lane, seq) in parked {
        if let Some(current) = confirmed_seq.get_mut(&lane) {
            *current = (*current).min(seq);
        } else {
            parked_only.push((lane, seq));
        }
    }
    for (seq, lane) in &mut confirmed_lanes {
        *seq = confirmed_seq[lane];
    }
    confirmed_lanes.sort_unstable();
    MainWakeLanes {
        confirmed: confirmed_lanes,
        parked: lanes_by_earliest_seq(parked_only),
        parked_runs,
    }
}

/// Picks the lanes to wake in priority order: confirmed queued lanes first,
/// then parked resumable lanes when slots remain. Every parked lane is woken
/// once a slot is still open because Hot state alone cannot distinguish a
/// ready resume from one still waiting on SQL wait rows; each woken lane
/// re-checks the per-Bot concurrency cap under its own gate.
pub(super) fn selected_main_wake_lanes(
    lanes: MainWakeLanes,
    available_slots: usize,
) -> Vec<(Id, Option<Id>)> {
    let mut ordered = lanes.confirmed;
    ordered.truncate(available_slots);
    if ordered.len() < available_slots {
        ordered.extend(lanes.parked);
    }
    ordered.into_iter().map(|(_, lane)| lane).collect()
}

/// Returns the free Main wake slots, or `None` when the Bot is already full.
pub(super) fn main_wake_slots(limit: usize, executing: usize) -> Option<usize> {
    let available = limit.saturating_sub(executing);
    (available > 0).then_some(available)
}

/// Picks the lanes a cascade wake may try after the lanes in `attempted`
/// already used this cycle's wake attempts.
pub(super) fn cascade_main_wake_lanes(
    lanes: MainWakeLanes,
    available_slots: usize,
    attempted: &BTreeSet<MainWakeLane>,
) -> Vec<MainWakeLane> {
    let remaining = MainWakeLanes {
        confirmed: lanes
            .confirmed
            .into_iter()
            .filter(|(_, lane)| !attempted.contains(lane))
            .collect(),
        parked: lanes
            .parked
            .into_iter()
            .filter(|(_, lane)| !attempted.contains(lane))
            .collect(),
        parked_runs: lanes.parked_runs,
    };
    selected_main_wake_lanes(remaining, available_slots)
}
