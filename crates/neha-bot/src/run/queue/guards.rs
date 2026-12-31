use neha::id::Id;
use tokio::sync::{Notify, watch};

use neha_record::state::RunStatus;

use super::*;

/// One in-flight Run execution, counted by [`RunQueue::wait_for_drain`].
///
/// The guard is taken immediately before a Run starts or resumes and dropped
/// when its pump work returns, so a timed-out drain leaves the abort fallback
/// to [`RunQueue::shutdown`].
pub(super) struct DrainWork<'a> {
    pub(super) runs: &'a RunQueue,
}

impl Drop for DrainWork<'_> {
    fn drop(&mut self) {
        self.runs.end_work();
    }
}

/// Releases the drain gate and waits before retrying a failed start.
///
/// A failed start holds no Run, so the gate is released before the backoff
/// sleep; otherwise a graceful stop or drain waits out the retry delay as if a
/// Run were still executing.
pub(super) async fn wait_for_start_retry(
    backoff: &mut RetryBackoff,
    stop: &mut watch::Receiver<bool>,
    wake: &Notify,
    drain_work: DrainWork<'_>,
) -> bool {
    drop(drain_work);
    backoff.wait(stop, wake).await
}

/// Holds one Bot lane's active-Run marker until its pump leaves the Run.
///
/// Dropping the guard clears the marker only while it still names this Run,
/// so a pump that panics or a later Run never inherits a finished Run's
/// marker.
pub struct ActiveRunGuard<'a> {
    pub(super) runs: &'a RunQueue,
    pub(super) bot: Id,
    pub(super) lane: Lane,
    pub(super) run: Id,
    pub(super) settle_dispatch: bool,
}

impl ActiveRunGuard<'_> {
    /// Arms Subagent dispatch settlement on drop once `RunStarted` has
    /// committed, transferring cleanup ownership from `UnstartedSubagentDispatch`.
    pub(crate) fn arm_subagent_settle(&mut self) {
        self.settle_dispatch = !self.lane.is_main();
    }
}

impl Drop for ActiveRunGuard<'_> {
    fn drop(&mut self) {
        self.runs.clear_active(self.bot, self.lane, self.run);
        if self.settle_dispatch {
            self.runs.note_subagent_settled(self.run);
        }
    }
}

/// Releases an unstarted Subagent's dispatch reservation if the pump returns,
/// unwinds, or is aborted between `try_begin_subagent_dispatch` and
/// `StartRunOutcome::Started`.
pub(super) struct UnstartedSubagentDispatch<'a> {
    runs: &'a RunQueue,
    run: Id,
    armed: bool,
}

impl<'a> UnstartedSubagentDispatch<'a> {
    pub(super) fn new(runs: &'a RunQueue, run: Id, armed: bool) -> Self {
        Self { runs, run, armed }
    }

    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for UnstartedSubagentDispatch<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.runs.release_unstarted_subagent_dispatch(self.run);
        }
    }
}

/// One in-flight Run's cancellation channel and the number of its holders.
pub(super) struct CancelEntry {
    pub(super) sender: watch::Sender<bool>,
    pub(super) holders: usize,
}

/// Keeps one in-flight Run's cancellation channel alive until its execution
/// ends.
///
/// Dropping the last holder removes the channel. A stop that lands before the
/// channel exists finds no entry and writes its end first; the Run's own
/// active check then sees the terminal record and never starts its work.
pub struct CancelHold<'a> {
    pub(super) runs: &'a RunQueue,
    pub(super) run: Id,
}

impl Drop for CancelHold<'_> {
    fn drop(&mut self) {
        self.runs.release_cancel(self.run);
    }
}

/// The cancellation signal one in-flight Run observes.
///
/// The queue's stop path signals it after the Run's end is recorded, so an
/// in-flight Model attempt, retry wait, or Action wait can abort instead of
/// holding the Bot's lane.
#[derive(Clone)]
pub struct RunCancel {
    pub(super) state: watch::Receiver<bool>,
}

impl RunCancel {
    /// Whether the Run's end was recorded and its cancellation signalled.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        *self.state.borrow()
    }

    /// Returns the cancellation channel's receiver, for an event-driven waiter.
    ///
    /// A waiter selects on [`watch::Receiver::changed`] and then asks
    /// [`Self::is_cancelled`]; the receiver is a cheap clone that observes
    /// every later change of this Run's cancellation channel.
    #[must_use]
    pub fn watch(&self) -> watch::Receiver<bool> {
        self.state.clone()
    }

    /// Resolves when the Run is cancelled, or when its channel closes.
    pub async fn cancelled(&mut self) {
        if self.is_cancelled() {
            return;
        }
        loop {
            if self.state.changed().await.is_err() {
                return;
            }
            if self.is_cancelled() {
                return;
            }
        }
    }
}

/// Clears a pump's worker slot when its task exits or unwinds from a panic,
/// respawning a replacement worker if a wake arrived while this worker was
/// exiting or if a panic interrupted a lane with queued work behind it.
///
/// Declared at the top of `work_inner` BEFORE any `ActiveRunGuard` so Rust
/// drops `ActiveRunGuard` first (clearing `active_run`) and `PumpExitGuard`
/// second during unwind.
pub(super) struct PumpExitGuard {
    pub(super) deps: RunDeps,
    pub(super) bot: Id,
    pub(super) lane: Lane,
    pub(super) worker_id: u64,
    pub(super) stop: watch::Receiver<bool>,
    pub(super) started_run: bool,
}

impl Drop for PumpExitGuard {
    fn drop(&mut self) {
        // Never `.expect()` on a mutex inside `Drop`: double-panicking during
        // unwind aborts the process.
        let (cleared_self, wake_pending) = match self.lane {
            Lane::Main(chat, thread) => {
                let Ok(mut bots) = self.deps.plane.runs.bots.lock() else {
                    return;
                };
                if let Some(pump) = bots.get_mut(&(self.bot, chat, thread))
                    && pump
                        .worker
                        .as_ref()
                        .is_some_and(|(id, _)| *id == self.worker_id)
                {
                    pump.worker = None;
                    (true, std::mem::take(&mut pump.wake_pending))
                } else {
                    (false, false)
                }
            }
            Lane::Subagent(subagent) => {
                let Ok(mut subagents) = self.deps.plane.runs.subagents.lock() else {
                    return;
                };
                if let Some(pump) = subagents.get_mut(&(self.bot, subagent))
                    && pump
                        .worker
                        .as_ref()
                        .is_some_and(|(id, _)| *id == self.worker_id)
                {
                    pump.worker = None;
                    (true, std::mem::take(&mut pump.wake_pending))
                } else {
                    (false, false)
                }
            }
        };
        if !cleared_self {
            return;
        }
        // If a panic aborted the pump after a Run had already transitioned to
        // `Running`, another Run queued before `clear_wake_pending` may still
        // be waiting in `state.runs` even though `wake_pending` is false.
        let has_queued_after_panic = self.started_run
            && std::thread::panicking()
            && self.deps.plane.state.read().is_ok_and(|state| {
                state.runs.values().any(|run| {
                    run.bot == self.bot && self.lane.holds(run) && run.status == RunStatus::Queued
                })
            });
        let should_respawn = wake_pending || has_queued_after_panic;
        if !*self.stop.borrow()
            && !self.deps.is_closed()
            && !self.deps.plane.runs.draining()
            && tokio::runtime::Handle::try_current().is_ok()
        {
            if should_respawn {
                match self.lane {
                    Lane::Main(chat, thread) => self
                        .deps
                        .plane
                        .runs
                        .wake_main(&self.deps, self.bot, chat, thread),
                    Lane::Subagent(subagent) => {
                        self.deps
                            .plane
                            .runs
                            .enqueue_subagent_deps(&self.deps, self.bot, subagent);
                    }
                }
            }
            // If a panicking Main lane freed a per-Bot concurrency slot while
            // another Conversation or Thread lane was parked at the cap, wake
            // other queued Mains so they do not wait for the expiry sweep.
            if std::thread::panicking()
                && let Lane::Main(chat, thread) = self.lane
            {
                self.deps
                    .plane
                    .runs
                    .wake_queued_mains(&self.deps, self.bot, Some((chat, thread)));
            }
        }
    }
}
