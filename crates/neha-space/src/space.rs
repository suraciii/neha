//! The running Space, its startup sequence, and its background task lifecycle.

#[cfg(any(test, feature = "test-support"))]
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub(crate) mod computer_ready;
pub mod start;
pub(crate) mod workers;

pub use start::{
    Startup, prepare_start, start, start_with_ui, start_with_ui_prepared, start_with_ui_public,
};
#[cfg(feature = "test-support")]
pub use start::{start_with_clock, start_with_loopback_push, start_with_worker_config};

use axum::Router;
use neha::id::Id;
use neha::seq::Seq;
use tokio::net::TcpListener;

use crate::config::Storage;
use crate::seam::DelegatedModels;
use crate::server::{ServerError, SpaceOptions, SpaceServer};
use crate::space_tasks::SpaceTasks;
use neha_record_sql::store::StoreError;

/// Returns whether this Space's cluster node has self-fenced.
fn server_is_fenced(server: &SpaceServer) -> bool {
    server.is_fenced()
}

/// Stops billing admissions, closes the server, drains runs and background
/// tasks, waits for accepted sockets, and flushes open compute billing slices
/// when `should_flush()` holds.
async fn stop_and_flush_billing(
    server: &SpaceServer,
    tasks: &SpaceTasks,
    should_flush: impl Fn() -> bool,
    socket_grace: Duration,
    #[cfg(any(test, feature = "test-support"))] fenced_wait_tracker: Option<
        &Arc<FencedSocketWaitTracker>,
    >,
) {
    // Stop billing admissions first: a handshake that resumes after the
    // bounded socket wait must not open a session the final flush cannot
    // see.
    if let Some(meter) = server.compute_meter() {
        meter.stop_accepting();
    }
    server.close();
    server.runs.shutdown().await;
    // Let the outbound followers finish their short buffered flushes before
    // the task set aborts them. A fenced Pod must not send external requests
    // or spend the flush budget.
    if should_flush() {
        server
            .wait_for_outbound_flush(crate::server::channel_outbound::OUTBOUND_FLUSH_WAIT)
            .await;
    }
    tasks.shutdown().await;
    #[cfg(any(test, feature = "test-support"))]
    let _wait = fenced_wait_tracker.map(FencedSocketWaitTracker::enter);
    let _ = tokio::time::timeout(socket_grace, server.wait_for_accepted_sockets()).await;
    // Settle every session that survived the drain while the store is
    // still open (skipped when fenced so a fenced Pod never appends).
    if should_flush()
        && let Some(meter) = server.compute_meter()
    {
        meter.flush_all().await;
    }
}

/// How long a normal stop waits for accepted WebSocket handlers to finish
/// flushing their close frames before the runtime drops.
const STOP_SOCKET_CLOSE_GRACE: Duration = Duration::from_secs(10);

/// How long a fenced unload waits for accepted sockets.
///
/// A fenced Pod has no graceful `1012` handshake to finish and must clear a
/// multi-Space deployment inside its fatal unload budget; the short bound keeps
/// several wedged peers from consuming that budget.
const FENCED_SOCKET_CLOSE_GRACE: Duration = Duration::from_secs(2);

/// Instance-scoped observer tracking peak concurrent fenced socket waits in a test.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub struct FencedSocketWaitTracker {
    active: std::sync::atomic::AtomicUsize,
    peak: std::sync::atomic::AtomicUsize,
}

#[cfg(any(test, feature = "test-support"))]
impl FencedSocketWaitTracker {
    /// Creates an empty tracker.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn enter(self: &Arc<Self>) -> FencedSocketWaitGuard {
        let active = self
            .active
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        self.peak
            .fetch_max(active, std::sync::atomic::Ordering::SeqCst);
        FencedSocketWaitGuard {
            tracker: Arc::clone(self),
        }
    }

    /// Returns the peak number of concurrent fenced socket waits observed.
    #[must_use]
    pub fn peak(&self) -> usize {
        self.peak.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(any(test, feature = "test-support"))]
struct FencedSocketWaitGuard {
    tracker: Arc<FencedSocketWaitTracker>,
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for FencedSocketWaitGuard {
    fn drop(&mut self) {
        self.tracker
            .active
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// How long a Standalone drain waits for its Hosted Computer workers to stop
/// before continuing with the checkpoint.
const STOP_WORKERS_DRAIN_GRACE: Duration = Duration::from_secs(5);

/// Stops every Hosted Computer worker for this Space without closing the server.
///
/// A drain skips an Asleep worker whose channel is offline: there is nothing
/// running to stop, and the Supervisor may be unreachable during deployment.
async fn stop_hosted_workers(server: &SpaceServer, skip_asleep: bool) -> Result<(), String> {
    let hosted: Vec<Id> = server
        .state
        .read()
        .map(|state| {
            state
                .computers
                .values()
                .filter(|computer| computer.kind == "hosted")
                .map(|computer| computer.id)
                .collect()
        })
        .unwrap_or_default();
    let Some(workers) = server.worker_runtime.clone() else {
        return Ok(());
    };
    let computers: Vec<Id> = hosted
        .into_iter()
        .filter(|computer| {
            !(skip_asleep
                && workers.phase(*computer) == crate::workers::WorkerPhase::Asleep
                && !server.links.online(*computer))
        })
        .collect();
    let mut stops = tokio::task::JoinSet::new();
    for computer in computers {
        let workers = Arc::clone(&workers);
        stops.spawn(async move {
            // A reconcile task may still be finishing a Supervisor call for
            // this Computer. Continue stopping the remaining Workers on error
            // so one failed stop cannot orphan the rest.
            let _lifecycle = workers.lock_lifecycle(computer).await;
            (computer, workers.stop(computer).await)
        });
    }
    let mut first_error = None;
    while let Some(joined) = stops.join_next().await {
        match joined {
            Ok((_, Ok(()))) => {}
            Ok((computer, Err(error))) => {
                tracing::warn!(
                    target: "neha::hosting",
                    computer = %computer,
                    error = %error,
                    "a Hosted Computer worker did not stop for a stopping Space"
                );
                first_error
                    .get_or_insert_with(|| "a Hosted Computer worker could not stop".to_owned());
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::hosting",
                    error = %error,
                    "a Hosted Computer worker stop task failed for a stopping Space"
                );
                first_error
                    .get_or_insert_with(|| "a Hosted Computer worker could not stop".to_owned());
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Stops every Hosted Computer worker before a Space stops serving.
async fn park_workers(server: &SpaceServer) -> Result<(), String> {
    server.close();
    stop_hosted_workers(server, false).await
}

/// Closes a partially activated Space and releases its lease unless fenced.
async fn abort_server(server: &SpaceServer, tasks: &SpaceTasks) {
    server.close();
    server.runs.shutdown().await;
    tasks.shutdown().await;
    if !server_is_fenced(server) {
        let _ = server.store.checkpoint().await;
    }
}

/// Closes a Space whose open a Pod drain refused, checkpointing for a handoff.
///
/// Returns whether the caller should fire an eager handoff wake.
async fn abort_drained_server(
    server: &SpaceServer,
    tasks: &SpaceTasks,
    is_fenced: &(dyn Fn() -> bool + Sync),
) -> bool {
    let fenced = || is_fenced() || server_is_fenced(server);
    if fenced() {
        server.close();
        server.runs.shutdown().await;
        tasks.shutdown().await;
        return false;
    }
    server.begin_pod_drain();
    server.close();
    server.runs.shutdown().await;
    tasks.shutdown().await;
    if fenced() {
        return false;
    }
    match server.store.checkpoint_for_drain().await {
        Ok(unfinished) => unfinished && !fenced(),
        Err(StoreError::AlreadyOwned) => false,
        Err(error) => {
            tracing::error!(
                target: "neha::cluster",
                event = "cluster.drain_checkpoint_failed",
                space = %server.space_id,
                error = %error,
                "the refused open could not checkpoint; settling its wakeup and lease release"
            );
            if fenced() {
                return false;
            }
            match server.store.settle_handoff().await {
                Ok(()) => !fenced(),
                Err(StoreError::AlreadyOwned) => false,
                Err(_) => !fenced(),
            }
        }
    }
}

/// How a host unloads a live [`HostedSpace`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnloadMode {
    /// Stop immediately without releasing the lease (e.g. Pod fenced).
    Fenced,
    /// Stop, park hosted workers, checkpoint (or passivate), and release lease.
    Stop {
        /// Persist passivation state instead of a plain checkpoint.
        passivate: bool,
    },
    /// Graceful Pod drain: reach a safe point for active Runs up to `budget`,
    /// optionally park hosted workers when `!handoff`, flush billing, drain the
    /// store, and commit the handoff checkpoint.
    ///
    /// After [`HostedSpace::unload`] returns without fencing, the caller must
    /// remove the Space from its serving table and then call
    /// [`HostedSpace::close`] so accepted sockets answer `1012` only after the
    /// handoff checkpoint and removal.
    Drain {
        /// Maximum time to wait for active Runs to reach a safe point.
        budget: Duration,
        /// Whether a successor Owner will serve the Space (Cluster handoff).
        handoff: bool,
    },
}

/// Result of unloading a [`HostedSpace`].
#[derive(Debug)]
pub struct UnloadOutcome {
    /// Whether the Pod was fenced before or during the unload, so checkpoint,
    /// handoff settle, and wake steps were skipped and the Space is already closed.
    pub fenced: bool,
    /// Outcome of the final checkpoint or passivation commit.
    pub checkpoint_result: Result<(), StoreError>,
    /// Whether the caller should trigger an eager handoff wake for the next Owner.
    pub wake_after_handoff: bool,
    /// Whether this unload stopped background tasks and parked hosted workers
    /// as part of a non-handoff drain.
    pub parked_workers: bool,
}

/// A delegated Space being activated by a Control Plane host before it is
/// published to the serving table.
pub struct OpeningSpace {
    server: Arc<SpaceServer>,
    tasks: SpaceTasks,
    /// Disarmed when transferred to [`HostedSpace`] or explicitly aborted;
    /// dropping an armed `OpeningSpace` closes the server and aborts tracked
    /// background tasks so async cancellation cannot leak them.
    armed: bool,
}

impl OpeningSpace {
    /// Opens a delegated Space and wires fatal projection cancellation to its
    /// background task set.
    pub async fn open(options: SpaceOptions) -> Result<Self, ServerError> {
        let server = Arc::new(SpaceServer::open_delegated(options).await?);
        let tasks = SpaceTasks::new();
        server.store.add_fatal_handler({
            let tasks = tasks.clone();
            Arc::new(move || tasks.abort_all())
        });
        Ok(Self {
            server,
            tasks,
            armed: true,
        })
    }

    /// Returns the underlying Space server for directory/provisioning steps
    /// performed before background tasks start.
    #[must_use]
    pub fn server(&self) -> &Arc<SpaceServer> {
        &self.server
    }

    /// Configures the local browser host advertised to paired Computers.
    pub fn set_local_host(&self, public_host: String) {
        self.server.links.set_public_host(Some(public_host));
    }

    /// Configures the callback origin Bot runs use to reach this Space.
    pub fn set_bot_url(&self, url: String) -> Result<(), &'static str> {
        self.server
            .runtime
            .lock()
            .map_err(|_| "the Space runtime state is unavailable")?
            .url = Some(url);
        Ok(())
    }

    /// Starts asynchronous billing reconciliation tasks tracked under this Space.
    pub fn start_billing_reconciliation(&self, delegated_models: Option<Arc<dyn DelegatedModels>>) {
        if let Some(delegated) = delegated_models
            && let Ok(parsed_space_id) = self.server.space_id.parse::<Id>()
        {
            let store = self.server.store.record().clone();
            let subjects = self.server.plane.identity.subject_resolver();
            let worker_runtime = self.server.plane.worker_runtime.clone();
            let unsynced = Arc::clone(&self.server.plane.unsynced_deployment);
            self.tasks.spawn(async move {
                neha_record::billing::reconcile_unsynced_deployment_usage(
                    store.as_ref(),
                    &delegated,
                    parsed_space_id,
                    Some(subjects.as_ref()),
                    worker_runtime
                        .as_deref()
                        .map(|worker| worker as &dyn neha_record::billing::BillingNotifier),
                    Some(unsynced.as_ref()),
                )
                .await;
            });
        }
        if let Some(meter) = self.server.compute_meter() {
            let meter = Arc::clone(meter);
            self.tasks.spawn(async move {
                meter.reconcile_unsynced().await;
            });
        }
    }

    /// Returns the Record cursor prior to Run recovery, so the push follower
    /// observes Runs that recovery fails.
    pub async fn last_seq(&self) -> Result<Seq, StoreError> {
        self.server.store.last_seq().await
    }

    /// Synchronizes installed built-in official plugins with this Neha release.
    ///
    /// Runs before the push cursor and Run recovery, so a resumed Run sees
    /// this build's embedded Skills. A failure never blocks opening the Space.
    pub async fn sync_builtin_plugins(&self) {
        let context = self.server.plane.dispatch_context(Id::new());
        crate::commands::command_root(crate::commands::sync_builtin_plugins(
            &context.plugins_env(),
        ))
        .await;
    }

    /// Starts catalog refresh and recovers Runs interrupted before this open.
    pub async fn recover_runs(&self) -> Result<(), StoreError> {
        self.tasks
            .track(self.server.catalog.clone().spawn_background());
        self.server.recover_interrupted_runs().await
    }

    /// Starts push, expiry, automation, and worker background tasks, gating
    /// startup enqueues with `halt`.
    pub async fn start_background_tasks(
        &self,
        cursor: Seq,
        halt: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<(), String> {
        self.tasks.track(crate::push::spawn(
            crate::push::PushContext {
                push: Arc::clone(&self.server.push),
                store: Arc::clone(&self.server.store),
                state: self.server.state.clone(),
                events: self.server.events.clone(),
                host: Arc::clone(&self.server) as Arc<dyn crate::push::PushHost>,
                clock: self.server.clock().clone(),
            },
            cursor,
            self.server.subscribe_channel_stopping(),
        ));
        self.tasks.track(crate::server::channel_outbound::spawn(
            Arc::clone(&self.server),
            cursor,
        ));
        self.tasks.track(
            crate::commands::expiry_loop::spawn_with_halt(
                Arc::clone(&self.server.plane),
                self.server.run_deps(),
                self.server.subscribe_stopping(),
                Some(Arc::clone(&halt)),
            )
            .await?,
        );
        self.tasks.track(
            crate::commands::archive_loop::spawn_with_halt(
                Arc::clone(&self.server.plane),
                self.server.subscribe_stopping(),
                Some(Arc::clone(&halt)),
            )
            .await?,
        );
        self.tasks.track(
            crate::commands::automation_loop::spawn_with_halt(
                Arc::clone(&self.server.plane),
                self.server.run_deps(),
                self.server.subscribe_stopping(),
                Some(halt),
            )
            .await?,
        );
        self.tasks
            .track(crate::commands::process_sessions_loop::spawn(
                Arc::clone(&self.server.plane),
                self.server.subscribe_stopping(),
            ));
        self.tasks.track(crate::commands::retention_loop::spawn(
            Arc::clone(&self.server.plane),
            self.server.event_retention_policy,
            self.server.subscribe_stopping(),
        ));
        self.tasks
            .track(crate::commands::computers::spawn_auto_update(
                Arc::clone(&self.server.plane),
                self.server.subscribe_stopping(),
            ));
        if let Some(runtime) = self.server.worker_runtime.clone() {
            self.tasks
                .track(self::workers::spawn(Arc::clone(&self.server), runtime));
        }
        Ok(())
    }

    /// Wakes pending Run queues and finishes activation into a live [`HostedSpace`].
    pub fn finish(mut self) -> HostedSpace {
        self.armed = false;
        self.server.runs.arm_startup_reconnect_grace();
        self.server.runs.wake_all_deps(&self.server.run_deps());
        let server = Arc::clone(&self.server);
        self.tasks
            .spawn(async move { server.schedule_ready_tasks().await });
        let router = self.server.router();
        HostedSpace {
            server: Arc::clone(&self.server),
            router,
            tasks: self.tasks.clone(),
            #[cfg(any(test, feature = "test-support"))]
            fenced_wait_tracker: None,
        }
    }

    /// Aborts an incomplete activation and releases its lease.
    pub async fn abort(mut self) {
        abort_server(&self.server, &self.tasks).await;
        self.armed = false;
    }

    /// Aborts an activation interrupted by a Pod drain, committing the handoff
    /// checkpoint unless the Pod is fenced. Returns whether the caller should
    /// fire a handoff wake.
    pub async fn abort_for_drain(self) -> bool {
        self.abort_for_drain_with_fence(|| false).await
    }

    /// Aborts an activation interrupted by a Pod drain, checking `is_fenced`
    /// before handoff checkpoint/settle writes.
    pub async fn abort_for_drain_with_fence(
        mut self,
        is_fenced: impl Fn() -> bool + Send + Sync,
    ) -> bool {
        let wake = abort_drained_server(&self.server, &self.tasks, &is_fenced).await;
        self.armed = false;
        wake
    }
}

impl Drop for OpeningSpace {
    fn drop(&mut self) {
        if self.armed {
            self.server.close();
            self.tasks.abort_all();
        }
    }
}

/// A live Space managed by a multi-Space Control Plane host.
pub struct HostedSpace {
    /// The underlying Space server.
    pub server: Arc<SpaceServer>,
    router: Router,
    tasks: SpaceTasks,
    #[cfg(any(test, feature = "test-support"))]
    fenced_wait_tracker: Option<Arc<FencedSocketWaitTracker>>,
}

impl HostedSpace {
    /// Returns a clone of the HTTP/WebSocket router serving this Space.
    pub fn router(&self) -> Router {
        self.router.clone()
    }

    /// Closes this Space so it stops accepting new work and disconnects sockets.
    pub fn close(&self) {
        self.server.close();
    }

    /// Starts due background work after activation or an external wake.
    pub fn wake(&self) {
        self.server.wake();
    }

    /// Wakes this Space's Worker manager after a Hosting billing or credit
    /// change so running Hosted Computers re-check admission immediately.
    pub fn notify_compute_policy_changed(&self) {
        self.server.notify_compute_policy_changed();
    }

    /// Returns the Space identifier served by this runtime.
    #[must_use]
    pub fn space_id(&self) -> &str {
        &self.server.space_id
    }

    /// Returns whether this Space is closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.server.is_closed()
    }

    /// Returns whether this Space is draining and has closed either its server
    /// or its projected store for the final handoff checkpoint.
    #[must_use]
    pub fn is_draining_store_closed(&self) -> bool {
        self.server.pod_draining() && (self.server.is_closed() || self.server.store.is_closed())
    }

    /// Waits until this Space closes, bounded by `grace`.
    pub async fn wait_for_close(&self, grace: Duration) {
        let mut stopping = self.server.subscribe_stopping();
        if !self.server.is_closed() {
            let _ = tokio::time::timeout(grace, stopping.recv()).await;
        }
    }

    /// Waits up to `grace` for accepted WebSocket handlers to finish flushing
    /// their close frames. Returns `true` if all handlers finished in time.
    pub async fn wait_for_accepted_sockets_bounded(&self, grace: Duration) -> bool {
        tokio::time::timeout(grace, self.server.wait_for_accepted_sockets())
            .await
            .is_ok()
    }

    /// Returns whether this Space is closed or has lost its writer lease.
    #[must_use]
    pub fn is_closed_or_lost_ownership(&self) -> bool {
        self.server.is_closed() || !self.server.is_live_owner()
    }

    /// Returns whether all four passivity conditions held for `idle_window`.
    #[must_use]
    pub fn passivation_due(&self, idle_window: Duration) -> bool {
        self.server.passivation_due(idle_window)
    }

    /// Closes a fully constructed Space that failed a late publication check.
    pub async fn abort(&self) {
        abort_server(&self.server, &self.tasks).await;
    }

    /// Closes a fully constructed Space refused by a Pod drain, committing the
    /// handoff checkpoint. Returns whether the caller should fire a handoff wake.
    pub async fn abort_for_drain(&self) -> bool {
        self.abort_for_drain_with_fence(|| false).await
    }

    /// Closes a fully constructed Space refused by a Pod drain, checking
    /// `is_fenced` before handoff checkpoint/settle writes.
    pub async fn abort_for_drain_with_fence(
        &self,
        is_fenced: impl Fn() -> bool + Send + Sync,
    ) -> bool {
        abort_drained_server(&self.server, &self.tasks, &is_fenced).await
    }

    /// Unloads this Space according to `mode`.
    pub async fn unload(&self, mode: UnloadMode) -> UnloadOutcome {
        self.unload_with_fence(mode, || false).await
    }

    /// Unloads this Space according to `mode`, re-checking `is_fenced` across
    /// drain waits so a mid-drain Pod fence skips Worker stops, billing flush,
    /// checkpoint, handoff settle, and wake.
    pub async fn unload_with_fence(
        &self,
        mode: UnloadMode,
        is_fenced: impl Fn() -> bool + Send + Sync,
    ) -> UnloadOutcome {
        let fenced = || is_fenced() || server_is_fenced(&self.server);
        match mode {
            UnloadMode::Fenced => {
                stop_and_flush_billing(
                    &self.server,
                    &self.tasks,
                    || false,
                    FENCED_SOCKET_CLOSE_GRACE,
                    #[cfg(any(test, feature = "test-support"))]
                    self.fenced_wait_tracker.as_ref(),
                )
                .await;
                UnloadOutcome {
                    fenced: true,
                    checkpoint_result: Ok(()),
                    wake_after_handoff: false,
                    parked_workers: false,
                }
            }
            UnloadMode::Stop { passivate } => {
                if fenced() {
                    stop_and_flush_billing(
                        &self.server,
                        &self.tasks,
                        || false,
                        FENCED_SOCKET_CLOSE_GRACE,
                        #[cfg(any(test, feature = "test-support"))]
                        self.fenced_wait_tracker.as_ref(),
                    )
                    .await;
                    return UnloadOutcome {
                        fenced: true,
                        checkpoint_result: Ok(()),
                        wake_after_handoff: false,
                        parked_workers: false,
                    };
                }
                stop_and_flush_billing(
                    &self.server,
                    &self.tasks,
                    || !fenced(),
                    STOP_SOCKET_CLOSE_GRACE,
                    #[cfg(any(test, feature = "test-support"))]
                    None,
                )
                .await;
                if fenced() {
                    return UnloadOutcome {
                        fenced: true,
                        checkpoint_result: Ok(()),
                        wake_after_handoff: false,
                        parked_workers: false,
                    };
                }
                let _ = park_workers(&self.server).await;
                let checkpoint_result = if passivate {
                    self.server.store.prepare_passivation().await
                } else {
                    self.server.store.checkpoint().await
                };
                UnloadOutcome {
                    fenced: false,
                    checkpoint_result,
                    wake_after_handoff: false,
                    parked_workers: false,
                }
            }
            UnloadMode::Drain { budget, handoff } => {
                if fenced() {
                    stop_and_flush_billing(
                        &self.server,
                        &self.tasks,
                        || false,
                        FENCED_SOCKET_CLOSE_GRACE,
                        #[cfg(any(test, feature = "test-support"))]
                        self.fenced_wait_tracker.as_ref(),
                    )
                    .await;
                    return UnloadOutcome {
                        fenced: true,
                        checkpoint_result: Ok(()),
                        wake_after_handoff: false,
                        parked_workers: false,
                    };
                }
                // A drain never closes the runtime first: `close()` stops the
                // Run queue and would abort the attempts the drain is waiting
                // for. Mark the Space draining and wait for active pumps to
                // reach their next safe point.
                self.server.begin_pod_drain();
                if !self.server.runs.wait_for_drain(budget).await {
                    tracing::warn!(
                        target: "neha::cluster",
                        event = "cluster.drain_safe_point_timeout",
                        space = %self.server.space_id,
                        "the Space did not reach a safe point; aborting its active work"
                    );
                }
                // Re-check fencing after the safe-point wait: if the watchdog
                // fenced this Pod during the wait, another Owner may already
                // hold the Space, so skip Worker stops, billing flush,
                // checkpoint, settle, and wake.
                let mut is_now_fenced = fenced();
                if let Some(meter) = self.server.compute_meter() {
                    // No session may open after the flush below; a handler still
                    // in `on_connected` is refused instead of opening an unbilled one.
                    meter.stop_accepting();
                }
                if is_now_fenced {
                    self.server.close();
                }
                self.server.runs.shutdown().await;
                // The drain path never called `close()`, so ask the outbound
                // followers to flush before their task set is aborted. A
                // fenced Pod skips the flush wait and aborts at once.
                if !is_now_fenced {
                    self.server.stop_channel_outbound();
                    self.server
                        .wait_for_outbound_flush(
                            crate::server::channel_outbound::OUTBOUND_FLUSH_WAIT,
                        )
                        .await;
                }
                // Stop the background Workers manager before their Workers: a
                // live reconciler can restart an always_on Worker between stops.
                self.tasks.shutdown().await;
                is_now_fenced = is_now_fenced || fenced();
                if is_now_fenced {
                    self.server.close();
                    return UnloadOutcome {
                        fenced: true,
                        checkpoint_result: Ok(()),
                        wake_after_handoff: false,
                        parked_workers: false,
                    };
                }
                let parked_workers = if !handoff {
                    if tokio::time::timeout(
                        STOP_WORKERS_DRAIN_GRACE,
                        stop_hosted_workers(&self.server, true),
                    )
                    .await
                    .is_err()
                    {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.drain_stop_workers_timeout",
                            space = %self.server.space_id,
                            timeout_s = STOP_WORKERS_DRAIN_GRACE.as_secs(),
                            "stopping Hosted Computer workers exceeded the drain cap; continuing checkpoint"
                        );
                    }
                    true
                } else {
                    false
                };
                // Billing appends ride the store, so they settle before its gate
                // closes for the checkpoint.
                if !fenced()
                    && let Some(meter) = self.server.compute_meter()
                {
                    meter.flush_all().await;
                }
                // Refuse writes that could otherwise land between the safe point
                // and the checkpoint; the checkpoint drains again.
                self.server.store.drain().await;
                if fenced() {
                    self.server.close();
                    return UnloadOutcome {
                        fenced: true,
                        checkpoint_result: Ok(()),
                        wake_after_handoff: false,
                        parked_workers,
                    };
                }
                let (checkpoint_result, wake_after_handoff) = match self
                    .server
                    .store
                    .checkpoint_for_drain()
                    .await
                {
                    Ok(unfinished) => (Ok(()), unfinished && !fenced()),
                    Err(StoreError::AlreadyOwned) => {
                        // Ownership was already lost or fenced: do not settle
                        // over the new Owner or fire a wake on its behalf.
                        tracing::warn!(
                            target: "neha::cluster",
                            event = "cluster.drain_lease_lost",
                            space = %self.server.space_id,
                            "the Space lease was lost before its drain checkpoint"
                        );
                        (Err(StoreError::AlreadyOwned), false)
                    }
                    Err(error) => {
                        tracing::error!(
                            target: "neha::cluster",
                            event = "cluster.drain_checkpoint_failed",
                            space = %self.server.space_id,
                            error = %error,
                            "the drain checkpoint failed; settling its wakeup and lease release"
                        );
                        let wake = if fenced() {
                            false
                        } else {
                            match self.server.store.settle_handoff().await {
                                Ok(()) => !fenced(),
                                Err(StoreError::AlreadyOwned) => {
                                    tracing::warn!(
                                        target: "neha::cluster",
                                        event = "cluster.drain_settle_fenced",
                                        space = %self.server.space_id,
                                        "the Space lease was already taken by another Owner; skipping handoff settle"
                                    );
                                    false
                                }
                                Err(settle_error) => {
                                    tracing::error!(
                                        target: "neha::cluster",
                                        event = "cluster.drain_settle_failed",
                                        space = %self.server.space_id,
                                        error = %settle_error,
                                        "the handoff wakeup and lease release did not commit; the new owner may wait for the lease expiry"
                                    );
                                    !fenced()
                                }
                            }
                        };
                        (Err(error), wake)
                    }
                };
                UnloadOutcome {
                    fenced: false,
                    checkpoint_result,
                    wake_after_handoff,
                    parked_workers,
                }
            }
        }
    }

    /// Marks this Space draining and closes write admission on its projected
    /// store without closing the server, exercising the drain checkpoint window
    /// in hosting tests.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn enter_draining_store_closed_for_test(&self) {
        self.server.begin_pod_drain();
        self.server.store.drain().await;
    }

    /// Wraps an already opened [`SpaceServer`] for Hosting lifecycle tests and
    /// wires fatal projection cancellation to its background tasks.
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_server_for_test(server: Arc<SpaceServer>) -> Self {
        let tasks = SpaceTasks::new();
        server.store.add_fatal_handler({
            let tasks = tasks.clone();
            Arc::new(move || tasks.abort_all())
        });
        Self {
            server,
            router: Router::new(),
            tasks,
            fenced_wait_tracker: None,
        }
    }

    /// Attaches an instance-scoped fenced socket wait tracker to this Space.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_fenced_socket_wait_tracker_for_test(
        mut self,
        tracker: Arc<FencedSocketWaitTracker>,
    ) -> Self {
        self.fenced_wait_tracker = Some(tracker);
        self
    }

    /// Spawns a tracked background task in a test [`HostedSpace`].
    #[cfg(any(test, feature = "test-support"))]
    pub fn spawn_background_for_test(&self, future: impl Future<Output = ()> + Send + 'static) {
        self.tasks.spawn(future);
    }

    /// Returns how many tracked background tasks are still running.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn background_tasks_running_for_test(&self) -> usize {
        self.tasks.running_for_test()
    }
}

impl Drop for HostedSpace {
    fn drop(&mut self) {
        self.server.close();
        self.tasks.abort_all();
    }
}

/// A server listening on a bound address.
pub struct Running {
    /// The address the server listens on.
    pub addr: SocketAddr,
    /// The local ticket `neha computer pair` reads, when the Space has an Admin.
    pub local_ticket: Option<PathBuf>,
    /// The per-Space hostname the browser client uses.
    pub browser_host: String,
    pub(crate) home_root: PathBuf,
    storage: Storage,
    pub(crate) server: Arc<SpaceServer>,
    tasks: SpaceTasks,
}

impl Running {
    /// Overrides the Bearer token required by `GET /metrics` for this running
    /// Space instance only (tests only).
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_metrics_token_for_test(&self, token: Option<&str>) {
        self.server.set_metrics_token_for_test(token);
    }

    /// Returns how many listener/background tasks are still running.
    #[cfg(feature = "test-support")]
    pub fn background_tasks_running_for_test(&self) -> usize {
        self.tasks.running_for_test()
    }

    /// Joins listener/background tasks without aborting them again.
    #[cfg(feature = "test-support")]
    pub async fn join_background_tasks_for_test(&self) {
        self.tasks.join_for_test().await;
    }

    /// Starts the background tasks and the listener for an opened Space.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn spawn(
        server: Arc<SpaceServer>,
        listener: TcpListener,
        addr: SocketAddr,
        router: Router,
        push_cursor: neha::seq::Seq,
        local_ticket: Option<PathBuf>,
        storage: Storage,
        home_root: PathBuf,
    ) -> Result<Self, ServerError> {
        let tasks = SpaceTasks::new();
        // Start the catalog refresh only once the server exists; a failed
        // start cancels it with the rest of the set below.
        tasks.track(server.catalog.clone().spawn_background());
        server.store.add_fatal_handler({
            let tasks = tasks.clone();
            Arc::new(move || tasks.abort_all())
        });
        // Start after recovery so the follower catches up through the ordered store
        // and can notify the runs recovery just failed. `wake_all` runs after this
        // spawn, and the task's catch-up covers the window before its subscription.
        tasks.track(crate::push::spawn(
            crate::push::PushContext {
                push: Arc::clone(&server.push),
                store: Arc::clone(&server.store),
                state: server.state.clone(),
                events: server.events.clone(),
                host: Arc::clone(&server) as Arc<dyn crate::push::PushHost>,
                clock: server.clock().clone(),
            },
            push_cursor,
            server.subscribe_channel_stopping(),
        ));
        tasks.track(crate::server::channel_outbound::spawn(
            Arc::clone(&server),
            push_cursor,
        ));
        let expiry_task = match crate::commands::expiry_loop::spawn(
            Arc::clone(&server.plane),
            server.run_deps(),
            server.subscribe_stopping(),
        )
        .await
        {
            Ok(task) => task,
            Err(error) => {
                tasks.abort_all();
                return Err(ServerError::Expiry(error));
            }
        };
        tasks.track(expiry_task);
        let automation_task = match crate::commands::automation_loop::spawn(
            Arc::clone(&server.plane),
            server.run_deps(),
            server.subscribe_stopping(),
        )
        .await
        {
            Ok(task) => task,
            Err(error) => {
                tasks.abort_all();
                return Err(ServerError::Automation(error));
            }
        };
        tasks.track(automation_task);
        let archive_task = match crate::commands::archive_loop::spawn(
            Arc::clone(&server.plane),
            server.subscribe_stopping(),
        )
        .await
        {
            Ok(task) => task,
            Err(error) => {
                tasks.abort_all();
                return Err(ServerError::Archive(error));
            }
        };
        tasks.track(archive_task);
        // A Run's end ends the managed process sessions it started, whichever
        // path ended it.
        tasks.track(crate::commands::process_sessions_loop::spawn(
            Arc::clone(&server.plane),
            server.subscribe_stopping(),
        ));
        tasks.track(crate::commands::retention_loop::spawn(
            Arc::clone(&server.plane),
            server.event_retention_policy,
            server.subscribe_stopping(),
        ));
        tasks.track(crate::commands::computers::spawn_auto_update(
            Arc::clone(&server.plane),
            server.subscribe_stopping(),
        ));
        if let Some(runtime) = server.worker_runtime.clone() {
            tasks.track(self::workers::spawn(Arc::clone(&server), runtime));
        }
        let fencing_server = Arc::clone(&server);
        tasks.spawn(async move {
            loop {
                if fencing_server.fence_local().await {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        });
        server.runs.arm_startup_reconnect_grace();
        server.runs.wake_all_deps(&server.run_deps());
        let scheduling_server = Arc::clone(&server);
        tasks.spawn(async move { scheduling_server.schedule_ready_tasks().await });
        tasks.spawn(async move {
            use axum::serve::ListenerExt as _;
            let listener = listener.tap_io(|stream| {
                let _ = stream.set_nodelay(true);
            });
            let _ = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });

        Ok(Self {
            addr,
            local_ticket,
            browser_host: server.browser_host.clone(),
            home_root,
            storage,
            server,
            tasks,
        })
    }

    /// Returns the base URL.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Returns the URL the browser client uses.
    #[must_use]
    pub fn browser_url(&self) -> String {
        self.server
            .public_url
            .clone()
            .unwrap_or_else(|| format!("http://{}:{}", self.browser_host, self.addr.port()))
    }

    /// Returns the public HTTPS origin, when the Space serves one.
    #[must_use]
    pub fn public_url(&self) -> Option<String> {
        self.server.public_url.clone()
    }

    /// Returns the Space's home.
    #[must_use]
    pub fn server_home(&self) -> PathBuf {
        self.home_root.clone()
    }

    /// Returns where the bytes of Files are stored.
    #[must_use]
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    /// Stops the server.
    ///
    /// It refuses new work first, then stops the queues, so a command that
    /// arrives during the stop cannot start a run. A run still working is
    /// abandoned the way it was before a stop. Accepted sockets are told to
    /// end; the stop waits for their handlers to return (bounded), then briefly
    /// for other in-flight requests, so the home becomes available again
    /// without racing the previous Space's teardown. A handler that is still
    /// running after the deadline is logged and the stop returns anyway: the OS
    /// releases the lock when the process exits.
    pub async fn shutdown(self) {
        // Stop billing admissions first: a handshake that resumes after the
        // bounded socket wait must not open a session the final flush cannot
        // see. This mirrors the multi-Space hosting stop order.
        if let Some(meter) = self.server.compute_meter() {
            meter.stop_accepting();
        }
        self.server.begin_drain().await;
        stop_and_flush_billing(
            &self.server,
            &self.tasks,
            || true,
            STOP_SOCKET_CLOSE_GRACE,
            #[cfg(any(test, feature = "test-support"))]
            None,
        )
        .await;
        // Other request handlers (a streaming response, an HTTP call in flight)
        // hold a server handle without being counted above: give them the old
        // budget once the sockets are gone.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while Arc::strong_count(&self.server) > 1 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if let Err(error) = self.server.store.checkpoint().await {
            tracing::warn!(
                target: "neha::space",
                event = "space.shutdown.checkpoint_failed",
                error = %error,
                "the Space checkpoint did not commit"
            );
        }
    }

    /// Waits until the runtime closes itself or a fatal projection fault fires.
    pub async fn wait_closed(&self) {
        let mut stopping = self.server.subscribe_stopping();
        if self.server.is_closed() {
            return;
        }
        let _ = stopping.recv().await;
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // A dropped Running stops its work even when the caller did not wait
        // for `shutdown`. The push task holds the server, so leaving it alive
        // would also keep the record's event sender open.
        self.server.close();
        self.tasks.abort_all();
    }
}

/// The command context an integration test executes commands through.
///
/// It is not part of the Space's API: only a test build or the integration
/// tests' `test-support` feature sees it.
#[cfg(any(test, feature = "test-support"))]
impl Running {
    /// Returns the command context a test executes commands through.
    pub fn command_context(&self) -> crate::commands::CommandContext<'_> {
        self.server.command_context()
    }

    /// Appends through the production projection, State, wakeup, and publish path.
    #[cfg(feature = "test-support")]
    pub async fn append_for_test(
        &self,
        request: neha_record_sql::store::AppendRequest,
    ) -> Result<neha_record_sql::store::AppendResult, neha_record_sql::store::StoreError> {
        self.server.plane.store.append(request).await
    }

    /// Acquires the single-Space export gate so tests can verify `429`
    /// concurrency rejection deterministically without racing TCP buffers.
    #[cfg(feature = "test-support")]
    pub async fn acquire_export_gate_for_test(&self) -> tokio::sync::OwnedSemaphorePermit {
        Arc::clone(&self.server.export_gate)
            .acquire_owned()
            .await
            .expect("export gate stays open")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{DeploymentMode, DeploymentPolicy};
    use crate::home::Home;
    use crate::server::DelegatedSpaceOptions;
    use crate::server::test_support::{TestSessionAuthority, TestSpaceDirectory};
    use neha_net::proxy::ProxyConfig;

    async fn open_test_hosted_space(dir: &std::path::Path) -> HostedSpace {
        let home = Home::open(dir.to_path_buf()).expect("open test home");
        let proxy = ProxyConfig::local_for_test();
        let policy = DeploymentPolicy::resolve(
            DeploymentMode::Standalone,
            false,
            None,
            false,
            false,
            Some(1),
        )
        .expect("single-origin policy");
        let mut options = SpaceOptions::from_env(home).expect("default space options");
        options.public_url = None;
        options.workers = crate::config::WorkerPlan::LocalOnly;
        options.proxy = proxy;
        options.delegated = Some(DelegatedSpaceOptions {
            authority: Arc::new(TestSessionAuthority),
            directory: Arc::new(TestSpaceDirectory),
            space_id: Some(Id::new().to_string()),
            policy,
            cluster_node: None,
            database: None,
            space_id_override: None,
            storage: None,
            shared: None,
            models: None,
            deployment_plugins: None,
            deployment_flags: None,
            hosted_compute: None,
        });
        let opening = OpeningSpace::open(options).await.expect("open space");
        let cursor = opening.last_seq().await.expect("last seq");
        opening.recover_runs().await.expect("recover runs");
        opening
            .start_background_tasks(cursor, Arc::new(|| false))
            .await
            .expect("start space tasks");
        opening.finish()
    }

    #[tokio::test]
    async fn hosted_space_unload_modes_close_and_drain_cleanly() {
        for mode in [
            UnloadMode::Stop { passivate: false },
            UnloadMode::Fenced,
            UnloadMode::Drain {
                budget: Duration::from_millis(50),
                handoff: false,
            },
            UnloadMode::Drain {
                budget: Duration::from_millis(50),
                handoff: true,
            },
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let hosted = open_test_hosted_space(dir.path()).await;
            assert!(!hosted.server.is_closed());
            assert!(!hosted.server.pod_draining());
            assert!(hosted.background_tasks_running_for_test() > 0);

            let outcome = hosted.unload(mode).await;
            assert!(outcome.checkpoint_result.is_ok(), "mode={mode:?}");
            let is_drain = matches!(mode, UnloadMode::Drain { .. });
            assert_eq!(hosted.server.pod_draining(), is_drain, "mode={mode:?}");
            // Drain deliberately leaves the server open until the host removes
            // the Space from its routing table, then calls `close()`.
            assert_eq!(hosted.server.is_closed(), !is_drain, "mode={mode:?}");
            if is_drain {
                hosted.close();
                assert!(hosted.server.is_closed(), "mode={mode:?}");
                assert!(hosted.server.pod_draining(), "mode={mode:?}");
            }
            assert_eq!(
                hosted.background_tasks_running_for_test(),
                0,
                "mode={mode:?}"
            );
        }
    }

    #[tokio::test]
    async fn hosted_space_drain_checkpoint_failure_still_requests_wake() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hosted = open_test_hosted_space(dir.path()).await;
        hosted.server.store.fail_next_checkpoint_for_test();

        let outcome = hosted
            .unload(UnloadMode::Drain {
                budget: Duration::from_millis(50),
                handoff: true,
            })
            .await;
        assert!(outcome.checkpoint_result.is_err());
        assert!(outcome.wake_after_handoff);
        assert!(hosted.server.pod_draining());
        assert!(!hosted.server.is_closed());
        hosted.close();
        assert!(hosted.server.is_closed());
        assert_eq!(hosted.background_tasks_running_for_test(), 0);
    }

    #[tokio::test]
    async fn dropping_opening_space_closes_server_and_aborts_tasks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = Home::open(dir.path().to_path_buf()).expect("open test home");
        let proxy = ProxyConfig::local_for_test();
        let policy = DeploymentPolicy::resolve(
            DeploymentMode::Standalone,
            false,
            None,
            false,
            false,
            Some(1),
        )
        .expect("single-origin policy");
        let mut options = SpaceOptions::from_env(home).expect("default space options");
        options.public_url = None;
        options.workers = crate::config::WorkerPlan::LocalOnly;
        options.proxy = proxy;
        options.delegated = Some(DelegatedSpaceOptions {
            authority: Arc::new(TestSessionAuthority),
            directory: Arc::new(TestSpaceDirectory),
            space_id: Some(Id::new().to_string()),
            policy,
            cluster_node: None,
            database: None,
            space_id_override: None,
            storage: None,
            shared: None,
            models: None,
            deployment_plugins: None,
            deployment_flags: None,
            hosted_compute: None,
        });
        let opening = OpeningSpace::open(options).await.expect("open space");
        let cursor = opening.last_seq().await.expect("last seq");
        opening.recover_runs().await.expect("recover runs");
        opening
            .start_background_tasks(cursor, Arc::new(|| false))
            .await
            .expect("start space tasks");
        let server = Arc::clone(opening.server());
        let tasks = opening.tasks.clone();
        assert!(!server.is_closed());
        assert!(tasks.running_for_test() > 0);

        drop(opening);
        assert!(server.is_closed());
        tokio::time::timeout(Duration::from_secs(2), async {
            while tasks.running_for_test() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("dropping OpeningSpace aborts its tracked background tasks");
    }

    #[tokio::test]
    async fn begin_drain_defers_compute_flush_until_stop_and_flush_billing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = Home::open(dir.path().to_path_buf()).expect("open test home");
        let proxy = ProxyConfig::local_for_test();
        let policy = DeploymentPolicy::resolve(
            DeploymentMode::Standalone,
            false,
            None,
            false,
            false,
            Some(1),
        )
        .expect("single-origin policy");
        let mut options = SpaceOptions::from_env(home).expect("default space options");
        options.public_url = None;
        options.workers = crate::config::WorkerPlan::Supervisor(Box::new(
            neha_supervisor_client::WorkerConfig::for_test(
                "http://127.0.0.1:9",
                "secret",
                false,
                Duration::from_secs(3_600),
            ),
        ));
        options.proxy = proxy;
        options.delegated = Some(DelegatedSpaceOptions {
            authority: Arc::new(TestSessionAuthority),
            directory: Arc::new(TestSpaceDirectory),
            space_id: Some(Id::new().to_string()),
            policy,
            cluster_node: None,
            database: None,
            space_id_override: None,
            storage: None,
            shared: None,
            models: None,
            deployment_plugins: None,
            deployment_flags: None,
            hosted_compute: None,
        });
        let opening = OpeningSpace::open(options).await.expect("open space");
        let cursor = opening.last_seq().await.expect("last seq");
        opening.recover_runs().await.expect("recover runs");
        opening
            .start_background_tasks(cursor, Arc::new(|| false))
            .await
            .expect("start space tasks");
        let hosted = opening.finish();
        let meter = hosted
            .server
            .compute_meter()
            .expect("supervisor plan attaches a ComputeMeter");
        let computer = Id::new();
        meter
            .on_connected(
                computer,
                Id::new(),
                "Hosted Computer".to_owned(),
                true,
                || true,
            )
            .await
            .expect("active session opens");

        // Mirror Running::shutdown: stop_accepting -> begin_drain -> stop_and_flush_billing.
        // begin_drain must NOT prematurely flush or clear the live session before
        // runs/tasks/sockets finish draining.
        meter.stop_accepting();
        hosted.server.begin_drain().await;
        assert!(
            meter.awake_since(computer).is_some(),
            "begin_drain must keep active sessions alive until post-drain flush"
        );

        stop_and_flush_billing(
            &hosted.server,
            &hosted.tasks,
            || true,
            Duration::from_millis(50),
            None,
        )
        .await;
        assert!(
            meter.awake_since(computer).is_none(),
            "stop_and_flush_billing performs the single authoritative post-drain flush"
        );
    }

    async fn open_test_worker_space(
        dir: &std::path::Path,
        config: neha_supervisor_client::WorkerConfig,
    ) -> HostedSpace {
        let home = Home::open(dir.to_path_buf()).expect("open test home");
        let server = SpaceServer::open_with_storage_for_test(
            home,
            Storage::Local,
            crate::config::WorkerPlan::Supervisor(Box::new(config)),
        )
        .await
        .expect("open worker-backed space");
        HostedSpace::from_server_for_test(Arc::new(server))
    }

    fn insert_hosted_computer(server: &SpaceServer, id: Id, owner: Id) {
        let view: neha_record::state::ComputerView = serde_json::from_value(serde_json::json!({
            "id": id,
            "owner": owner,
            "kind": "hosted",
            "online": false,
            "working_dir": "/tmp/hosted",
            "name": "Hosted",
            "sharing": "exclusive",
            "space": false,
        }))
        .expect("a Hosted Computer view");
        server
            .state
            .write()
            .expect("Space state lock")
            .computers
            .insert(id, view);
    }

    #[tokio::test]
    async fn drain_stop_workers_skips_asleep_offline_hosted_computers() {
        let supervisor = neha_supervisor_client::test_support::FakeSupervisor::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let hosted = open_test_worker_space(
            dir.path(),
            supervisor.config("supervisor-secret", Duration::from_secs(3_600)),
        )
        .await;
        let owner = Id::new();
        let asleep = Id::new();
        let active = Id::new();
        insert_hosted_computer(&hosted.server, asleep, owner);
        insert_hosted_computer(&hosted.server, active, owner);
        let runtime = hosted
            .server
            .worker_runtime
            .as_ref()
            .expect("the Supervisor plan builds a Worker runtime");
        runtime.set_phase(active, crate::workers::WorkerPhase::Awake);
        assert_eq!(runtime.phase(asleep), crate::workers::WorkerPhase::Asleep);
        assert!(!hosted.server.links.online(asleep));

        let outcome = hosted
            .unload(UnloadMode::Drain {
                budget: Duration::from_millis(50),
                handoff: false,
            })
            .await;
        assert!(outcome.checkpoint_result.is_ok());
        assert!(outcome.parked_workers);

        let calls = supervisor.calls();
        assert!(
            calls
                .iter()
                .any(|call| call.path == format!("/v1/workers/{active}/stop")),
            "the active Hosted Computer is stopped: {calls:?}"
        );
        assert!(
            calls
                .iter()
                .all(|call| !call.path.contains(&asleep.to_string())),
            "the asleep offline Hosted Computer receives no Supervisor request: {calls:?}"
        );
    }

    #[tokio::test]
    async fn drain_stop_workers_is_bounded_when_supervisor_is_unreachable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = neha_supervisor_client::WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "supervisor-secret",
            false,
            Duration::from_secs(3_600),
        )
        .with_connect_retry(
            Duration::from_millis(10),
            Duration::from_millis(40),
            Duration::from_secs(12),
        );
        let hosted = open_test_worker_space(dir.path(), config).await;
        let owner = Id::new();
        let runtime = hosted
            .server
            .worker_runtime
            .as_ref()
            .expect("the Supervisor plan builds a Worker runtime");
        for _ in 0..4 {
            let computer = Id::new();
            insert_hosted_computer(&hosted.server, computer, owner);
            runtime.set_phase(computer, crate::workers::WorkerPhase::Awake);
        }

        let t0 = std::time::Instant::now();
        let outcome = hosted
            .unload(UnloadMode::Drain {
                budget: Duration::from_millis(50),
                handoff: false,
            })
            .await;
        let elapsed = t0.elapsed();
        assert!(
            outcome.checkpoint_result.is_ok(),
            "the checkpoint still commits after the stop cap: {:?}",
            outcome.checkpoint_result
        );
        assert!(outcome.parked_workers);
        assert!(
            elapsed < STOP_WORKERS_DRAIN_GRACE + Duration::from_secs(4),
            "four unreachable Hosted Computers must not wait out 4 x 12s: took {elapsed:?}"
        );
    }
}
