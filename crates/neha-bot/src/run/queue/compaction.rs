use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha::id::Id;
use neha::record::{Author, Compacted, EventDraft, EventKind};
use neha::seq::Seq;
use tokio::task::JoinHandle;

use crate::error::BotError;
use crate::ports::BotHost;
use crate::run::journal::PreparedCompaction;
use neha::diagnostics::scrub_error;
use neha_record::store::AppendRequest;

use super::*;

/// The most background pre-compactions one Space runs at once.
pub(super) const MAX_CONCURRENT_BG_COMPACTIONS: usize = 2;

/// Backoff steps after a failed background pre-compaction: 60s, 300s, 900s.
pub(super) const BG_COMPACTION_BACKOFF: [Duration; 3] = [
    Duration::from_secs(60),
    Duration::from_secs(300),
    Duration::from_secs(900),
];

/// How one background pre-compaction task settled its lane.
pub(super) enum BackgroundLaneOutcome {
    /// The lane produced and committed (or staged) a summary.
    Success,
    /// The lane's summary failed or was rejected; `Some(seq)` names the cut
    /// that failed so the same cut is not retried until new history exists.
    Failure(Option<Seq>),
    /// Nothing was attempted (below the soft line, no cut, stop, or drain).
    Skipped,
}

/// One lane's background pre-compaction bookkeeping.
#[derive(Default)]
pub(super) struct BackgroundLaneState {
    /// Whether a background task for this lane is running right now.
    in_flight: bool,
    /// Consecutive summary failures, indexing the backoff schedule.
    ///
    /// A skipped attempt (below the soft line, no cut, stop, or drain) neither
    /// increments nor clears this: the lane has not succeeded since the last
    /// failure, so the next real summary failure keeps escalating the backoff.
    consecutive_failures: u32,
    /// The last cut a background summary failed on.
    last_failed_up_to_seq: Option<Seq>,
    /// When this lane may attempt another background summary.
    next_attempt_at: Option<Instant>,
    /// A finished summary waiting for the foreground Run on this lane to end.
    pending_commit: Option<PreparedCompaction>,
}

/// How long after a failure backoff expires an otherwise-idle lane entry stays
/// cached before pruning, bounding memory across deleted or quiet Chats while
/// preserving recent same-cut suppression.
pub(super) const BG_COMPACTION_STALE_TTL: Duration = Duration::from_secs(3_600);

impl BackgroundLaneState {
    fn is_idle(&self) -> bool {
        !self.in_flight
            && self.pending_commit.is_none()
            && self.consecutive_failures == 0
            && self.last_failed_up_to_seq.is_none()
            && self.next_attempt_at.is_none()
    }

    fn is_expired(&self, now: Instant) -> bool {
        !self.in_flight
            && self.pending_commit.is_none()
            && self
                .next_attempt_at
                .is_some_and(|at| now >= at + BG_COMPACTION_STALE_TTL)
    }
}

/// Space-level background pre-compaction state, held on the [`RunQueue`]
/// instance (no process-global statics).
pub(super) struct BackgroundCompactions {
    pub(super) lanes: Mutex<HashMap<MainLaneKey, BackgroundLaneState>>,
    pub(super) permit: Arc<tokio::sync::Semaphore>,
    pub(super) tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl BackgroundCompactions {
    pub(super) fn new() -> Self {
        Self {
            lanes: Mutex::new(HashMap::new()),
            permit: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_BG_COMPACTIONS)),
            tasks: Mutex::new(Vec::new()),
        }
    }
}

/// A held background pre-compaction slot for one lane.
///
/// Dropping it without a settlement (a panic inside the task) still releases
/// the lane and the Space permit, so one failed task never blocks the lane.
pub(crate) struct BackgroundCompactionGuard {
    runs: Arc<RunQueue>,
    lane: MainLaneKey,
    _permit: tokio::sync::OwnedSemaphorePermit,
    settled: bool,
}

impl BackgroundCompactionGuard {
    /// Records a summary that was committed or staged for later commit.
    pub(crate) fn succeed(mut self) {
        self.settled = true;
        self.runs
            .settle_background_lane(self.lane, BackgroundLaneOutcome::Success);
    }

    /// Records a failed or rejected summary at `up_to_seq` and backs off.
    pub(crate) fn fail(mut self, up_to_seq: Option<Seq>) {
        self.settled = true;
        self.runs
            .settle_background_lane(self.lane, BackgroundLaneOutcome::Failure(up_to_seq));
    }

    /// Records a clean exit that attempted no summary.
    pub(crate) fn skip(mut self) {
        self.settled = true;
        self.runs
            .settle_background_lane(self.lane, BackgroundLaneOutcome::Skipped);
    }
}

impl Drop for BackgroundCompactionGuard {
    fn drop(&mut self) {
        if !self.settled {
            self.runs
                .settle_background_lane(self.lane, BackgroundLaneOutcome::Failure(None));
        }
    }
}

/// Returns whether both the acting Account and the Bot's owner are still
/// active delegated Members who may run or commit background compaction.
///
/// Returns `Ok(false)` when the Bot is missing or either Account is no longer
/// active; returns `Err` only on a transient lock or authority error.
pub(crate) async fn compaction_accounts_active(
    state: neha_record::state::StateRef<'_>,
    host: &dyn BotHost,
    bot: Id,
    acting: Id,
) -> Result<bool, BotError> {
    let owner = {
        let guard = state.read().map_err(|_| BotError::internal("state lock"))?;
        let Some(bot_view) = guard.bots.get(&bot) else {
            return Ok(false);
        };
        bot_view.owner
    };
    if !host.delegated_member_active(acting).await? {
        return Ok(false);
    }
    if owner != acting && !host.delegated_member_active(owner).await? {
        return Ok(false);
    }
    Ok(true)
}

impl RunQueue {
    /// Takes one background pre-compaction slot for a lane, if the lane is
    /// single-flight, outside failure backoff, has no staged commit, and the
    /// Space-level permit is free. Never waits.
    pub(crate) fn begin_background_compaction(
        self: &Arc<Self>,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
    ) -> Option<BackgroundCompactionGuard> {
        let lane = (bot, chat, thread);
        let now = self.clock.monotonic_now();
        let mut lanes = self
            .bg_compactions
            .lanes
            .lock()
            .expect("background compactions lock");
        lanes.retain(|_, state| !state.is_idle() && !state.is_expired(now));
        if let Some(state) = lanes.get(&lane)
            && (state.in_flight
                || state.pending_commit.is_some()
                || state.next_attempt_at.is_some_and(|at| now < at))
        {
            return None;
        }
        let permit = Arc::clone(&self.bg_compactions.permit)
            .try_acquire_owned()
            .ok()?;
        lanes.entry(lane).or_default().in_flight = true;

        Some(BackgroundCompactionGuard {
            runs: Arc::clone(self),
            lane,
            _permit: permit,
            settled: false,
        })
    }

    /// Records how one background task settled its lane.
    fn settle_background_lane(&self, lane: MainLaneKey, outcome: BackgroundLaneOutcome) {
        let mut lanes = self
            .bg_compactions
            .lanes
            .lock()
            .expect("background compactions lock");
        let state = lanes.entry(lane).or_default();
        state.in_flight = false;
        match outcome {
            BackgroundLaneOutcome::Success => {
                state.consecutive_failures = 0;
                state.last_failed_up_to_seq = None;
                state.next_attempt_at = None;
            }
            BackgroundLaneOutcome::Failure(up_to_seq) => {
                state.consecutive_failures = state.consecutive_failures.saturating_add(1);
                if let Some(seq) = up_to_seq {
                    state.last_failed_up_to_seq = Some(seq);
                }
                let index = usize::try_from(state.consecutive_failures.saturating_sub(1))
                    .unwrap_or(usize::MAX)
                    .min(BG_COMPACTION_BACKOFF.len() - 1);
                state.next_attempt_at =
                    Some(self.clock.monotonic_now() + BG_COMPACTION_BACKOFF[index]);
            }
            BackgroundLaneOutcome::Skipped => {}
        }
        if state.is_idle() {
            lanes.remove(&lane);
        }
    }

    /// Tracks one spawned background task so shutdown can abort and join it.
    pub(crate) fn track_background_task(&self, handle: JoinHandle<()>) {
        let mut tasks = self
            .bg_compactions
            .tasks
            .lock()
            .expect("background compactions lock");
        tasks.retain(|task| !task.is_finished());
        tasks.push(handle);
    }

    /// Returns the cut a lane last failed a background summary on.
    pub(crate) fn last_failed_background_up_to(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
    ) -> Option<Seq> {
        self.bg_compactions
            .lanes
            .lock()
            .expect("background compactions lock")
            .get(&(bot, chat, thread))
            .and_then(|state| state.last_failed_up_to_seq)
    }

    /// Stages one finished summary until the lane's foreground Run ends.
    ///
    /// A newer cut replaces an older staged one; an older cut never does.
    pub(crate) fn store_pending_background_compaction(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        prepared: PreparedCompaction,
    ) {
        let mut lanes = self
            .bg_compactions
            .lanes
            .lock()
            .expect("background compactions lock");
        let state = lanes.entry((bot, chat, thread)).or_default();
        if state
            .pending_commit
            .as_ref()
            .is_some_and(|pending| pending.up_to_seq >= prepared.up_to_seq)
        {
            return;
        }
        state.pending_commit = Some(prepared);
    }

    /// Puts a staged summary back after a transient read failure, unless a
    /// newer cut was staged meanwhile.
    fn restore_pending_background_compaction(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        prepared: PreparedCompaction,
    ) {
        let mut lanes = self
            .bg_compactions
            .lanes
            .lock()
            .expect("background compactions lock");
        let state = lanes.entry((bot, chat, thread)).or_default();
        if state
            .pending_commit
            .as_ref()
            .is_none_or(|pending| pending.up_to_seq < prepared.up_to_seq)
        {
            state.pending_commit = Some(prepared);
        }
    }

    /// Test seam: stages one summary the way a finished background task would.
    #[cfg(any(test, feature = "test-support"))]
    pub fn stage_background_compaction_for_test(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        prepared: PreparedCompaction,
    ) {
        self.store_pending_background_compaction(bot, chat, thread, prepared);
    }

    /// Commits a staged background summary now that the lane is idle.
    ///
    /// The caller holds the Bot's gate. A staged summary whose cut was already
    /// passed by a newer compaction is dropped, and a Store refusal (such as a
    /// Bot deleted while the task ran) is ignored silently: the reducer's
    /// `ChatCompacted` rules are the final authority on monotonicity and
    /// liveness.
    pub(crate) async fn flush_pending_background_compaction(
        &self,
        store: &neha_record::store::ProjectedStore,
        state: neha_record::state::StateRef<'_>,
        host: &dyn BotHost,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
    ) {
        if self.draining() {
            return;
        }
        // Fail closed when the state lock is poisoned or any Main-lane Run is
        // still executing or waiting on this lane.
        let busy = match state.read() {
            Ok(guard) => self.main_lane_busy(&guard, bot, chat, thread),
            Err(_) => true,
        };
        if busy {
            return;
        }
        let lane = (bot, chat, thread);
        let prepared = {
            let mut lanes = self
                .bg_compactions
                .lanes
                .lock()
                .expect("background compactions lock");
            let taken = lanes
                .get_mut(&lane)
                .and_then(|state| state.pending_commit.take());
            if lanes.get(&lane).is_some_and(BackgroundLaneState::is_idle) {
                lanes.remove(&lane);
            }
            taken
        };
        let Some(prepared) = prepared else {
            return;
        };
        match compaction_accounts_active(state, host, prepared.bot, prepared.acting).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(_) => {
                self.restore_pending_background_compaction(
                    prepared.bot,
                    prepared.chat,
                    prepared.thread,
                    prepared,
                );
                return;
            }
        }
        match store
            .reader()
            .compaction(prepared.chat, prepared.thread, prepared.bot)
            .await
        {
            Ok(Some(latest)) if latest.up_to_seq >= prepared.up_to_seq => return,
            Ok(_) => {}
            Err(_) => {
                // Keep the staged summary for the next idle check.
                self.restore_pending_background_compaction(
                    prepared.bot,
                    prepared.chat,
                    prepared.thread,
                    prepared,
                );
                return;
            }
        }
        let Ok(data) = serde_json::to_value(Compacted {
            chat: prepared.chat,
            thread: prepared.thread,
            bot: prepared.bot,
            up_to_seq: prepared.up_to_seq,
            summary: neha::computer::sanitize_nul(prepared.summary),
        }) else {
            return;
        };
        let command = Id::new();
        let draft = EventDraft::new(EventKind::ChatCompacted, Author::Bot(prepared.bot), data)
            .acting(prepared.acting);
        if let Err(error) = store
            .append(AppendRequest::new(
                command,
                format!("run.record:{command}"),
                vec![draft],
            ))
            .await
        {
            tracing::warn!(
                target: "neha::store",
                event = "store.fail",
                operation = "record_background_compaction",
                error_message = scrub_error(&error.to_string()).as_str(),
                "cannot record a staged background compaction"
            );
        }
    }

    /// Test seam: commits a staged background summary now that the lane is
    /// idle, without a real background task.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn flush_background_compaction_for_test(
        &self,
        store: &neha_record::store::ProjectedStore,
        state: neha_record::state::StateRef<'_>,
        host: &dyn BotHost,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
    ) {
        self.flush_pending_background_compaction(store, state, host, bot, chat, thread)
            .await;
    }

    /// Test seam: waits for a completed Run on `bot` to finish releasing its
    /// completion gate (so any post-run background compaction has been spawned
    /// and tracked), then waits for every in-flight background compaction task
    /// to settle and exit naturally without aborting it.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn wait_background_compactions_for_bot_for_test(&self, bot: Id) {
        // `finish_completion` commits `RunFinished` and spawns any post-run
        // background compaction while holding `gate(bot)`. Taking and dropping
        // the gate after observing `RunFinished` establishes a happens-before
        // barrier before draining permits and task handles (and drops the gate
        // first so a committing background task cannot deadlock on it).
        let gate = self.gate(bot).await;
        drop(gate);
        self.join_background_compactions_for_test().await;
    }

    /// Test seam: waits for every in-flight background compaction task to
    /// settle and exit naturally without aborting it.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn join_background_compactions_for_test(&self) {
        let _all = self
            .bg_compactions
            .permit
            .acquire_many(MAX_CONCURRENT_BG_COMPACTIONS as u32)
            .await;
        let tasks: Vec<JoinHandle<()>> = self
            .bg_compactions
            .tasks
            .lock()
            .expect("background compactions lock")
            .drain(..)
            .collect();
        for task in tasks {
            let _ = task.await;
        }
    }
}
