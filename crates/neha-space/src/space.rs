//! The running Space and its background task lifecycle.

pub(crate) mod authority;

#[cfg(any(test, feature = "test-support"))]
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use neha::id::Id;
use neha::seq::Seq;
use tokio::net::TcpListener;

use crate::config::Storage;
use crate::seam::DelegatedModels;
use crate::server::{ServerError, SpaceOptions, SpaceServer};
use crate::space_tasks::SpaceTasks;
use crate::store::StoreError;

/// Stops billing admissions, closes the server, drains runs and background
/// tasks, waits for accepted sockets, and flushes open compute billing slices.
async fn stop_and_flush_billing(server: &SpaceServer, tasks: &SpaceTasks) {
    // Stop billing admissions first: a handshake that resumes after the
    // bounded socket wait must not open a session the final flush cannot
    // see.
    if let Some(meter) = server.compute_meter() {
        meter.stop_accepting();
    }
    server.close();
    server.runs.shutdown().await;
    tasks.shutdown().await;
    server.wait_for_accepted_sockets().await;
    // Settle every session that survived the drain while the store is
    // still open.
    if let Some(meter) = server.compute_meter() {
        meter.flush_all().await;
    }
}

/// Stops every Hosted Computer worker for this Space without closing the server.
async fn stop_hosted_workers(server: &SpaceServer) -> Result<(), String> {
    let computers: Vec<Id> = server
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
    for computer in computers {
        // A reconcile task may still be finishing a Supervisor call for
        // this Computer.
        let _lifecycle = workers.lock_lifecycle(computer).await;
        workers.stop(computer).await.map_err(|error| {
            tracing::warn!(
                target: "neha::hosting",
                computer = %computer,
                error = %error,
                "a Hosted Computer worker did not stop for a stopping Space"
            );
            "a Hosted Computer worker could not stop".to_owned()
        })?;
    }
    Ok(())
}

/// Stops every Hosted Computer worker before a Space stops serving.
async fn park_workers(server: &SpaceServer) -> Result<(), String> {
    server.close();
    stop_hosted_workers(server).await
}

/// Closes a partially activated Space and releases its lease.
async fn abort_server(server: &SpaceServer, tasks: &SpaceTasks) {
    server.close();
    server.runs.shutdown().await;
    tasks.shutdown().await;
    let _ = server.store.checkpoint().await;
}

/// Closes a Space whose open a Pod drain refused, checkpointing for a handoff.
///
/// Returns whether the caller should fire an eager handoff wake.
async fn abort_drained_server(server: &SpaceServer, tasks: &SpaceTasks) -> bool {
    server.begin_pod_drain();
    server.close();
    server.runs.shutdown().await;
    tasks.shutdown().await;
    match server.store.checkpoint_for_drain().await {
        Ok(unfinished) => unfinished,
        Err(error) => {
            tracing::error!(
                target: "neha::cluster",
                event = "cluster.drain_checkpoint_failed",
                space = %server.space_id,
                error = %error,
                "the refused open could not checkpoint; settling its wakeup and lease release"
            );
            let _ = server.store.settle_handoff().await;
            // Wake the next owner even when the settle failed: recovery
            // must never be silent about a refused handoff.
            true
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
    /// After [`HostedSpace::unload`] returns, the caller must remove the Space
    /// from its serving table and then call [`HostedSpace::close`] so accepted
    /// sockets answer `1012` only after the handoff checkpoint and removal.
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
            self.tasks.spawn(async move {
                crate::billing::reconcile_unsynced_deployment_usage(
                    &store,
                    &delegated,
                    parsed_space_id,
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
        self.tasks
            .track(crate::push::spawn(Arc::clone(&self.server), cursor));
        self.tasks.track(crate::channel::outbound::spawn(
            Arc::clone(&self.server),
            cursor,
        ));
        self.tasks.track(
            crate::bot::expiry::spawn_with_halt(
                Arc::clone(&self.server.plane),
                self.server.run_deps(),
                self.server.subscribe_stopping(),
                Some(Arc::clone(&halt)),
            )
            .await?,
        );
        self.tasks.track(
            crate::bot::automation::spawn_with_halt(Arc::clone(&self.server), Some(halt)).await?,
        );
        if let Some(runtime) = self.server.worker_runtime.clone() {
            self.tasks
                .track(crate::workers::spawn(Arc::clone(&self.server), runtime));
        }
        Ok(())
    }

    /// Wakes pending Run queues and finishes activation into a live [`HostedSpace`].
    pub fn finish(mut self) -> HostedSpace {
        self.armed = false;
        self.server.runs.wake_all_deps(&self.server.run_deps());
        let router = self.server.router();
        HostedSpace {
            server: Arc::clone(&self.server),
            router,
            tasks: self.tasks.clone(),
        }
    }

    /// Aborts an incomplete activation and releases its lease.
    pub async fn abort(mut self) {
        abort_server(&self.server, &self.tasks).await;
        self.armed = false;
    }

    /// Aborts an activation interrupted by a Pod drain, committing the handoff
    /// checkpoint. Returns whether the caller should fire a handoff wake.
    pub async fn abort_for_drain(mut self) -> bool {
        let wake = abort_drained_server(&self.server, &self.tasks).await;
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

    /// Returns whether this Space is closed or has lost its writer lease.
    #[must_use]
    pub fn is_closed_or_lost_ownership(&self) -> bool {
        self.server.is_closed() || !self.server.is_live_owner()
    }

    /// Returns whether all four passivity conditions held for `idle_window`.
    #[cfg(feature = "postgres")]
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
        abort_drained_server(&self.server, &self.tasks).await
    }

    /// Unloads this Space according to `mode`.
    pub async fn unload(&self, mode: UnloadMode) -> UnloadOutcome {
        match mode {
            UnloadMode::Fenced => {
                stop_and_flush_billing(&self.server, &self.tasks).await;
                UnloadOutcome {
                    checkpoint_result: Ok(()),
                    wake_after_handoff: false,
                    parked_workers: false,
                }
            }
            UnloadMode::Stop { passivate } => {
                stop_and_flush_billing(&self.server, &self.tasks).await;
                let _ = park_workers(&self.server).await;
                let checkpoint_result = if passivate {
                    self.server.store.prepare_passivation().await
                } else {
                    self.server.store.checkpoint().await
                };
                UnloadOutcome {
                    checkpoint_result,
                    wake_after_handoff: false,
                    parked_workers: false,
                }
            }
            UnloadMode::Drain { budget, handoff } => {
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
                if let Some(meter) = self.server.compute_meter() {
                    // No session may open after the flush below; a handler still
                    // in `on_connected` is refused instead of opening an unbilled one.
                    meter.stop_accepting();
                }
                self.server.runs.shutdown().await;
                // Stop the background Workers manager before their Workers: a
                // live reconciler can restart an always_on Worker between stops.
                self.tasks.shutdown().await;
                let parked_workers = if !handoff {
                    let _ = stop_hosted_workers(&self.server).await;
                    true
                } else {
                    false
                };
                // Billing appends ride the store, so they settle before its gate
                // closes for the checkpoint.
                if let Some(meter) = self.server.compute_meter() {
                    meter.flush_all().await;
                }
                // Refuse writes that could otherwise land between the safe point
                // and the checkpoint; the checkpoint drains again.
                self.server.store.drain().await;
                let (checkpoint_result, wake_after_handoff) = match self
                    .server
                    .store
                    .checkpoint_for_drain()
                    .await
                {
                    Ok(unfinished) => (Ok(()), unfinished),
                    Err(error) => {
                        tracing::error!(
                            target: "neha::cluster",
                            event = "cluster.drain_checkpoint_failed",
                            space = %self.server.space_id,
                            error = %error,
                            "the drain checkpoint failed; settling its wakeup and lease release"
                        );
                        if let Err(settle_error) = self.server.store.settle_handoff().await {
                            tracing::error!(
                                target: "neha::cluster",
                                event = "cluster.drain_settle_failed",
                                space = %self.server.space_id,
                                error = %settle_error,
                                "the handoff wakeup and lease release did not commit; the new owner may wait for the lease expiry"
                            );
                        }
                        (Err(error), true)
                    }
                };
                UnloadOutcome {
                    checkpoint_result,
                    wake_after_handoff,
                    parked_workers,
                }
            }
        }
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
        }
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
        tasks.track(crate::push::spawn(Arc::clone(&server), push_cursor));
        tasks.track(crate::channel::outbound::spawn(
            Arc::clone(&server),
            push_cursor,
        ));
        let expiry_task = match crate::bot::expiry::spawn(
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
        let standing_task = match crate::bot::automation::spawn(Arc::clone(&server)).await {
            Ok(task) => task,
            Err(error) => {
                tasks.abort_all();
                return Err(ServerError::Standing(error));
            }
        };
        tasks.track(standing_task);
        if let Some(runtime) = server.worker_runtime.clone() {
            tasks.track(crate::workers::spawn(Arc::clone(&server), runtime));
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
        server.runs.wake_all_deps(&server.run_deps());
        tasks.spawn(async move {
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
        stop_and_flush_billing(&self.server, &self.tasks).await;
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
        request: crate::store::AppendRequest,
    ) -> Result<crate::store::AppendResult, crate::store::StoreError> {
        self.server.plane.store.append(request).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{DeploymentMode, DeploymentPolicy};
    use crate::home::Home;
    use crate::proxy::ProxyConfig;
    use crate::server::DelegatedSpaceOptions;
    use crate::server::test_support::{TestSessionAuthority, TestSpaceDirectory};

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
        options.worker_config = None;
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
        options.worker_config = None;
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
}
