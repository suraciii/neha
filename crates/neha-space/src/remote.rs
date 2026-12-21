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

use neha::id::Id;
use neha_computer::screen_driver::ScreenCommand;
use neha_computer::{
    Action, ActionResult, ActionStatus, ByteError, ComputerRuntime, HostFrame, Picture, ToolOutput,
};

use crate::computer_link::{
    Answer, ComputerLink, ComputerLinks, OFFLINE, PictureBytes, RequestAttempt,
};
use neha_record::wait_window::WaitWindow;

use crate::workers::{RunDemandGuard, WorkerRuntime};
#[allow(unused_imports)]
pub(crate) use neha::computer::{
    append_file_version_refusal, browser_cdp_version_refusal, horizontal_scroll_version_refusal,
    process_background_version_refusal, process_call_version_refusal, process_cwd_version_refusal,
    process_peek_version_refusal, process_version_refusal, process_wait_for_exit_version_refusal,
    secret_screen_version_refusal, write_working_dir_version_refusal,
};

/// How long past the tool timeout a real Computer may take to answer.
///
/// The Computer runs the same tool under the same limit; the grace covers the
/// frame crossing the channel so a slow machine is not reported as a timeout
/// before its own limit fires.
pub const TIMEOUT_GRACE: Duration = Duration::from_secs(5);

/// How long one Hosted Worker may take to come online for a tool.
const WAKE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a Worker image pull can extend that wait.
const PULL_TIMEOUT: Duration = Duration::from_secs(10 * 60);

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
        }
    }

    /// Overrides the attach and pull budgets, for a deterministic test.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn with_wait_timeouts(mut self, wake: Duration, pull: Duration) -> Self {
        self.wake_timeout = wake;
        self.pull_timeout = pull;
        self
    }

    /// Binds the first live channel or explains why this turn cannot.
    async fn bind(&self) -> Result<(Arc<ComputerLink>, Option<RunDemandGuard>), String> {
        if !self.hosted {
            let link = self
                .links
                .link(self.computer)
                .filter(|link| !link.is_closed())
                .ok_or_else(|| {
                    let name = self
                        .state
                        .read()
                        .ok()
                        .and_then(|state| {
                            state
                                .computers
                                .get(&self.computer)
                                .map(|view| view.name.clone())
                        })
                        .unwrap_or_else(|| self.computer.to_string());
                    format!("{name} is offline, so nothing can run there now")
                })?;
            return Ok((link, None));
        }
        let worker = self
            .workers
            .as_ref()
            .ok_or_else(|| "this Space does not run managed Desktops".to_owned())?;
        let restore = worker.needs_workspace_restore(self.computer);
        // A Worker already online is hot: hold demand for this turn and go.
        if let Some(link) = self.links.link(self.computer)
            && !link.is_closed()
            && worker.draining_reason(self.computer).is_none()
        {
            let kind = if restore { "restore" } else { "hot" };
            if let Some((outcome, message)) = self.stopped_or_inactive() {
                self.record(kind, outcome, 0);
                return Err(message);
            }
            if self.budget.is_some_and(|budget| {
                budget.as_microseconds() <= neha::time::Timestamp::now().as_microseconds()
            }) {
                self.record(kind, "timeout", 0);
                return Err("the run exceeded its time budget".to_owned());
            }
            self.record(kind, "ready", 0);
            let guard = worker.acquire_run_demand(self.computer, self.run, self.acting);
            return Ok((link, Some(guard)));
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
        let mut window =
            WaitWindow::new(tokio::time::Instant::now(), wake_timeout, self.pull_timeout);
        window.observe(worker.pulling(self.computer), tokio::time::Instant::now());
        let budget_deadline = self.budget.map(|budget| {
            let remaining = budget
                .as_microseconds()
                .saturating_sub(neha::time::Timestamp::now().as_microseconds());
            tokio::time::Instant::now() + Duration::from_micros(remaining.max(0) as u64)
        });
        // A select guard is evaluated before its future is polled. Checking
        // the already-set values explicitly keeps a pre-set stop or Pod drain
        // from being missed by a receiver that treats them as already read.
        if let Some((outcome, message)) = self.stopped_or_inactive() {
            self.record(kind, outcome, started.elapsed().as_millis() as u64);
            return Err(message);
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
                                return Err(refusal.privacy_safe().message());
                            }
                        },
                        _ = stop.changed() => {
                            if *stop.borrow() {
                                self.record(kind, "cancelled", started.elapsed().as_millis() as u64);
                                return Err("the run was stopped".to_owned());
                            }
                        }
                        _ = runs_drain.changed() => {
                            if *runs_drain.borrow() {
                                self.record(kind, "pod_draining", started.elapsed().as_millis() as u64);
                                return Err("this Space is moving to another host".to_owned());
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
                                return Err(view.reason);
                            }
                        }
                        _ = admission_pull.changed() => {
                            window.observe(worker.pulling(self.computer), tokio::time::Instant::now());
                        }
                        _ = status_tick.tick() => {
                            window.observe(worker.pulling(self.computer), tokio::time::Instant::now());
                            if let Some((outcome, message)) = self.stopped_or_inactive() {
                                self.record(kind, outcome, started.elapsed().as_millis() as u64);
                                return Err(message);
                            }
                        }
                        _ = tokio::time::sleep_until(admission_deadline) => {
                            // The pull may have started or finished in this
                            // select turn. Re-read it before ending the wait;
                            // a just-finished pull gets its full attach window.
                            window.observe(
                                worker.pulling(self.computer),
                                tokio::time::Instant::now(),
                            );
                            let extended = budget_deadline.map_or(window.deadline(), |budget| {
                                budget.min(window.deadline())
                            });
                            if tokio::time::Instant::now() < extended {
                                continue;
                            }
                            self.record(kind, "timeout", started.elapsed().as_millis() as u64);
                            return Err("the Computer did not come online in time".to_owned());
                        }
                    }
                }
            }
            None => false,
        };
        window.observe(worker.pulling(self.computer), tokio::time::Instant::now());
        let now = tokio::time::Instant::now();
        let wait_deadline =
            budget_deadline.map_or(window.deadline(), |budget| budget.min(window.deadline()));
        if now >= wait_deadline {
            self.record(kind, "timeout", started.elapsed().as_millis() as u64);
            return Err("the Computer did not come online in time".to_owned());
        }
        if let Some((outcome, message)) = self.stopped_or_inactive() {
            self.record(kind, outcome, started.elapsed().as_millis() as u64);
            return Err(message);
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
                    return Err(view.reason);
                }
                let Some(generation) = drain_generation else {
                    self.record(kind, "draining", started.elapsed().as_millis() as u64);
                    return Err(view.reason);
                };
                if !worker.clear_draining_if_generation(self.computer, generation) {
                    self.record(kind, "draining", started.elapsed().as_millis() as u64);
                    return Err(worker
                        .drain(self.computer)
                        .map_or(view.reason, |now| now.reason));
                }
            }
        } else if let Some(view) = worker.drain(self.computer) {
            self.record(kind, "draining", started.elapsed().as_millis() as u64);
            return Err(view.reason);
        }
        if let Some((outcome, message)) = self.stopped_or_inactive() {
            self.record(kind, outcome, started.elapsed().as_millis() as u64);
            return Err(message);
        }
        // Subscribe before reading start-failure generation and acquiring
        // demand so a failure observed on this demand is never missed, while
        // any failure recorded before this wake attempt is ignored.
        let mut start_failure = worker.start_failure_changes();
        let start_failure_generation = worker.start_failure_generation(self.computer);
        let guard = worker.acquire_run_demand(self.computer, self.run, self.acting);
        let mut links = self.links.changes();
        let mut pull = worker.pull_changes();
        let mut drain = worker.drain_changes();
        // Subscribe first, then check: a Worker that came online between the
        // two is seen by the check, and one that comes later by the change.
        loop {
            if let Some((outcome, message)) = self.stopped_or_inactive() {
                self.record(kind, outcome, started.elapsed().as_millis() as u64);
                drop(guard);
                return Err(message);
            }
            window.observe(worker.pulling(self.computer), tokio::time::Instant::now());
            let deadline =
                budget_deadline.map_or(window.deadline(), |budget| budget.min(window.deadline()));
            // A ready link and the deadline can become ready in the same
            // select turn; the deadline wins so a bind never exceeds its wait.
            if tokio::time::Instant::now() >= deadline {
                self.record(kind, "timeout", started.elapsed().as_millis() as u64);
                drop(guard);
                return Err("the Computer did not come online in time".to_owned());
            }
            if let Some(link) = self.links.link(self.computer)
                && !link.is_closed()
                && worker.draining_reason(self.computer).is_none()
            {
                self.record(kind, "ready", started.elapsed().as_millis() as u64);
                return Ok((link, Some(guard)));
            }
            if let Some(reason) = worker.draining_reason(self.computer) {
                self.record(kind, "draining", started.elapsed().as_millis() as u64);
                drop(guard);
                return Err(reason);
            }
            if let Some((message, at)) = worker.pull_failure(self.computer)
                && at >= started
            {
                self.record(kind, "pull_failed", started.elapsed().as_millis() as u64);
                drop(guard);
                return Err(message);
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
                return Err("the Computer could not be started".to_owned());
            }
            tokio::select! {
                _ = stop.changed() => {
                    if *stop.borrow() {
                        self.record(kind, "cancelled", started.elapsed().as_millis() as u64);
                        drop(guard);
                        return Err("the run was stopped".to_owned());
                    }
                }
                _ = runs_drain.changed() => {
                    if *runs_drain.borrow() {
                        self.record(kind, "pod_draining", started.elapsed().as_millis() as u64);
                        drop(guard);
                        return Err("this Space is moving to another host".to_owned());
                    }
                }
                _ = links.recv() => {}
                _ = drain.changed() => {}
                _ = pull.changed() => {}
                _ = start_failure.changed() => {}
                _ = status_tick.tick() => {}
                _ = tokio::time::sleep_until(deadline) => {
                    // A pull transition in the same select turn may have
                    // extended the window; re-read before timing out.
                    window.observe(
                        worker.pulling(self.computer),
                        tokio::time::Instant::now(),
                    );
                    let extended = budget_deadline
                        .map_or(window.deadline(), |budget| budget.min(window.deadline()));
                    if tokio::time::Instant::now() < extended {
                        continue;
                    }
                    self.record(kind, "timeout", started.elapsed().as_millis() as u64);
                    drop(guard);
                    return Err("the Computer did not come online in time".to_owned());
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

/// The longest wait a pre-v17 Computer accepts on `HostFrame::ProcessRead`.
pub(crate) const LEGACY_PROCESS_READ_WAIT_MS: u64 = 30_000;

/// Returns whether a File delivery path names an unambiguously absolute path
/// in the target Computer's path style.
///
/// A pre-21 daemon cannot receive the Run's working directory on a File
/// delivery, so only a path that resolves the same way without it may be sent
/// to one. A Windows Computer treats a drive-letter path as absolute while a
/// POSIX Computer treats `C:/out.txt` as a relative name, so the classification
/// follows the Computer's declared style. Rooted but drive-less Windows paths
/// and drive-relative paths stay in the relative class: refusing them on an old
/// daemon is safer than letting them land in the Bot's folder.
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
    /// repeated wake timeouts on subsequent actions of the same turn. Local
    /// Computers leave this unset so an offline machine that reconnects mid-Run
    /// stays reachable.
    hosted_bind_failure: std::sync::Mutex<Option<String>>,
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
    /// The picture the last action returned, until the loop takes it.
    ///
    /// One slot: the loop takes the picture right after the action that made
    /// it, before it runs another action.
    picture: std::sync::Mutex<Option<Picture>>,
    /// Whether this Computer is a Hosted one billed by wake time.
    ///
    /// A Hosted background process carries its lifetime limit in the start
    /// frame, so the Worker enforces the same two-hour cap locally even while
    /// the Space cannot see it.
    hosted: bool,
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
            picture: std::sync::Mutex::new(None),
            hosted: false,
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
            picture: std::sync::Mutex::new(None),
            hosted: false,
        }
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
    fn memoized_bind_failure(&self) -> Option<String> {
        self.hosted_bind_failure.lock().ok()?.clone()
    }

    /// Returns the live channel, binding it once when this runtime is lazy.
    ///
    /// The fast path reads the bound channel and returns it while it can still
    /// take frames. A closed channel is replaced on the slow path only: the
    /// rebind lock bounds concurrent binds, the new channel and its demand
    /// exist before the old ones drop, and a failed rebind releases the dead
    /// channel's demand instead of keeping its Computer awake.
    async fn ensure_link(&self) -> Result<Arc<ComputerLink>, String> {
        if self
            .connector
            .as_ref()
            .is_some_and(|connector| connector.hosted)
            && let Some(reason) = self.memoized_bind_failure()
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
        if let Some(reason) = self.memoized_bind_failure() {
            return Err(reason);
        }
        let connector = self
            .connector
            .as_ref()
            .ok_or_else(|| "this runtime has no Computer".to_owned())?;
        match connector.bind().await {
            Ok((link, demand)) => {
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
            Err(reason) => {
                // The dead channel's demand only kept a Worker that is already
                // gone up: releasing it now lets its Computer stop instead of
                // staying awake for a Run that can no longer reach it.
                if let Some(dead) = self.take_dead_link() {
                    dead.release();
                }
                if connector.hosted
                    && let Ok(mut failed) = self.hosted_bind_failure.lock()
                {
                    *failed = Some(reason.clone());
                }
                Err(reason)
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
    ///
    /// A run checks it before delivering a Vault file credential: a Computer
    /// speaking an older version cannot receive one.
    #[must_use]
    pub fn channel_version(&self) -> Option<u32> {
        self.link
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|bound| bound.link.channel_version())
    }

    /// Binds the live channel when this runtime is lazy and returns the channel
    /// version it negotiated.
    ///
    /// An action that delivers Vault credentials binds before auditing use so
    /// an offline Computer or a channel that predates file credentials refuses
    /// without recording a `neha.vault.used` event that never reached it.
    pub async fn bind_channel_version(&self) -> Result<u32, String> {
        self.ensure_link().await.map(|link| link.channel_version())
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
    ///
    /// A Space sends it only to a Computer that speaks
    /// [`neha_computer::channel::WORKSPACE_MANAGEMENT_VERSION`]; an older
    /// daemon keeps using the Bot's identifier.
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

    /// Returns the Bot folder to put on a frame for a Computer at `version`.
    fn framed_bot_folder(&self, version: u32) -> Option<String> {
        (version >= neha_computer::channel::WORKSPACE_MANAGEMENT_VERSION)
            .then(|| self.bot_folder.clone())
            .flatten()
    }

    /// Returns whether a frame to a Computer at `version` asks it to ensure
    /// its shared folder.
    fn framed_ensure_shared(&self, version: u32) -> bool {
        version >= neha_computer::channel::WORKSPACE_MANAGEMENT_VERSION && self.ensure_shared
    }

    /// Returns the pinned working directory to put on a frame for a Computer
    /// at `version`.
    fn framed_workspace(&self, version: u32) -> Option<String> {
        (version >= neha_computer::channel::WORKSPACE_MANAGEMENT_VERSION)
            .then(|| self.workspace.clone())
            .flatten()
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

    /// Records the picture one result carried, when the action may make one
    /// and it is a JPEG the loop can read.
    ///
    /// Only a screenshot or an image file read makes a picture: a paired
    /// Computer that answers another action with a JPEG must not make a Model
    /// read pixels it never asked for. The slot holds at most the last action's
    /// picture: an action that made none, failed, or timed out leaves none
    /// behind. A picture this build cannot use is ignored, because the action
    /// itself still succeeded and its result must not be lost over a broken
    /// image.
    fn keep_picture(
        &self,
        may_carry_picture: bool,
        status: ActionStatus,
        picture: Option<PictureBytes>,
    ) {
        let picture = picture
            .filter(|_| may_carry_picture && status == ActionStatus::Succeeded)
            .and_then(PictureBytes::into_picture);
        if let Ok(mut slot) = self.picture.lock() {
            *slot = picture;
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
        mut action: Action,
        screen_generation: Option<u64>,
    ) -> impl std::future::Future<Output = ActionResult> + Send {
        async move {
            // The picture a result may carry belongs to this action alone, and
            // only a screenshot or an image file read makes one. The kind is
            // read before the action leaves, so nothing the answer says can
            // change it.
            let may_carry_picture = matches!(
                &action,
                Action::Screen {
                    command: ScreenCommand::Screenshot
                        | ScreenCommand::AppObserve {
                            screenshot: true,
                            ..
                        }
                } | Action::ReadFile { .. }
            );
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
            let answer = loop {
                let link = match self.ensure_link().await {
                    Ok(link) => link,
                    Err(reason) => {
                        zeroize_action_secret(&mut action);
                        return ActionResult::failed(reason);
                    }
                };
                // A lazy bind learns the channel version only now. Refuse file
                // credentials an older channel would silently drop instead of
                // recording a Vault use that never reached the Computer.
                if !secret_files.is_empty()
                    && action_accepts_vault_delivery(&action)
                    && link.channel_version() < neha_computer::channel::SECRET_FILES_VERSION
                {
                    zeroize_action_secret(&mut action);
                    return ActionResult::failed(format!(
                        "this Computer speaks channel version {}, which cannot receive the Vault file credential(s) this action needs; update the Computer to version {} and reconnect it, then try again",
                        link.channel_version(),
                        neha_computer::channel::SECRET_FILES_VERSION
                    ));
                }
                // Re-check after `ensure_link()` in case the Computer
                // reconnected on an older channel between dispatch
                // preparation and bind: never serialize plaintext secret
                // bytes onto a `< v16` channel.
                if matches!(
                    &action,
                    Action::Screen {
                        command: ScreenCommand::TypeSecret { .. }
                            | ScreenCommand::AppTypeSecret { .. }
                    }
                ) && let Some(reason) = secret_screen_version_refusal(link.channel_version())
                {
                    zeroize_action_secret(&mut action);
                    return ActionResult::failed(reason);
                }
                if matches!(&action, Action::AppendFile { .. })
                    && let Some(reason) = append_file_version_refusal(link.channel_version())
                {
                    return ActionResult::failed(reason);
                }
                // A daemon that predates Hosted browser tools or the horizontal
                // scroll axis closes its channel on a command or field it
                // cannot decode. Refuse before anything is serialized.
                if let Action::Screen { command } = &action {
                    if command.is_browser()
                        && let Some(reason) = browser_cdp_version_refusal(link.channel_version())
                    {
                        zeroize_action_secret(&mut action);
                        return ActionResult::failed(reason);
                    }
                    if command.has_horizontal_scroll()
                        && let Some(reason) =
                            horizontal_scroll_version_refusal(link.channel_version())
                    {
                        return ActionResult::failed(reason);
                    }
                }
                // Take a one-shot grant only once the bind and the channel
                // version check passed: a failed bind must not consume it, and
                // a retry of the same action must not take it twice.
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
                    self.timeout,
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
                        self.framed_bot_folder(link.channel_version()),
                        self.framed_ensure_shared(link.channel_version()),
                        self.framed_workspace(link.channel_version()),
                    ),
                )
                .await;
                match answer {
                    Ok(RequestAttempt::NotSentClosed)
                        if self.connector.is_some() && rebinds == 0 =>
                    {
                        // Nothing ran on the old channel: bind the
                        // replacement and send the same action on it once.
                        rebinds += 1;
                    }
                    other => break other,
                }
            };
            // The picture belongs to the answer it arrived with, so no later
            // request can be credited with it. A cancelled or timed-out answer
            // carries none: its slot is cleared for the action that failed.
            let (result, picture) = match answer {
                Ok(RequestAttempt::Answered(Answer::ActionResult { result, picture })) => {
                    (result, picture)
                }
                Ok(RequestAttempt::Answered(Answer::Bytes(_))) => (
                    ActionResult::failed("the Computer answered an action with bytes"),
                    None,
                ),
                Ok(RequestAttempt::Answered(Answer::ScreenGeometryApplied { .. })) => (
                    ActionResult::failed(
                        "the Computer answered an action with a screen size answer",
                    ),
                    None,
                ),
                Ok(RequestAttempt::Answered(Answer::WorkspaceUpdated { .. })) => (
                    ActionResult::failed(
                        "the Computer answered an action with a working directory answer",
                    ),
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
                    None,
                ),
                Ok(RequestAttempt::Answered(Answer::Failed(message))) => {
                    (ActionResult::failed(message), None)
                }
                Ok(RequestAttempt::Answered(Answer::Gone(message))) => (
                    ActionResult {
                        status: ActionStatus::Unknown,
                        output: ToolOutput::full(message.clone()),
                        error: Some(message),
                    },
                    None,
                ),
                // No channel could take a frame that never left, so the
                // action's outcome is unknown and it is not sent again.
                Ok(RequestAttempt::NotSentClosed) => (
                    ActionResult {
                        status: ActionStatus::Unknown,
                        output: ToolOutput::full(OFFLINE.to_owned()),
                        error: Some(OFFLINE.to_owned()),
                    },
                    None,
                ),
                Err(_) => (
                    ActionResult {
                        status: ActionStatus::TimedOut,
                        output: ToolOutput::full("timed out"),
                        error: Some("timed out".to_owned()),
                    },
                    None,
                ),
            };
            self.keep_picture(may_carry_picture, result.status, picture);
            zeroize_action_secret(&mut action);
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
        // A lazy runtime binds its channel on the first call, which also holds
        // the Run's demand against the Worker: a process_start may be the first
        // thing a Run does on a sleeping Computer. A channel that closed before
        // the frame left moves the call to the replacement channel; a frame
        // that may have run is never replayed, so the call gets at most one
        // such retry.
        let mut rebinds = 0u8;
        let answer = loop {
            let link = match self.ensure_link().await {
                Ok(link) => link,
                Err(message) => return ActionResult::failed(message),
            };
            let version = link.channel_version();
            // The gate belongs here, not only at the caller: a lazy runtime has
            // no negotiated version until this bind, a replacement channel may
            // speak another version, and a frame an older daemon does not know
            // would drop the whole channel or silently ignore `cwd` /
            // `wait_for_exit`.
            if let Some(reason) = process_call_version_refusal(version, &call, owner_key) {
                return ActionResult::failed(reason);
            }
            let bot = self.bot.to_string();
            let run = run.to_string();
            let bot_folder = self.framed_bot_folder(version);
            let ensure_shared = self.framed_ensure_shared(version);
            let workspace = self.framed_workspace(version);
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
                    ..
                } => {
                    let max_wait_ms = if version < neha_computer::channel::PROCESS_CWD_WAIT_VERSION
                    {
                        LEGACY_PROCESS_READ_WAIT_MS
                    } else {
                        neha_computer::local::MAX_PROCESS_WAIT.as_millis() as u64
                    };
                    let wait_ms = wait_ms.min(max_wait_ms);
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
                        },
                        timeout,
                    )
                }
                neha_computer::ProcessCall::Write {
                    session,
                    input,
                    signal,
                    watch_idle_secs,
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
                other => break other,
            }
        };
        match answer {
            Ok(RequestAttempt::Answered(Answer::ActionResult { result, .. })) => result,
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
            },
            // The frame never left, and a process call is not replayed: the
            // call's outcome is the same unknown as a channel that went away.
            Ok(RequestAttempt::NotSentClosed) => ActionResult {
                status: ActionStatus::Unknown,
                output: ToolOutput::full(OFFLINE.to_owned()),
                error: Some(OFFLINE.to_owned()),
            },
            Err(_) => ActionResult {
                status: ActionStatus::TimedOut,
                output: ToolOutput::full("timed out"),
                error: Some("timed out".to_owned()),
            },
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
            .and_then(|mut picture| picture.take())
    }

    fn put_picture(&self, picture: Picture) {
        if let Ok(mut slot) = self.picture.lock() {
            *slot = Some(picture);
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
            let answer = loop {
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
                        self.framed_bot_folder(link.channel_version()),
                        self.framed_workspace(link.channel_version()),
                    ),
                )
                .await;
                match answer {
                    Ok(RequestAttempt::NotSentClosed)
                        if self.connector.is_some() && rebinds == 0 =>
                    {
                        rebinds += 1;
                    }
                    other => break other,
                }
            };
            match answer {
                Ok(RequestAttempt::Answered(Answer::Bytes(bytes))) => Ok(bytes),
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
                Err(_) => Err(ByteError::TimedOut(
                    "the Computer did not answer in time".to_owned(),
                )),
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
            let answer = loop {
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
                // Re-check the channel version inside the loop: a replacement
                // channel may speak a version that would ignore the working
                // directory the frame carries.
                if working_dir.is_some()
                    && let Some(reason) = write_working_dir_version_refusal(link.channel_version())
                {
                    return Err(ByteError::Failed(reason));
                }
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
                        self.framed_bot_folder(link.channel_version()),
                        self.framed_workspace(link.channel_version()),
                    ),
                )
                .await;
                match answer {
                    Ok(RequestAttempt::NotSentClosed)
                        if self.connector.is_some() && rebinds == 0 =>
                    {
                        rebinds += 1;
                    }
                    other => break other,
                }
            };
            match answer {
                // A File delivery is acknowledged with no bytes back, or with
                // a successful action result.
                Ok(RequestAttempt::Answered(Answer::Bytes(_))) => Ok(()),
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
                Err(_) => Err(ByteError::TimedOut(
                    "the Computer did not answer in time".to_owned(),
                )),
            }
        }
    }
}

#[cfg(test)]
mod tests;
