//! The runtime that drives one Bot on a real Computer.
//!
//! Every action and every File request crosses the Computer's channel, so the
//! runtime is the Space's end of that channel: it assigns a request id, waits
//! for the answer, and turns a channel that went away into a failure with the
//! same reason the Space shows a User.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::watch;

use neha::computer::{ScreenCommand, WindowPreview};
use neha::id::Id;
use neha_computer::{
    Action, ActionResult, ActionStatus, ByteError, ComputerRuntime, HostFrame, Picture, ToolOutput,
};

use crate::computer_link::{
    Answer, ComputerLink, ComputerLinks, MAX_DOCUMENT_PICTURES, OFFLINE, PictureBytes,
    RequestAttempt,
};
use neha_record::wait_window::WaitWindow;

use crate::workers::{QUEUE_EXHAUSTED_MESSAGE, RunDemandGuard, WorkerPhase, WorkerRuntime};

/// How long past the tool timeout a real Computer may take to answer.
///
/// The Computer runs the same tool under the same limit; the grace covers the
/// frame crossing the channel so a slow machine is not reported as a timeout
/// before its own limit fires.
pub const TIMEOUT_GRACE: Duration = Duration::from_secs(5);

/// How long a real Computer may take to answer one document action.
///
/// The document engine budgets sixty seconds for a whole render, conversion,
/// or recalculation; the ordinary tool limit plus its grace would cut a slow
/// conversion short before the engine's own deadline fired and report a
/// timeout for work the Computer is still finishing. A document action waits
/// at least this long, and longer when the tool's own limit already says so.
pub const DOCUMENT_ACTION_TIMEOUT: Duration = Duration::from_secs(75);

/// How long one Hosted Worker may take to come online for a tool.
const WAKE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a Worker image pull can extend that wait.
const PULL_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How long an interactive Run waits in the Supervisor's Hosted Worker queue.
const QUEUE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How long an unattended Watcher check waits in the queue before giving up.
const WATCHER_QUEUE_TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// One bound live Computer channel together with its optional Worker demand.
type BindOutcome = Result<(Arc<ComputerLink>, Option<RunDemandGuard>), BindFailure>;

/// A lazy Computer bind refusal and whether a subsequent online link can
/// recover from it within the same Run.
#[derive(Clone, Debug)]
struct BindFailure {
    reason: String,
    recoverable_if_online: bool,
}

impl BindFailure {
    fn permanent(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            recoverable_if_online: false,
        }
    }

    fn recoverable(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            recoverable_if_online: true,
        }
    }
}

/// Returns whether losing the Computer channel mid-action leaves no unknown
/// side effect on the machine.
///
/// Read-only inspection calls cannot partially mutate files, processes, or UI
/// state, so a disconnect is reported as a regular failure rather than
/// `ActionStatus::Unknown` (which aborts the whole Run).
fn is_read_only_action(action: &Action) -> bool {
    matches!(
        action,
        Action::ReadFile { .. }
            | Action::ListFiles { .. }
            | Action::Screen {
                command: ScreenCommand::Screenshot
                    | ScreenCommand::BrowserSnapshot { .. }
                    | ScreenCommand::AppWindows { .. }
                    | ScreenCommand::AppObserve { .. }
            }
    )
}

/// The metric/log outcome and user-facing message for a wake that timed out.
fn timeout_result(queued: bool) -> (&'static str, &'static str) {
    if queued {
        ("queue_timeout", QUEUE_EXHAUSTED_MESSAGE)
    } else {
        ("timeout", "the Computer did not come online in time")
    }
}

/// Turns a deadline expiration into a `BindFailure`, keeping Run-budget
/// exhaustion permanent while allowing wake/queue timeouts to recover if the
/// Worker later connects.
fn deadline_bind_failure(
    budget_deadline: Option<std::time::Instant>,
    now: std::time::Instant,
    message: &'static str,
) -> BindFailure {
    if budget_deadline.is_some_and(|budget| now >= budget) {
        BindFailure::permanent(message)
    } else {
        BindFailure::recoverable(message)
    }
}

/// What one lazy Computer bind needs from its Space.
///
/// The connector is shared by every action of one Run: after the first bind the
/// `RemoteRuntime` keeps the link and the demand guard for the rest of the
/// turn, so a multi-step tool sequence cannot be idle-stopped between actions.
pub struct RemoteConnector {
    computer: Id,
    owner: Id,
    acting: Id,
    run: Id,
    /// Whether the Supervisor owns this Computer's Worker.
    hosted: bool,
    /// `"action"` or `"watcher"`; diagnostics only.
    reason: &'static str,
    links: Arc<ComputerLinks>,
    workers: Option<Arc<WorkerRuntime>>,
    meter: Option<Arc<crate::compute_meter::ComputeMeter>>,
    drain: watch::Receiver<bool>,
    state: neha_record::state::SharedState,
    stop: watch::Receiver<bool>,
    budget: Option<neha::time::Timestamp>,
    /// How long the Worker may take to attach after its image is ready.
    wake_timeout: Duration,
    /// The overall budget a held image pull may consume.
    pull_timeout: Duration,
    /// A test override for the Hosted Worker queue budget.
    queue_timeout: Option<Duration>,
    /// Whether this Run is unattended Automation (a Schedule or Watcher
    /// check). Its demand is `Watcher`-kind, so it queues at unattended
    /// priority and waits with the Watcher queue budget.
    unattended: bool,
    /// Whether this connector binds the Bot's own Home Hosted Computer for a
    /// foreground User Chat Run. Only its initial bind may yield its queue
    /// place to a newer Chat message; granted Computers and unattended/child
    /// Runs never yield.
    yieldable: bool,
}

/// Returns whether one Run origin is unattended Automation.
///
/// A Schedule and a Watcher are both Automation: their optional Computer
/// work must not compete with a User's interactive Run for a Hosted Worker
/// slot. Every other origin keeps interactive demand.
#[must_use]
pub(crate) const fn is_unattended_origin(origin: neha::record::RunOrigin) -> bool {
    matches!(origin, neha::record::RunOrigin::Automation)
}

impl RemoteConnector {
    /// Builds the authority for one Run's first Computer call.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub(crate) fn new(
        computer: Id,
        owner: Id,
        acting: Id,
        run: Id,
        hosted: bool,
        reason: &'static str,
        links: Arc<ComputerLinks>,
        workers: Option<Arc<WorkerRuntime>>,
        meter: Option<Arc<crate::compute_meter::ComputeMeter>>,
        drain: watch::Receiver<bool>,
        state: neha_record::state::SharedState,
        stop: watch::Receiver<bool>,
        budget: Option<neha::time::Timestamp>,
    ) -> Self {
        Self {
            computer,
            owner,
            acting,
            run,
            hosted,
            reason,
            links,
            workers,
            meter,
            drain,
            state,
            stop,
            budget,
            wake_timeout: WAKE_TIMEOUT,
            pull_timeout: PULL_TIMEOUT,
            queue_timeout: None,
            unattended: false,
            yieldable: false,
        }
    }

    /// Marks this connector as binding a User Chat Run's Home Hosted Computer,
    /// allowing its initial queued bind to yield to a newer Chat message.
    #[must_use]
    pub(crate) fn with_yieldable(mut self, yieldable: bool) -> Self {
        self.yieldable = yieldable;
        self
    }

    /// Marks this demand as unattended Automation.
    ///
    /// Unattended demand takes the Watcher demand kind (unattended priority
    /// and the short Watcher idle window) and the Watcher queue budget.
    #[must_use]
    pub(crate) fn with_unattended(mut self, unattended: bool) -> Self {
        self.unattended = unattended;
        self
    }

    /// Overrides the attach and pull budgets, for a deterministic test.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn with_wait_timeouts(mut self, wake: Duration, pull: Duration) -> Self {
        self.wake_timeout = wake;
        self.pull_timeout = pull;
        self
    }

    /// Overrides the Hosted Worker queue budget, for a deterministic test.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn with_queue_timeout(mut self, queue: Duration) -> Self {
        self.queue_timeout = Some(queue);
        self
    }

    /// How long this demand may wait in the Supervisor's Worker queue.
    fn queue_limit(&self) -> Duration {
        self.queue_timeout.unwrap_or_else(|| {
            if self.unattended || self.reason == "watcher" {
                WATCHER_QUEUE_TIMEOUT
            } else {
                QUEUE_TIMEOUT
            }
        })
    }

    /// Acquires this Run's demand for the Computer with the connector's kind.
    fn acquire_demand(&self, worker: &Arc<WorkerRuntime>) -> RunDemandGuard {
        if self.unattended {
            worker.acquire_run_demand_of_kind(
                self.computer,
                self.run,
                self.acting,
                crate::workers::DemandKind::Watcher,
            )
        } else {
            worker.acquire_run_demand(self.computer, self.run, self.acting)
        }
    }

    /// Returns an already-online, non-draining link for this Computer without
    /// triggering a wake or waiting in the Worker queue.
    fn hot_link(&self) -> Option<Arc<ComputerLink>> {
        let link = self
            .links
            .link(self.computer)
            .filter(|link| !link.is_closed())?;
        if self.hosted
            && self
                .workers
                .as_ref()
                .is_some_and(|worker| worker.draining_reason(self.computer).is_some())
        {
            return None;
        }
        Some(link)
    }

    /// Binds an already-online channel immediately without waiting for a cold
    /// wake or queue turn. Used under locks (such as `screen_geometry`) that
    /// handshake registration itself needs.
    fn bind_hot(&self) -> Option<BindOutcome> {
        if !self.hosted {
            let link = self
                .links
                .link(self.computer)
                .filter(|link| !link.is_closed())?;
            return Some(Ok((link, None)));
        }
        let worker = self.workers.as_ref()?;
        let link = self.hot_link()?;
        let restore = worker.needs_workspace_restore(self.computer);
        let kind = if restore { "restore" } else { "hot" };
        if let Some((outcome, message)) = self.stopped_or_inactive() {
            self.record(kind, outcome, 0);
            return Some(Err(BindFailure::permanent(message)));
        }
        if self.budget.is_some_and(|budget| {
            budget.as_microseconds() <= neha::time::Timestamp::now().as_microseconds()
        }) {
            self.record(kind, "timeout", 0);
            return Some(Err(BindFailure::permanent(
                "the run exceeded its time budget",
            )));
        }
        self.record(kind, "ready", 0);
        let guard = self.acquire_demand(worker);
        Some(Ok((link, Some(guard))))
    }

    /// Binds the first live channel or explains why this turn cannot.
    async fn bind(&self, allow_yield: bool) -> BindOutcome {
        if !self.hosted {
            let link = self
                .links
                .link(self.computer)
                .filter(|link| !link.is_closed())
                .ok_or_else(|| {
                    let (name, view_status) = self
                        .state
                        .read()
                        .ok()
                        .and_then(|state| {
                            state
                                .computers
                                .get(&self.computer)
                                .map(|view| (view.name.clone(), view.update_status))
                        })
                        .unwrap_or_else(|| (self.computer.to_string(), None));
                    let status = view_status.or_else(|| {
                        self.links
                            .update_info(self.computer)
                            .map(|info| info.status)
                    });
                    BindFailure::permanent(neha::computer::local_unavailable_refusal(&name, status))
                })?;
            return Ok((link, None));
        }
        let worker = self
            .workers
            .as_ref()
            .ok_or_else(|| BindFailure::permanent("this Space does not run managed Desktops"))?;
        let restore = worker.needs_workspace_restore(self.computer);
        // A Worker already online is hot: hold demand for this turn and go.
        if let Some(hot) = self.bind_hot() {
            return hot;
        }
        let kind = if restore { "restore" } else { "cold" };
        // A restoring Workspace gets the relaxed five-minute restore budget,
        // an archiving one the archive timeout plus the restore budget; every
        // ordinary wake keeps the 60-second attach window.
        let wake_timeout = worker
            .workspace_wake_timeout(self.computer)
            .map_or(self.wake_timeout, |budget| budget.max(self.wake_timeout));

        let started = std::time::Instant::now();
        let mut stop = self.stop.clone();
        let mut runs_drain = self.drain.clone();
        // Subscribe before reading a generation or checking a value: a mark
        // between the two would otherwise be treated as already seen.
        let mut admission_drain = worker.drain_changes();
        let mut admission_pull = worker.pull_changes();
        let drain_generation = worker.drain_generation(self.computer);
        let mut status_tick = tokio::time::interval(Duration::from_millis(100));
        status_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut window = WaitWindow::new(
            tokio::time::Instant::now().into_std(),
            wake_timeout,
            self.pull_timeout,
        )
        .with_queue_limit(self.queue_limit());
        let queued = worker.phase(self.computer) == WorkerPhase::Queued;
        window.observe(
            worker.pulling(self.computer),
            queued,
            tokio::time::Instant::now().into_std(),
        );
        let budget_deadline = self.budget.map(|budget| {
            let remaining = budget
                .as_microseconds()
                .saturating_sub(neha::time::Timestamp::now().as_microseconds());
            tokio::time::Instant::now().into_std() + Duration::from_micros(remaining.max(0) as u64)
        });
        // A select guard is evaluated before its future is polled. Checking
        // the already-set values explicitly keeps a pre-set stop or Pod drain
        // from being missed by a receiver that treats them as already read.
        if let Some((outcome, message)) = self.stopped_or_inactive() {
            self.record(kind, outcome, started.elapsed().as_millis() as u64);
            return Err(BindFailure::permanent(message));
        }

        // Hosted Compute is the only authority that may start a Worker, and
        // its call is cancellable like the wake wait it precedes.
        let admitted = match self.meter.as_ref() {
            Some(meter) => {
                let admission = meter.check_allowed(self.owner, self.acting);
                tokio::pin!(admission);
                loop {
                    let admission_deadline = budget_deadline
                        .map_or(window.deadline(), |budget| budget.min(window.deadline()));
                    tokio::select! {
                        result = &mut admission => break match result {
                            Ok(()) => true,
                            Err(refusal) => {
                                self.record(kind, "billing_refused", started.elapsed().as_millis() as u64);
                                return Err(BindFailure::permanent(refusal.privacy_safe().message()));
                            }
                        },
                        _ = stop.changed() => {
                            if *stop.borrow() {
                                self.record(kind, "cancelled", started.elapsed().as_millis() as u64);
                                return Err(BindFailure::permanent("the run was stopped"));
                            }
                        }
                        _ = runs_drain.changed() => {
                            if *runs_drain.borrow() {
                                self.record(kind, "pod_draining", started.elapsed().as_millis() as u64);
                                return Err(BindFailure::permanent("this Space is moving to another host"));
                            }
                        }
                        _ = admission_drain.changed() => {
                            // The watch is global to the runtime. Only this
                            // Computer's generation may end the admission;
                            // another Computer's mark is ignored.
                            if worker.drain_generation(self.computer) != drain_generation
                                && let Some(view) = worker.drain(self.computer)
                            {
                                self.record(kind, "draining", started.elapsed().as_millis() as u64);
                                return Err(BindFailure::permanent(view.reason));
                            }
                        }
                        _ = admission_pull.changed() => {
                            window.observe(
                                worker.pulling(self.computer),
                                worker.phase(self.computer) == WorkerPhase::Queued,
                                tokio::time::Instant::now().into_std(),
                            );
                        }
                        _ = status_tick.tick() => {
                            window.observe(
                                worker.pulling(self.computer),
                                worker.phase(self.computer) == WorkerPhase::Queued,
                                tokio::time::Instant::now().into_std(),
                            );
                            if let Some((outcome, message)) = self.stopped_or_inactive() {
                                self.record(kind, outcome, started.elapsed().as_millis() as u64);
                                return Err(BindFailure::permanent(message));
                            }
                        }
                        _ = tokio::time::sleep_until(tokio::time::Instant::from_std(admission_deadline)) => {
                            // The pull or queue phase may have changed in this
                            // select turn. Re-read it before ending the wait;
                            // a just-finished pull gets its full attach window
                            // and leaving the queue starts from that moment.
                            window.observe(
                                worker.pulling(self.computer),
                                worker.phase(self.computer) == WorkerPhase::Queued,
                                tokio::time::Instant::now().into_std(),
                            );
                            let extended = budget_deadline.map_or(window.deadline(), |budget| {
                                budget.min(window.deadline())
                            });
                            let now = tokio::time::Instant::now().into_std();
                            if now < extended {
                                continue;
                            }
                            let (outcome, message) = timeout_result(window.is_queued());
                            self.record(kind, outcome, started.elapsed().as_millis() as u64);
                            return Err(deadline_bind_failure(budget_deadline, now, message));
                        }
                    }
                }
            }
            None => false,
        };
        window.observe(
            worker.pulling(self.computer),
            worker.phase(self.computer) == WorkerPhase::Queued,
            tokio::time::Instant::now().into_std(),
        );
        let now = tokio::time::Instant::now().into_std();
        let wait_deadline =
            budget_deadline.map_or(window.deadline(), |budget| budget.min(window.deadline()));
        if now >= wait_deadline {
            let (outcome, message) = timeout_result(window.is_queued());
            self.record(kind, outcome, started.elapsed().as_millis() as u64);
            return Err(deadline_bind_failure(budget_deadline, now, message));
        }
        if let Some((outcome, message)) = self.stopped_or_inactive() {
            self.record(kind, outcome, started.elapsed().as_millis() as u64);
            return Err(BindFailure::permanent(message));
        }
        // A drain that appeared or changed while Billing was asked belongs to
        // that newer decision; only the exact old billing mark is cleared, in
        // the same lock that compares its generation.
        if admitted {
            if let Some(view) = worker.drain(self.computer) {
                // The Worker still advertises its channel while it stops.
                // Clearing the drain here and binding would dispatch work to
                // the container that is already going away.
                if self.links.online(self.computer) {
                    self.record(kind, "draining", started.elapsed().as_millis() as u64);
                    return Err(BindFailure::permanent(view.reason));
                }
                let Some(generation) = drain_generation else {
                    self.record(kind, "draining", started.elapsed().as_millis() as u64);
                    return Err(BindFailure::permanent(view.reason));
                };
                if !worker.clear_draining_if_generation(self.computer, generation) {
                    self.record(kind, "draining", started.elapsed().as_millis() as u64);
                    return Err(BindFailure::permanent(
                        worker
                            .drain(self.computer)
                            .map_or(view.reason, |now| now.reason),
                    ));
                }
            }
        } else if let Some(view) = worker.drain(self.computer) {
            self.record(kind, "draining", started.elapsed().as_millis() as u64);
            return Err(BindFailure::permanent(view.reason));
        }
        if let Some((outcome, message)) = self.stopped_or_inactive() {
            self.record(kind, outcome, started.elapsed().as_millis() as u64);
            return Err(BindFailure::permanent(message));
        }
        // Subscribe before reading failure generations and acquiring demand
        // so a failure observed on this demand is never missed, while any
        // failure recorded before this wake attempt is ignored.
        let mut start_failure = worker.start_failure_changes();
        let start_failure_generation = worker.start_failure_generation(self.computer);
        let mut queue_rejected = worker.queue_rejected_changes();
        let queue_rejected_generation = worker.queue_rejected_generation(self.computer);
        let guard = self.acquire_demand(worker);
        // Register the wait itself, only on a yieldable Home Hosted Computer's
        // first bind (before this Run has ever held a channel or executed an
        // action). The guard drops the registration on every exit path below,
        // and `try_complete()` fences completion against a concurrent yield.
        let queued_bind = (self.yieldable && allow_yield)
            .then(|| worker.track_queued_bind(self.run, self.computer));
        let mut yield_changes = worker.queued_bind_changes();
        let mut links = self.links.changes();
        let mut pull = worker.pull_changes();
        let mut drain = worker.drain_changes();
        // Subscribe first, then check: a Worker that came online between the
        // two is seen by the check, and one that comes later by the change.
        loop {
            if let Some((outcome, message)) = self.stopped_or_inactive() {
                self.record(kind, outcome, started.elapsed().as_millis() as u64);
                drop(guard);
                return Err(BindFailure::permanent(message));
            }
            let queued = worker.phase(self.computer) == WorkerPhase::Queued;
            window.observe(
                worker.pulling(self.computer),
                queued,
                tokio::time::Instant::now().into_std(),
            );
            if let Some((detail, generation)) = worker.queue_rejected(self.computer)
                && Some(generation) != queue_rejected_generation
            {
                tracing::info!(
                    target: "neha::worker",
                    event = "worker.demand.queue_rejected",
                    computer_id = %self.computer,
                    run_id = %self.run,
                    reason = self.reason,
                    error_message = detail.as_str(),
                    "a lazy Computer bind ended because the Hosted Worker queue refused the start"
                );
                self.record(kind, "queue_rejected", started.elapsed().as_millis() as u64);
                drop(guard);
                return Err(BindFailure::recoverable(QUEUE_EXHAUSTED_MESSAGE));
            }
            let deadline =
                budget_deadline.map_or(window.deadline(), |budget| budget.min(window.deadline()));
            // A ready link and the deadline can become ready in the same
            // select turn; the deadline wins so a bind never exceeds its wait.
            let now = tokio::time::Instant::now().into_std();
            if now >= deadline {
                let (outcome, message) = timeout_result(window.is_queued());
                self.record(kind, outcome, started.elapsed().as_millis() as u64);
                drop(guard);
                return Err(deadline_bind_failure(budget_deadline, now, message));
            }
            if let Some(link) = self.links.link(self.computer)
                && !link.is_closed()
                && worker.draining_reason(self.computer).is_none()
            {
                // Atomically fence against a concurrent yield in `message_send`:
                // if a send has claimed this bind, do not hand out a live link;
                // wait below for either the stop signal or a rollback notice.
                if queued_bind
                    .as_ref()
                    .is_none_or(crate::workers::QueuedBindGuard::try_complete)
                {
                    self.record(kind, "ready", started.elapsed().as_millis() as u64);
                    return Ok((link, Some(guard)));
                }
            }
            if let Some(reason) = worker.draining_reason(self.computer) {
                self.record(kind, "draining", started.elapsed().as_millis() as u64);
                drop(guard);
                return Err(BindFailure::permanent(reason));
            }
            if let Some((message, at)) = worker.pull_failure(self.computer)
                && at >= started
            {
                self.record(kind, "pull_failed", started.elapsed().as_millis() as u64);
                drop(guard);
                return Err(BindFailure::recoverable(message));
            }
            if let Some((detail, generation)) = worker.start_failure(self.computer)
                && Some(generation) != start_failure_generation
            {
                tracing::warn!(
                    target: "neha::worker",
                    event = "worker.demand.wake_failed",
                    computer_id = %self.computer,
                    run_id = %self.run,
                    reason = self.reason,
                    error_message = detail.as_str(),
                    "a lazy Computer bind ended because the Worker could not start"
                );
                self.record(kind, "start_failed", started.elapsed().as_millis() as u64);
                drop(guard);
                return Err(BindFailure::recoverable(
                    "the Computer could not be started",
                ));
            }
            tokio::select! {
                _ = stop.changed() => {
                    if *stop.borrow() {
                        self.record(kind, "cancelled", started.elapsed().as_millis() as u64);
                        drop(guard);
                        return Err(BindFailure::permanent("the run was stopped"));
                    }
                }
                _ = runs_drain.changed() => {
                    if *runs_drain.borrow() {
                        self.record(kind, "pod_draining", started.elapsed().as_millis() as u64);
                        drop(guard);
                        return Err(BindFailure::permanent("this Space is moving to another host"));
                    }
                }
                _ = links.recv() => {}
                _ = yield_changes.changed() => {}
                _ = drain.changed() => {}
                _ = pull.changed() => {}
                _ = start_failure.changed() => {}
                _ = queue_rejected.changed() => {}
                _ = status_tick.tick() => {}
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
                    // A pull or queue transition in the same select turn may
                    // have extended the window; re-read before timing out.
                    window.observe(
                        worker.pulling(self.computer),
                        worker.phase(self.computer) == WorkerPhase::Queued,
                        tokio::time::Instant::now().into_std(),
                    );
                    let extended = budget_deadline
                        .map_or(window.deadline(), |budget| budget.min(window.deadline()));
                    let now = tokio::time::Instant::now().into_std();
                    if now < extended {
                        continue;
                    }
                    let (outcome, message) = timeout_result(window.is_queued());
                    self.record(kind, outcome, started.elapsed().as_millis() as u64);
                    drop(guard);
                    return Err(deadline_bind_failure(budget_deadline, now, message));
                }
            }
        }
    }

    /// Returns a stop, a Pod drain, or an inactive Run as the refusal to use.
    fn stopped_or_inactive(&self) -> Option<(&'static str, String)> {
        if *self.stop.borrow() {
            return Some(("cancelled", "the run was stopped".to_owned()));
        }
        if *self.drain.borrow() {
            return Some((
                "pod_draining",
                "this Space is moving to another host".to_owned(),
            ));
        }
        if self
            .state
            .read()
            .ok()
            .and_then(|state| state.runs.get(&self.run).map(|run| run.status.is_active()))
            == Some(false)
        {
            return Some(("cancelled", "the run is no longer active".to_owned()));
        }
        None
    }

    fn record(&self, kind: &'static str, outcome: &'static str, wait_ms: u64) {
        let metrics = crate::metrics::install();
        if outcome == "ready" {
            metrics.worker_wake_ready(kind, wait_ms as f64 / 1000.0);
        } else {
            metrics.worker_wake_failure(kind, outcome);
        }
        tracing::debug!(
            target: "neha::worker",
            event = "worker.demand.wake",
            computer_id = %self.computer,
            run_id = %self.run,
            reason = self.reason,
            outcome,
            wait_ms,
            "a lazy Computer bind settled"
        );
    }
}

/// Whether an Action receives the run's Vault environment and file
/// credentials.
///
/// Only a shell and a skill script run a command that can read them. A File or
/// screen action has no shell to name them in, so its frame carries none and
/// its action records no Vault use.
#[must_use]
pub fn action_accepts_vault_delivery(action: &Action) -> bool {
    matches!(action, Action::Shell { .. } | Action::RunScript { .. })
}

/// Returns whether a File delivery path names an unambiguously absolute path
/// in the target Computer's path style.
///
/// A Windows Computer treats a drive-letter path as absolute while a POSIX
/// Computer treats `C:/out.txt` as a relative name, so the classification
/// follows the Computer's declared style. Rooted but drive-less Windows paths
/// and drive-relative paths stay in the relative class, so a relative delivery
/// resolves inside the Run's working directory as intended.
#[must_use]
pub(crate) fn is_absolute_delivery_path(path: &str, style: neha::folder::PathStyle) -> bool {
    match style {
        neha::folder::PathStyle::Posix => path.starts_with('/'),
        neha::folder::PathStyle::Windows => {
            if path.starts_with(r"\\") {
                return true;
            }
            let bytes = path.as_bytes();
            bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && matches!(bytes[2], b'\\' | b'/')
        }
    }
}

/// One live channel this runtime sends over, with the demand that keeps its
/// Computer awake.
struct BoundLink {
    /// The channel itself.
    link: Arc<ComputerLink>,
    /// The Run demand that keeps a Hosted Worker up between actions.
    demand: Option<RunDemandGuard>,
}

impl BoundLink {
    /// Gives up this channel and the Run demand it held.
    ///
    /// The demand is held for its `Drop`: releasing it here, rather than with
    /// this runtime, lets a Worker that the Run can no longer reach stop at
    /// once.
    fn release(self) {
        drop(self.demand);
    }
}

/// A runtime whose work runs on a real Computer.
pub struct RemoteRuntime {
    /// The live channel this runtime sends over, with its Run demand.
    ///
    /// A ready runtime fills it in `new`; a lazy one fills it on the first
    /// Computer call. The fast path reads it under a short `std::sync::RwLock`,
    /// so `channel_version` stays synchronous and an open channel is used
    /// without waiting. A closed one is replaced on the slow path, which takes
    /// `rebind_lock` and never holds a `std::sync::RwLock` guard across an
    /// `.await`.
    link: std::sync::RwLock<Option<BoundLink>>,
    /// Serializes the binds that create or replace the channel.
    rebind_lock: tokio::sync::Mutex<()>,
    /// The authority that binds the first channel, when this runtime is lazy.
    connector: Option<Arc<RemoteConnector>>,
    /// Memoized bind failure for a Hosted Computer within this Run, preventing
    /// repeated wake timeouts on subsequent actions of the same turn while the
    /// Worker stays offline. A recoverable wake failure clears automatically if
    /// the Worker later comes online during the same Run. Local Computers leave
    /// this unset so an offline machine that reconnects mid-Run stays reachable.
    hosted_bind_failure: std::sync::Mutex<Option<BindFailure>>,
    /// The Bot whose folder the work uses.
    bot: Id,
    /// The Space-wide request counter.
    ids: Arc<AtomicU64>,
    /// How long one request may wait for its answer.
    timeout: Duration,
    /// The directory the run works in.
    working_dir: Option<String>,
    /// Whether `working_dir` came from the Bot's or Computer's configuration.
    working_dir_fallback: bool,
    /// The Bot's locked single-component folder name inside the Workspace.
    bot_folder: Option<String>,
    /// Whether this Local Computer should also ensure the shared `shared/`
    /// folder exists, because more than one Bot uses the machine.
    ensure_shared: bool,
    /// The Local Computer working directory this Run was pinned to.
    ///
    /// A Run fixes the root it started in, so changing the owner's working
    /// directory applies to later Runs and leaves an in-flight Run on the root
    /// it opened. A Hosted sandbox or an SSH host has no such setting.
    workspace: Option<String>,
    /// The owner-granted write access the run carries.
    access: neha_computer::channel::AccessFrame,
    /// A folder allowed for the next action only.
    once_grant: std::sync::Mutex<Option<String>>,
    /// A read-only folder allowed for the next action only.
    once_read_grant: std::sync::Mutex<Option<String>>,
    /// Environment entries the next action adds to its shell.
    ///
    /// The run replaces them before each action, so a Vault entry the User
    /// removes while the Bot works stops arriving at the next action.
    env: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    /// File credentials the next action writes into its sandbox.
    ///
    /// Like the environment entries, the run replaces the whole list before
    /// each action: a multi-line Vault entry the User removes stops arriving
    /// at the next one.
    secret_files: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    /// The pictures the last action returned, until the loop takes them.
    ///
    /// The loop takes them right after the action that made them, before it
    /// runs another action. Most actions make at most one; a document render
    /// may return several.
    picture: std::sync::Mutex<Vec<Picture>>,
    /// The last action's User-facing window preview, outside the Model picture
    /// slot. The Run takes it immediately after the action returns.
    ui_preview: std::sync::Mutex<Option<WindowPreview>>,
    /// Whether this Computer is a Hosted one billed by wake time.
    ///
    /// A Hosted background process carries its lifetime limit in the start
    /// frame, so the Worker enforces the same two-hour cap locally even while
    /// the Space cannot see it.
    hosted: bool,
    /// Set once this runtime has bound a live channel at least once, so a
    /// mid-Run reconnect after actions have started can never register as an
    /// initial queued bind and yield to a Chat message.
    has_bound_once: std::sync::atomic::AtomicBool,
}

impl RemoteRuntime {
    /// Builds a runtime over a live channel.
    #[must_use]
    pub fn new(link: Arc<ComputerLink>, bot: Id, ids: Arc<AtomicU64>, timeout: Duration) -> Self {
        Self {
            link: std::sync::RwLock::new(Some(BoundLink { link, demand: None })),
            rebind_lock: tokio::sync::Mutex::new(()),
            connector: None,
            hosted_bind_failure: std::sync::Mutex::new(None),
            bot,
            ids,
            timeout,
            working_dir: None,
            working_dir_fallback: false,
            bot_folder: None,
            ensure_shared: false,
            workspace: None,
            access: neha_computer::channel::AccessFrame::default(),
            once_grant: std::sync::Mutex::new(None),
            once_read_grant: std::sync::Mutex::new(None),
            env: Arc::new(std::sync::Mutex::new(Vec::new())),
            secret_files: Arc::new(std::sync::Mutex::new(Vec::new())),
            picture: std::sync::Mutex::new(Vec::new()),
            ui_preview: std::sync::Mutex::new(None),
            hosted: false,
            has_bound_once: std::sync::atomic::AtomicBool::new(true),
        }
    }

    /// Marks this runtime as reaching a Hosted Computer.
    #[must_use]
    pub fn with_hosted(mut self, hosted: bool) -> Self {
        self.hosted = hosted;
        self
    }

    /// Builds a runtime that binds its Computer on the first Computer call.
    ///
    /// A purely textual turn never binds, so a sleeping Hosted Worker is never
    /// woken and an offline Local Computer never blocks the Model.
    #[must_use]
    pub fn lazy(
        connector: Arc<RemoteConnector>,
        bot: Id,
        ids: Arc<AtomicU64>,
        timeout: Duration,
    ) -> Self {
        Self {
            link: std::sync::RwLock::new(None),
            rebind_lock: tokio::sync::Mutex::new(()),
            connector: Some(connector),
            hosted_bind_failure: std::sync::Mutex::new(None),
            bot,
            ids,
            timeout,
            working_dir: None,
            working_dir_fallback: false,
            bot_folder: None,
            ensure_shared: false,
            workspace: None,
            access: neha_computer::channel::AccessFrame::default(),
            once_grant: std::sync::Mutex::new(None),
            once_read_grant: std::sync::Mutex::new(None),
            env: Arc::new(std::sync::Mutex::new(Vec::new())),
            secret_files: Arc::new(std::sync::Mutex::new(Vec::new())),
            picture: std::sync::Mutex::new(Vec::new()),
            ui_preview: std::sync::Mutex::new(None),
            hosted: false,
            has_bound_once: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Returns whether this runtime may yield its initial queued bind (true
    /// only for a User Chat Run's Home Hosted Computer).
    fn is_yieldable_home_hosted(&self) -> bool {
        self.connector
            .as_ref()
            .is_some_and(|connector| connector.yieldable)
    }

    /// Formats a lazy bind refusal as an [`ActionResult`].
    ///
    /// Preserves the exact [`QUEUE_EXHAUSTED_MESSAGE`] in `result.error` for
    /// UI / Automation / Push matching, while attaching the non-Computer
    /// fallback hint to `result.output` on the very first User Chat Run that
    /// hits a full Hosted Worker queue.
    pub(crate) fn bind_failure_result(&self, reason: String) -> ActionResult {
        if reason == QUEUE_EXHAUSTED_MESSAGE && self.is_yieldable_home_hosted() {
            return ActionResult {
                status: neha::computer::ActionStatus::Failed,
                output: neha::computer::ToolOutput::full(
                    "Tell the User plainly that the Hosted Computer is temporarily busy, and still deliver whatever you can without the Computer (text, outline, web search, or a Page) instead of stopping at a bare error.",
                ),
                error: Some(reason),
                usage: Box::new(neha::usage::Usage::default()),
            };
        }
        ActionResult::failed(reason)
    }

    /// Returns the bound channel, whether or not it can still take frames.
    fn bound_link(&self) -> Option<Arc<ComputerLink>> {
        self.link
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|bound| Arc::clone(&bound.link))
    }

    /// Returns the bound channel while it can still take frames.
    fn live_link(&self) -> Option<Arc<ComputerLink>> {
        self.link
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|bound| !bound.link.is_closed())
            .map(|bound| Arc::clone(&bound.link))
    }

    /// Replaces the bound channel and hands back the old one, so its demand is
    /// released after the write lock is gone.
    fn replace_link(&self, bound: BoundLink) -> Option<BoundLink> {
        self.link
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replace(bound)
    }

    /// Takes the bound channel out when it closed, so its Run demand is
    /// released now instead of with this runtime.
    fn take_dead_link(&self) -> Option<BoundLink> {
        let mut slot = self
            .link
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.as_ref().is_some_and(|bound| bound.link.is_closed()) {
            slot.take()
        } else {
            None
        }
    }

    /// Returns the Hosted bind failure this Run already recorded.
    fn memoized_bind_failure(&self) -> Option<BindFailure> {
        self.hosted_bind_failure.lock().ok()?.clone()
    }

    /// Clears a recoverable Hosted bind failure once a live, non-draining
    /// Worker channel is present, returning the still-active error otherwise.
    fn active_hosted_bind_failure(&self, connector: &RemoteConnector) -> Option<String> {
        if !connector.hosted {
            return None;
        }
        let failure = self.memoized_bind_failure()?;
        if failure.recoverable_if_online && connector.hot_link().is_some() {
            if let Ok(mut slot) = self.hosted_bind_failure.lock() {
                // Re-check under the lock so a permanent refusal written
                // concurrently (e.g. billing or drain) is never cleared.
                if slot
                    .as_ref()
                    .is_some_and(|current| current.recoverable_if_online)
                {
                    *slot = None;
                    return None;
                }
                return slot.as_ref().map(|current| current.reason.clone());
            }
            return None;
        }
        Some(failure.reason)
    }

    /// Formats a channel-loss message for a read-only action, naming the
    /// Computer when known.
    fn offline_action_message(&self, fallback: &str) -> String {
        match self.computer_name() {
            Some(name) if !name.trim().is_empty() => format!("{name} went offline"),
            _ => fallback.to_owned(),
        }
    }

    /// Returns the live channel without ever awaiting a cold Worker wake.
    ///
    /// Used when the caller already holds `screen_geometry` after a preflight
    /// `bind()`: if the link closed in the brief gap before send, an already
    /// reconnected hot link is adopted immediately, while a genuinely offline
    /// Computer fails fast instead of deadlocking the Worker handshake.
    fn ensure_link_without_wake(&self) -> Result<Arc<ComputerLink>, String> {
        if let Some(connector) = self.connector.as_ref()
            && let Some(reason) = self.active_hosted_bind_failure(connector)
        {
            return Err(reason);
        }
        if let Some(link) = self.live_link() {
            return Ok(link);
        }
        let Some(connector) = self.connector.as_ref() else {
            return self
                .bound_link()
                .ok_or_else(|| "this runtime has no Computer".to_owned());
        };
        match connector.bind_hot() {
            Some(Ok((link, demand))) => {
                self.has_bound_once.store(true, Ordering::Release);
                if let Some(previous) = self.replace_link(BoundLink {
                    link: Arc::clone(&link),
                    demand,
                }) {
                    previous.release();
                }
                Ok(link)
            }
            Some(Err(failure)) => {
                if let Some(dead) = self.take_dead_link() {
                    dead.release();
                }
                if connector.hosted
                    && let Ok(mut failed) = self.hosted_bind_failure.lock()
                {
                    *failed = Some(failure.clone());
                }
                Err(failure.reason)
            }
            None => {
                if let Some(dead) = self.take_dead_link() {
                    dead.release();
                }
                Err(self.offline_action_message(OFFLINE))
            }
        }
    }

    /// Returns the live channel, binding it once when this runtime is lazy.
    ///
    /// The fast path reads the bound channel and returns it while it can still
    /// take frames. A closed channel is replaced on the slow path only: the
    /// rebind lock bounds concurrent binds, the new channel and its demand
    /// exist before the old ones drop, and a failed rebind releases the dead
    /// channel's demand instead of keeping its Computer awake.
    async fn ensure_link(&self) -> Result<Arc<ComputerLink>, String> {
        if let Some(connector) = self.connector.as_ref()
            && let Some(reason) = self.active_hosted_bind_failure(connector)
        {
            return Err(reason);
        }
        if let Some(link) = self.live_link() {
            return Ok(link);
        }
        if self.connector.is_none() {
            // A ready runtime keeps sending over the channel it was built
            // with: one that closed answers `Gone`, as it did before it could
            // be rebound.
            return self
                .bound_link()
                .ok_or_else(|| "this runtime has no Computer".to_owned());
        }
        let _rebind = self.rebind_lock.lock().await;
        // A caller that waited for the rebind may find it already done.
        if let Some(link) = self.live_link() {
            return Ok(link);
        }
        let connector = self
            .connector
            .as_ref()
            .ok_or_else(|| "this runtime has no Computer".to_owned())?;
        if let Some(reason) = self.active_hosted_bind_failure(connector) {
            return Err(reason);
        }
        let allow_yield = !self.has_bound_once.load(Ordering::Acquire);
        match connector.bind(allow_yield).await {
            Ok((link, demand)) => {
                self.has_bound_once.store(true, Ordering::Release);
                // The new demand exists before the old one drops, so the
                // Worker never sees this Run's demand fall to zero between two
                // actions.
                if let Some(previous) = self.replace_link(BoundLink {
                    link: Arc::clone(&link),
                    demand,
                }) {
                    previous.release();
                }
                Ok(link)
            }
            Err(failure) => {
                // The dead channel's demand only kept a Worker that is already
                // gone up: releasing it now lets its Computer stop instead of
                // staying awake for a Run that can no longer reach it.
                if let Some(dead) = self.take_dead_link() {
                    dead.release();
                }
                if connector.hosted
                    && let Ok(mut failed) = self.hosted_bind_failure.lock()
                {
                    *failed = Some(failure.clone());
                }
                Err(failure.reason)
            }
        }
    }

    /// Binds this runtime's Computer channel before a caller re-checks the
    /// Run and its Grant.
    ///
    /// A lazy runtime learns its channel only on the first Computer call, so
    /// a check made before the bind cannot name the machine that will receive
    /// the frame. A revocation, a drain, or the Run's end that landed while
    /// the bind waited is honoured by the check that follows.
    pub(crate) async fn bind(&self) -> Result<(), String> {
        let link = self.ensure_link().await?;
        #[cfg(feature = "test-support")]
        crate::computer_link::pause_after_bind(link.computer).await;
        #[cfg(not(feature = "test-support"))]
        let _ = link;
        Ok(())
    }

    /// Returns the channel version the link this runtime sends over
    /// negotiated.
    #[must_use]
    pub fn channel_version(&self) -> Option<u32> {
        self.link
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|bound| bound.link.channel_version())
    }

    /// Returns the name of the Computer this runtime reaches, when its lazy
    /// connector knows the record.
    fn computer_name(&self) -> Option<String> {
        let connector = self.connector.as_ref()?;
        connector.state.read().ok().and_then(|state| {
            state
                .computers
                .get(&connector.computer)
                .map(|view| view.name.clone())
        })
    }

    /// Returns the Run's working directory and whether it came from
    /// configuration for a File delivery on this runtime.
    #[must_use]
    pub(crate) fn working_dir_config(&self) -> (Option<&str>, bool) {
        (self.working_dir.as_deref(), self.working_dir_fallback)
    }

    /// Sets the directory this run's actions work in.
    #[must_use]
    pub fn with_working_dir(mut self, working_dir: impl Into<String>) -> Self {
        self.working_dir = Some(working_dir.into());
        self
    }

    /// Marks whether the working directory came from configuration, so the
    /// Computer may fall back to the Bot's folder when it is missing.
    #[must_use]
    pub fn with_working_dir_fallback(mut self, fallback: bool) -> Self {
        self.working_dir_fallback = fallback;
        self
    }

    /// Names the Bot's locked single-component folder inside its Workspace.
    #[must_use]
    pub fn with_bot_folder(mut self, bot_folder: Option<String>) -> Self {
        self.bot_folder = bot_folder;
        self
    }

    /// Whether a Local Computer also ensures its shared `shared/` folder
    /// exists, because more than one Bot uses the machine.
    #[must_use]
    pub fn with_ensure_shared(mut self, ensure_shared: bool) -> Self {
        self.ensure_shared = ensure_shared;
        self
    }

    /// Pins the Local Computer working directory this runtime's requests
    /// belong to.
    ///
    /// Only a Run on a Local Computer pins one; a Hosted sandbox and an SSH
    /// host resolve their own directory per request.
    #[must_use]
    pub fn with_workspace(mut self, workspace: Option<String>) -> Self {
        self.workspace = workspace.filter(|directory| !directory.trim().is_empty());
        self
    }

    /// Returns the working directory this runtime pinned, when it has one.
    #[must_use]
    pub(crate) fn pinned_workspace(&self) -> Option<String> {
        self.workspace.clone()
    }

    /// Sets the owner-granted write access this run carries.
    #[must_use]
    pub fn with_access(mut self, access: neha_computer::channel::AccessFrame) -> Self {
        self.access = access;
        self
    }

    /// Sets the environment every shell action of this run sees.
    #[must_use]
    pub fn with_env(mut self, env: Vec<(String, String)>) -> Self {
        self.env = Arc::new(std::sync::Mutex::new(env));
        self
    }

    /// Replaces the environment for the next action on this runtime.
    pub fn set_env(&self, env: Vec<(String, String)>) {
        if let Ok(mut slot) = self.env.lock() {
            *slot = env;
        }
    }

    /// Sets the file credentials every shell action of this run can read.
    #[must_use]
    pub fn with_secret_files(mut self, secret_files: Vec<(String, String)>) -> Self {
        self.secret_files = Arc::new(std::sync::Mutex::new(secret_files));
        self
    }

    /// Replaces the file credentials for the next action on this runtime.
    ///
    /// Like [`set_env`](Self::set_env), the whole list is replaced: the
    /// Computer writes these files for one action and removes them when it
    /// ends.
    pub fn set_secret_files(&self, secret_files: Vec<(String, String)>) {
        if let Ok(mut slot) = self.secret_files.lock() {
            *slot = secret_files;
        }
    }

    /// Allows one extra folder for the next action only.
    #[must_use]
    pub fn with_once_grant(self, folder: impl Into<String>) -> Self {
        if let Ok(mut once) = self.once_grant.lock() {
            *once = Some(folder.into());
        }
        self
    }

    /// Allows one extra read-only folder for the next action only.
    #[must_use]
    pub fn with_once_read_grant(self, folder: impl Into<String>) -> Self {
        if let Ok(mut once) = self.once_read_grant.lock() {
            *once = Some(folder.into());
        }
        self
    }

    /// Returns the id for the next request.
    fn next_id(&self) -> u64 {
        self.ids.fetch_add(1, Ordering::Relaxed)
    }

    /// Records the pictures one result carried, when the action may make
    /// them and the action succeeded.
    ///
    /// Only a screenshot, an image file read, or a document render makes
    /// pictures: a paired Computer that answers another action with JPEGs
    /// must not make a Model read pixels it never asked for. A batch above
    /// [`MAX_DOCUMENT_PICTURES`] is dropped whole: the engine never renders
    /// that many, so the frame is not a render the Space asked for. The slot
    /// holds at most the last action's pictures: an action that made none,
    /// failed, or timed out leaves none behind. A picture this build cannot
    /// use is ignored, because the action itself still succeeded and its
    /// result must not be lost over a broken image.
    async fn keep_pictures(
        &self,
        may_carry_picture: bool,
        status: ActionStatus,
        pictures: Vec<PictureBytes>,
    ) {
        // Validating the JPEG decodes the whole picture, which is CPU-bound;
        // keep it off the Tokio worker while the action's result is recorded.
        let pictures = if may_carry_picture
            && status == ActionStatus::Succeeded
            && pictures.len() <= MAX_DOCUMENT_PICTURES
        {
            tokio::task::spawn_blocking(move || {
                pictures
                    .into_iter()
                    .filter_map(|picture| picture.into_picture())
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default()
        } else {
            Vec::new()
        };
        if let Ok(mut slot) = self.picture.lock() {
            *slot = pictures;
        }
    }

    /// How long one action waits for its answer.
    ///
    /// A document action waits at least [`DOCUMENT_ACTION_TIMEOUT`]; every
    /// other action waits the tool's own limit.
    fn action_timeout(&self, document: bool) -> Duration {
        if document {
            self.timeout.max(DOCUMENT_ACTION_TIMEOUT)
        } else {
            self.timeout
        }
    }
}

impl RemoteRuntime {
    /// Runs one action, naming the screen generation a screen-input action was
    /// decided from.
    ///
    /// The Space reads the run's decision and refuses a stale input itself;
    /// the generation travels with the action so the Computer can refuse one
    /// whose screen changed between that read and the action's execution.
    #[allow(clippy::manual_async_fn)]
    pub fn execute_at(
        &self,
        action: Action,
        screen_generation: Option<u64>,
    ) -> impl std::future::Future<Output = ActionResult> + Send {
        self.execute_at_with_wake(action, screen_generation, true)
    }

    /// Runs one screen action on an already-bound channel without awaiting a
    /// cold Worker wake while the caller holds `screen_geometry`.
    #[allow(clippy::manual_async_fn)]
    pub(crate) fn execute_at_bound(
        &self,
        action: Action,
        screen_generation: Option<u64>,
    ) -> impl std::future::Future<Output = ActionResult> + Send {
        self.execute_at_with_wake(action, screen_generation, false)
    }

    #[allow(clippy::manual_async_fn)]
    fn execute_at_with_wake(
        &self,
        mut action: Action,
        screen_generation: Option<u64>,
        allow_wake: bool,
    ) -> impl std::future::Future<Output = ActionResult> + Send {
        async move {
            // A preview belongs to one action alone. Clear it before any bind
            // or validation can return early, so a previous frame can never be
            // credited to this action.
            if let Ok(mut slot) = self.ui_preview.lock() {
                *slot = None;
            }
            // The picture a result may carry belongs to this action alone, and
            // only a screenshot, an image file read, or a document render
            // makes one. The kind is read before the action leaves, so nothing
            // the answer says can change it.
            let may_carry_picture = matches!(
                &action,
                Action::Screen {
                    command: ScreenCommand::Screenshot
                        | ScreenCommand::AppObserve {
                            screenshot: true,
                            ..
                        }
                } | Action::ReadFile { .. }
                    | Action::Document {
                        operation: neha::computer::DocumentOperation::Render { .. }
                    }
            );
            let read_only = is_read_only_action(&action);
            // The daemon answers a document action with a document result and
            // every other action with a plain result; the kind is fixed here
            // for the same reason, so an answer of the other shape is refused.
            let document = matches!(&action, Action::Document { .. });
            let timeout = self.action_timeout(document);
            let id = self.next_id();
            let mut access = self.access.clone();
            // Only a shell and a skill script run a command that can read the
            // Vault's values: a File or screen action would carry a secret it
            // can never use.
            let (env, secret_files) = if action_accepts_vault_delivery(&action) {
                (
                    self.env.lock().map(|env| env.clone()).unwrap_or_default(),
                    self.secret_files
                        .lock()
                        .map(|files| files.clone())
                        .unwrap_or_default(),
                )
            } else {
                (Vec::new(), Vec::new())
            };
            // A channel that closed before the frame left moves the action to
            // the replacement channel. A frame that may have run is never
            // replayed, so the action gets at most one such retry.
            let mut rebinds = 0u8;
            let (answer, used_link) = loop {
                let link = if allow_wake {
                    self.ensure_link().await
                } else {
                    self.ensure_link_without_wake()
                };
                let link = match link {
                    Ok(link) => link,
                    Err(reason) => {
                        zeroize_action_secret(&mut action);
                        return self.bind_failure_result(reason);
                    }
                };
                if matches!(&action, Action::AppendFile { .. })
                    && !link.has_capability(neha::computer::APPEND_FILE_CAPABILITY)
                {
                    let name = self
                        .computer_name()
                        .unwrap_or_else(|| "this Computer".to_owned());
                    zeroize_action_secret(&mut action);
                    return ActionResult::failed(neha::computer::feature_unavailable_refusal(
                        &name,
                        neha::computer::ComputerFeature::AppendFile,
                    ));
                }
                if matches!(&action, Action::Document { .. })
                    && !link.has_capability(neha::computer::DOCUMENT_ENGINE_CAPABILITY)
                {
                    let name = self
                        .computer_name()
                        .unwrap_or_else(|| "this Computer".to_owned());
                    zeroize_action_secret(&mut action);
                    return ActionResult::failed(neha::computer::feature_unavailable_refusal(
                        &name,
                        neha::computer::ComputerFeature::DocumentEngine,
                    ));
                }
                if matches!(&action, Action::EditFile { .. })
                    && !link.has_capability(neha::computer::FILE_EDIT_WINDOW_CAPABILITY)
                {
                    let name = self
                        .computer_name()
                        .unwrap_or_else(|| "this Computer".to_owned());
                    zeroize_action_secret(&mut action);
                    return ActionResult::failed(format!(
                        "{name} runs an older Neha Computer daemon that does not support edit_file; update Neha on {name} or use write_file instead."
                    ));
                }
                if matches!(
                    &action,
                    Action::ReadFile {
                        offset: Some(_),
                        ..
                    } | Action::ReadFile { limit: Some(_), .. }
                ) && !link.has_capability(neha::computer::FILE_EDIT_WINDOW_CAPABILITY)
                {
                    let name = self
                        .computer_name()
                        .unwrap_or_else(|| "this Computer".to_owned());
                    zeroize_action_secret(&mut action);
                    return ActionResult::failed(format!(
                        "{name} runs an older Neha Computer daemon that does not support read_file offset/limit; update Neha on {name} or call read_file without offset/limit."
                    ));
                }
                // Take a one-shot grant only once the bind passed: a failed
                // bind must not consume it, and a retry of the same action must
                // not take it twice.
                if rebinds == 0 {
                    if let Ok(mut once) = self.once_grant.lock()
                        && let Some(folder) = once.take()
                    {
                        access.write_roots.push(folder);
                    }
                    if let Ok(mut once) = self.once_read_grant.lock()
                        && let Some(folder) = once.take()
                    {
                        access.read_roots.push(folder);
                    }
                }
                let answer = tokio::time::timeout(
                    timeout,
                    link.act_screen_attempt(
                        id,
                        self.bot,
                        action.clone(),
                        self.working_dir.as_deref(),
                        self.working_dir_fallback,
                        &access,
                        &env,
                        &secret_files,
                        screen_generation,
                        self.bot_folder.clone(),
                        self.ensure_shared,
                        self.workspace.clone(),
                    ),
                )
                .await;
                match answer {
                    Ok(RequestAttempt::NotSentClosed)
                        if self.connector.is_some() && rebinds == 0 =>
                    {
                        // Nothing ran on the old channel: adopt a replacement
                        // channel (hot-only when `allow_wake` is false) and
                        // send the same action on it once.
                        rebinds += 1;
                    }
                    other => break (other, link),
                }
            };
            // The picture belongs to the answer it arrived with, so no later
            // request can be credited with it. A cancelled or timed-out answer
            // carries none: its slot is cleared for the action that failed.
            // A document result answers a document action only: any other
            // action that receives one is refused, and its pictures never
            // reach the Model.
            let (result, pictures, ui_preview) = match answer {
                Ok(RequestAttempt::Answered(Answer::ActionResult {
                    result,
                    picture,
                    ui_preview,
                })) => (result, picture.into_iter().collect::<Vec<_>>(), ui_preview),
                Ok(RequestAttempt::Answered(Answer::DocumentResult { result, pictures }))
                    if document =>
                {
                    (result, pictures, None)
                }
                Ok(RequestAttempt::Answered(Answer::DocumentResult { .. })) => (
                    ActionResult::failed("the Computer answered an action with a document result"),
                    Vec::new(),
                    None,
                ),
                Ok(RequestAttempt::Answered(Answer::Bytes(_))) => (
                    ActionResult::failed("the Computer answered an action with bytes"),
                    Vec::new(),
                    None,
                ),
                Ok(RequestAttempt::Answered(Answer::ScreenGeometryApplied { .. })) => (
                    ActionResult::failed(
                        "the Computer answered an action with a screen size answer",
                    ),
                    Vec::new(),
                    None,
                ),
                Ok(RequestAttempt::Answered(Answer::WorkspaceUpdated { .. })) => (
                    ActionResult::failed(
                        "the Computer answered an action with a working directory answer",
                    ),
                    Vec::new(),
                    None,
                ),
                Ok(RequestAttempt::Answered(Answer::MaxBackgroundProcessesUpdated { .. })) => (
                    ActionResult::failed(
                        "the Computer answered an action with a background process limit answer",
                    ),
                    Vec::new(),
                    None,
                ),
                Ok(
                    RequestAttempt::Answered(Answer::McpTools { .. })
                    | RequestAttempt::Answered(Answer::McpResult { .. })
                    | RequestAttempt::Answered(Answer::McpConfig { .. }),
                ) => (
                    ActionResult::failed(
                        "the Computer answered an action with a Computer MCP answer",
                    ),
                    Vec::new(),
                    None,
                ),
                Ok(RequestAttempt::Answered(Answer::Failed(message))) => {
                    (ActionResult::failed(message), Vec::new(), None)
                }
                Ok(RequestAttempt::Answered(Answer::Gone(message))) => {
                    if read_only {
                        (
                            ActionResult::failed(self.offline_action_message(&message)),
                            Vec::new(),
                            None,
                        )
                    } else {
                        (
                            ActionResult {
                                status: ActionStatus::Unknown,
                                output: ToolOutput::full(message.clone()),
                                error: Some(message),
                                usage: Box::new(neha::usage::Usage::default()),
                            },
                            Vec::new(),
                            None,
                        )
                    }
                }
                // No channel could take a frame that never left, so a mutating
                // action's outcome is unknown and it is not sent again; a
                // read-only action fails cleanly so the Run can recover.
                Ok(RequestAttempt::NotSentClosed) => {
                    if read_only {
                        (
                            ActionResult::failed(self.offline_action_message(OFFLINE)),
                            Vec::new(),
                            None,
                        )
                    } else {
                        (
                            ActionResult {
                                status: ActionStatus::Unknown,
                                output: ToolOutput::full(OFFLINE.to_owned()),
                                error: Some(OFFLINE.to_owned()),
                                usage: Box::new(neha::usage::Usage::default()),
                            },
                            Vec::new(),
                            None,
                        )
                    }
                }
                Err(_) => {
                    used_link.request_liveness_probe();
                    (
                        ActionResult {
                            status: ActionStatus::TimedOut,
                            output: ToolOutput::full("timed out"),
                            error: Some("timed out".to_owned()),
                            usage: Box::new(neha::usage::Usage::default()),
                        },
                        Vec::new(),
                        None,
                    )
                }
            };
            zeroize_action_secret(&mut action);
            self.keep_pictures(may_carry_picture, result.status, pictures)
                .await;
            if result.status == ActionStatus::Succeeded
                && let Ok(mut slot) = self.ui_preview.lock()
            {
                *slot = ui_preview;
            }
            result
        }
    }
}

/// Clears any plaintext a secret-bearing screen command carries in memory.
fn zeroize_action_secret(action: &mut Action) {
    use zeroize::Zeroize as _;
    let Action::Screen { command } = action else {
        return;
    };
    match command {
        ScreenCommand::TypeSecret { text } | ScreenCommand::AppTypeSecret { text, .. } => {
            text.zeroize();
        }
        ScreenCommand::BrowserAct {
            action: neha_computer::BrowserAction::FillSecret { text, .. },
        } => text.zeroize(),
        _ => {}
    }
}

impl RemoteRuntime {
    /// Takes the User-facing preview produced by the last action.
    ///
    /// This is deliberately separate from [`ComputerRuntime::take_pictures`]:
    /// previews must never become Model input.
    pub(crate) fn take_ui_preview(&self) -> Option<WindowPreview> {
        self.ui_preview.lock().ok().and_then(|mut slot| slot.take())
    }

    /// Serves one managed process call on this Computer.
    ///
    /// A start carries this action's environment and file credentials to the
    /// Computer, as a shell action does; a later read or stop carries only the
    /// session identity, because the session already holds what it was given.
    /// The stop names the Computer cursors the Space stopped reading at, so the
    /// output still held for the withheld tail reaches the Model.
    ///
    /// `authorize` has the last word once the frame has room in the channel's
    /// queue and before it enters: the room can take a while to come, and an
    /// authorization checked before that wait may have been withdrawn in it.
    pub(crate) async fn process(
        &self,
        run: Id,
        call: neha_computer::ProcessCall,
        cursors: neha_computer::local::ProcessCursors,
        authorize: impl FnMut() -> Option<String> + Send,
    ) -> ActionResult {
        self.process_as(run, call, cursors, None, authorize).await
    }

    /// Serves one managed process call under an explicit background owner.
    ///
    /// `owner_key` is the Space-derived ownership key of a background session;
    /// `None` addresses the Run-bound session the Run itself started. The
    /// model never chooses it: the Bot domain's `owner_key` derives it from
    /// the Conversation, its Thread, and the acting User.
    pub(crate) async fn process_as(
        &self,
        run: Id,
        call: neha_computer::ProcessCall,
        cursors: neha_computer::local::ProcessCursors,
        owner_key: Option<&str>,
        mut authorize: impl FnMut() -> Option<String> + Send,
    ) -> ActionResult {
        let id = self.next_id();
        let conversation_read = matches!(
            call,
            neha_computer::ProcessCall::Read {
                view: neha_computer::ProcessReadView::Conversation,
                ..
            }
        );
        // A lazy runtime binds its channel on the first call, which also holds
        // the Run's demand against the Worker: a process_start may be the first
        // thing a Run does on a sleeping Computer. A channel that closed before
        // the frame left moves the call to the replacement channel; a frame
        // that may have run is never replayed, so the call gets at most one
        // such retry.
        let mut rebinds = 0u8;
        let (answer, used_link) = loop {
            let link = match self.ensure_link().await {
                Ok(link) => link,
                Err(message) => return self.bind_failure_result(message),
            };
            // An older Computer does not know the conversation view; never send
            // it a frame it would refuse to decode. Answer with a readable
            // explanation and point the Bot at the raw stream instead.
            if conversation_read
                && !link.has_capability(neha::computer::CODING_CONVERSATION_CAPABILITY)
            {
                let session = match &call {
                    neha_computer::ProcessCall::Read { session, .. } => session.as_str(),
                    _ => "",
                };
                let reply = neha::coding_conversation::unavailable_conversation_reply(
                    session,
                    neha::coding_conversation::CONVERSATION_OLD_COMPUTER_NOTE,
                );
                let text = serde_json::to_string(&reply).unwrap_or_default();
                return ActionResult::succeeded(ToolOutput::full(text));
            }
            let bot = self.bot.to_string();
            let run = run.to_string();
            let bot_folder = self.bot_folder.clone();
            let ensure_shared = self.ensure_shared;
            let workspace = self.workspace.clone();
            let (frame, timeout) = match call.clone() {
                neha_computer::ProcessCall::Start {
                    command,
                    cwd,
                    pty,
                    wait_ms,
                    background,
                    label,
                    notify_on_exit,
                    watch_idle_secs,
                    watch_max_secs,
                } => {
                    let wait_ms = wait_ms
                        .min(neha_computer::local::MAX_PROCESS_START_WAIT.as_millis() as u64);
                    let timeout = self
                        .timeout
                        .max(Duration::from_millis(wait_ms).saturating_add(TIMEOUT_GRACE));
                    // A Hosted Computer bills by the second, so its background
                    // processes carry both limits on the frame: the Worker enforces
                    // them locally even while the Space is unreachable.
                    let (max_ttl_secs, unwatched_idle_ttl_secs) = if background && self.hosted {
                        (
                            Some(neha_computer::local::HOSTED_BACKGROUND_MAX_TTL.as_secs()),
                            Some(
                                neha_computer::local::HOSTED_BACKGROUND_UNWATCHED_IDLE_TTL
                                    .as_secs(),
                            ),
                        )
                    } else {
                        (None, None)
                    };
                    (
                        HostFrame::ProcessStart {
                            id,
                            bot,
                            bot_folder,
                            ensure_shared,
                            run,
                            command,
                            pty,
                            working_dir: self.working_dir.clone(),
                            working_dir_fallback: self.working_dir_fallback,
                            cwd,
                            access: self.access.clone(),
                            env: self.env.lock().map(|env| env.clone()).unwrap_or_default(),
                            secret_files: self
                                .secret_files
                                .lock()
                                .map(|files| files.clone())
                                .unwrap_or_default(),
                            wait_ms,
                            background,
                            owner_key: owner_key.map(ToOwned::to_owned),
                            label,
                            notify_on_exit,
                            watch_idle_secs,
                            watch_max_secs,
                            max_ttl_secs,
                            unwatched_idle_ttl_secs,

                            workspace,
                        },
                        timeout,
                    )
                }
                neha_computer::ProcessCall::Read {
                    session,
                    wait_ms,
                    wait_for_exit,
                    view,
                    watch_idle_secs,
                    watch_max_secs,
                    ..
                } => {
                    let wait_ms =
                        wait_ms.min(neha_computer::local::MAX_PROCESS_WAIT.as_millis() as u64);
                    let timeout = self
                        .timeout
                        .max(Duration::from_millis(wait_ms).saturating_add(TIMEOUT_GRACE));
                    (
                        HostFrame::ProcessRead {
                            id,
                            bot,
                            run,
                            session,
                            stdout_cursor: cursors.stdout,
                            stderr_cursor: cursors.stderr,
                            wait_ms,
                            wait_for_exit,
                            owner_key: owner_key.map(ToOwned::to_owned),
                            view,
                            watch_idle_secs,
                            watch_max_secs,
                        },
                        timeout,
                    )
                }
                neha_computer::ProcessCall::Write {
                    session,
                    input,
                    signal,
                    watch_idle_secs,
                    watch_max_secs,
                } => (
                    HostFrame::ProcessWrite {
                        id,
                        bot,
                        run,
                        session,
                        input,
                        signal,
                        owner_key: owner_key.map(ToOwned::to_owned),
                        watch_idle_secs,
                        watch_max_secs,
                    },
                    self.timeout,
                ),
                neha_computer::ProcessCall::Stop { session } => (
                    HostFrame::ProcessStop {
                        id,
                        bot,
                        run,
                        session,
                        stdout_cursor: cursors.stdout,
                        stderr_cursor: cursors.stderr,
                        owner_key: owner_key.map(ToOwned::to_owned),
                    },
                    self.timeout,
                ),
                neha_computer::ProcessCall::List => (
                    HostFrame::ProcessList {
                        id,
                        bot,
                        run,
                        owner_key: owner_key.map(ToOwned::to_owned),
                        include_all_background: false,
                    },
                    self.timeout,
                ),
            };
            let answer =
                tokio::time::timeout(timeout, link.request_authorized(id, frame, &mut authorize))
                    .await;
            match answer {
                Ok(RequestAttempt::NotSentClosed) if self.connector.is_some() && rebinds == 0 => {
                    // Nothing ran on the old channel: bind the replacement and
                    // send the same call on it once.
                    rebinds += 1;
                }
                other => break (other, link),
            }
        };
        match answer {
            Ok(RequestAttempt::Answered(Answer::ActionResult { result, .. })) => result,
            Ok(RequestAttempt::Answered(Answer::DocumentResult { .. })) => {
                ActionResult::failed("the Computer answered a process call with a document result")
            }
            Ok(RequestAttempt::Answered(Answer::Bytes(_))) => {
                ActionResult::failed("the Computer answered a process call with bytes")
            }
            Ok(RequestAttempt::Answered(Answer::ScreenGeometryApplied { .. })) => {
                ActionResult::failed(
                    "the Computer answered a process call with a screen size answer",
                )
            }
            Ok(RequestAttempt::Answered(Answer::WorkspaceUpdated { .. })) => ActionResult::failed(
                "the Computer answered a process call with a working directory answer",
            ),
            Ok(RequestAttempt::Answered(Answer::MaxBackgroundProcessesUpdated { .. })) => {
                ActionResult::failed(
                    "the Computer answered a process call with a background process limit answer",
                )
            }
            Ok(RequestAttempt::Answered(
                Answer::McpTools { .. } | Answer::McpResult { .. } | Answer::McpConfig { .. },
            )) => ActionResult::failed(
                "the Computer answered a process call with a Computer MCP answer",
            ),
            Ok(RequestAttempt::Answered(Answer::Failed(message))) => ActionResult::failed(message),
            Ok(RequestAttempt::Answered(Answer::Gone(message))) => ActionResult {
                status: ActionStatus::Unknown,
                output: ToolOutput::full(message.clone()),
                error: Some(message),
                usage: Box::new(neha::usage::Usage::default()),
            },
            // The frame never left, and a process call is not replayed: the
            // call's outcome is the same unknown as a channel that went away.
            Ok(RequestAttempt::NotSentClosed) => ActionResult {
                status: ActionStatus::Unknown,
                output: ToolOutput::full(OFFLINE.to_owned()),
                error: Some(OFFLINE.to_owned()),
                usage: Box::new(neha::usage::Usage::default()),
            },
            Err(_) => {
                used_link.request_liveness_probe();
                ActionResult {
                    status: ActionStatus::TimedOut,
                    output: ToolOutput::full("timed out"),
                    error: Some("timed out".to_owned()),
                    usage: Box::new(neha::usage::Usage::default()),
                }
            }
        }
    }
}

impl ComputerRuntime for RemoteRuntime {
    // The trait promises a `Send` future; `async fn` would not state that.
    #[allow(clippy::manual_async_fn)]
    fn execute(&self, action: Action) -> impl std::future::Future<Output = ActionResult> + Send {
        self.execute_at(action, None)
    }

    fn take_picture(&self) -> Option<Picture> {
        self.picture
            .lock()
            .ok()
            .and_then(|mut pictures| (!pictures.is_empty()).then(|| pictures.remove(0)))
    }

    fn take_pictures(&self) -> Vec<Picture> {
        self.picture
            .lock()
            .map(|mut pictures| std::mem::take(&mut *pictures))
            .unwrap_or_default()
    }

    fn put_picture(&self, picture: Picture) {
        if let Ok(mut slot) = self.picture.lock() {
            *slot = vec![picture];
        }
    }

    #[allow(clippy::manual_async_fn)]
    fn read_bytes(
        &self,
        path: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, ByteError>> + Send {
        let path = path.to_owned();
        async move {
            let id = self.next_id();
            // A channel that closed before the frame left moves the read to the
            // replacement channel; a frame that may have run is never replayed,
            // so the read gets at most one such retry.
            let mut rebinds = 0u8;
            let (answer, used_link) = loop {
                let link = match self.ensure_link().await {
                    Ok(link) => link,
                    Err(reason) => return Err(ByteError::Failed(reason)),
                };
                let answer = tokio::time::timeout(
                    self.timeout,
                    link.read_attempt(
                        id,
                        self.bot,
                        &path,
                        self.working_dir.as_deref(),
                        self.working_dir_fallback,
                        &self.access,
                        self.bot_folder.clone(),
                        self.workspace.clone(),
                    ),
                )
                .await;
                match answer {
                    Ok(RequestAttempt::NotSentClosed)
                        if self.connector.is_some() && rebinds == 0 =>
                    {
                        rebinds += 1;
                    }
                    other => break (other, link),
                }
            };
            match answer {
                Ok(RequestAttempt::Answered(Answer::Bytes(bytes))) => Ok(bytes),
                Ok(RequestAttempt::Answered(Answer::DocumentResult { .. })) => {
                    Err(ByteError::Failed(
                        "the Computer answered a File take with a document result".to_owned(),
                    ))
                }
                Ok(RequestAttempt::Answered(Answer::ActionResult { .. })) => {
                    Err(ByteError::Failed(
                        "the Computer answered a File take with an action result".to_owned(),
                    ))
                }
                Ok(RequestAttempt::Answered(Answer::ScreenGeometryApplied { .. })) => {
                    Err(ByteError::Failed(
                        "the Computer answered a File take with a screen size answer".to_owned(),
                    ))
                }
                Ok(RequestAttempt::Answered(Answer::WorkspaceUpdated { .. })) => {
                    Err(ByteError::Failed(
                        "the Computer answered a File take with a working directory answer"
                            .to_owned(),
                    ))
                }
                Ok(RequestAttempt::Answered(Answer::MaxBackgroundProcessesUpdated { .. })) => {
                    Err(ByteError::Failed(
                        "the Computer answered a File take with a background process limit answer"
                            .to_owned(),
                    ))
                }
                Ok(
                    RequestAttempt::Answered(Answer::McpTools { .. })
                    | RequestAttempt::Answered(Answer::McpResult { .. })
                    | RequestAttempt::Answered(Answer::McpConfig { .. }),
                ) => Err(ByteError::Failed(
                    "the Computer answered a File take with a Computer MCP answer".to_owned(),
                )),
                Ok(RequestAttempt::Answered(Answer::Failed(message))) => {
                    Err(ByteError::Failed(message))
                }
                Ok(RequestAttempt::Answered(Answer::Gone(message))) => {
                    Err(ByteError::Lost(message))
                }
                // No channel could take a frame that never left: nothing ran,
                // and there is no channel left to ask.
                Ok(RequestAttempt::NotSentClosed) => Err(ByteError::Lost(OFFLINE.to_owned())),
                Err(_) => {
                    used_link.request_liveness_probe();
                    Err(ByteError::TimedOut(
                        "the Computer did not answer in time".to_owned(),
                    ))
                }
            }
        }
    }

    #[allow(clippy::manual_async_fn)]
    fn write_bytes(
        &self,
        path: &str,
        bytes: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<(), ByteError>> + Send {
        let path = path.to_owned();
        async move {
            let id = self.next_id();
            // A channel that closed before the frame left moves the delivery to
            // the replacement channel; a frame that may have run is never
            // replayed, so the delivery gets at most one such retry.
            let mut rebinds = 0u8;
            let (answer, used_link) = loop {
                let link = match self.ensure_link().await {
                    Ok(link) => link,
                    Err(reason) => return Err(ByteError::Failed(reason)),
                };
                // The replacement channel may speak another path style, so
                // decide whether the path is absolute from its binding.
                let absolute = is_absolute_delivery_path(&path, link.path_style());
                let working_dir = if absolute {
                    None
                } else {
                    self.working_dir.as_deref()
                };
                let working_dir_fallback = working_dir.is_some() && self.working_dir_fallback;
                let answer = tokio::time::timeout(
                    self.timeout,
                    link.write_attempt(
                        id,
                        self.bot,
                        &path,
                        &bytes,
                        working_dir,
                        working_dir_fallback,
                        &self.access,
                        self.bot_folder.clone(),
                        self.workspace.clone(),
                    ),
                )
                .await;
                match answer {
                    Ok(RequestAttempt::NotSentClosed)
                        if self.connector.is_some() && rebinds == 0 =>
                    {
                        rebinds += 1;
                    }
                    other => break (other, link),
                }
            };
            match answer {
                // A File delivery is acknowledged with no bytes back, or with
                // a successful action result.
                Ok(RequestAttempt::Answered(Answer::Bytes(_))) => Ok(()),
                Ok(RequestAttempt::Answered(Answer::DocumentResult { .. })) => {
                    Err(ByteError::Failed(
                        "the Computer answered a File delivery with a document result".to_owned(),
                    ))
                }
                Ok(RequestAttempt::Answered(Answer::ActionResult { result, .. }))
                    if result.status == ActionStatus::Succeeded =>
                {
                    Ok(())
                }
                Ok(RequestAttempt::Answered(Answer::ActionResult { result, .. })) => {
                    Err(ByteError::Failed(result.error.unwrap_or_else(|| {
                        "the Computer refused the File".to_owned()
                    })))
                }
                Ok(RequestAttempt::Answered(Answer::ScreenGeometryApplied { .. })) => {
                    Err(ByteError::Failed(
                        "the Computer answered a File delivery with a screen size answer"
                            .to_owned(),
                    ))
                }
                Ok(RequestAttempt::Answered(Answer::WorkspaceUpdated { .. })) => {
                    Err(ByteError::Failed(
                        "the Computer answered a File delivery with a working directory answer"
                            .to_owned(),
                    ))
                }
                Ok(RequestAttempt::Answered(
                    Answer::MaxBackgroundProcessesUpdated { .. },
                )) => Err(ByteError::Failed(
                    "the Computer answered a File delivery with a background process limit answer"
                        .to_owned(),
                )),
                Ok(
                    RequestAttempt::Answered(Answer::McpTools { .. })
                    | RequestAttempt::Answered(Answer::McpResult { .. })
                    | RequestAttempt::Answered(Answer::McpConfig { .. }),
                ) => Err(ByteError::Failed(
                    "the Computer answered a File delivery with a Computer MCP answer".to_owned(),
                )),
                Ok(RequestAttempt::Answered(Answer::Failed(message))) => {
                    Err(ByteError::Failed(message))
                }
                Ok(RequestAttempt::Answered(Answer::Gone(message))) => {
                    Err(ByteError::Lost(message))
                }
                Ok(RequestAttempt::NotSentClosed) => Err(ByteError::Lost(OFFLINE.to_owned())),
                Err(_) => {
                    used_link.request_liveness_probe();
                    Err(ByteError::TimedOut(
                        "the Computer did not answer in time".to_owned(),
                    ))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
