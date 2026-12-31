//! Space runtime open/activate, unload/drain/stop, cluster ownership loops,
//! worker cleanup, and revocation notifications.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::http::StatusCode;
use neha::id::Id;
use neha_space::home::Home;
use neha_space::server::SessionAuthority;
use serde_json::json;
use tokio::task::JoinHandle;
use tracing::Instrument as _;

use crate::runtime::control::ControlRequest;
use neha_host::store::HostSpace;
use neha_host::types::HostingError;

use super::*;

/// Why one Space runtime open failed.
///
/// Waiters share a single open, so the recorded failure must be cloneable. A
/// refused store keeps its Space and reason instead of collapsing into a
/// generic message: `neha serve` turns it into the startup diagnostic that
/// lets the Desktop app offer a backup restore.
#[derive(Clone, Debug)]
pub(crate) enum OpenFailure {
    /// A generic failure whose request status the request path chooses.
    Message(String),
    /// The request path answers this HTTP status.
    Status(StatusCode),
    /// The Space's saved state cannot be trusted; restore a backup.
    Refused {
        /// The Space whose saved state refused to open.
        space_id: Id,
        /// Why the saved state cannot be trusted.
        reason: String,
    },
}

impl OpenFailure {
    /// The HTTP status the request path answers for this failure.
    pub(crate) fn status(&self) -> StatusCode {
        match self {
            Self::Message(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Self::Status(status) => *status,
            Self::Refused { .. } => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    /// Turns this open failure into the error a control-plane route reports.
    /// A refused saved store keeps its Space and reason so Host API routes
    /// answer `503 space_store_refused`; every other failure keeps the
    /// caller's existing mapping.
    pub(crate) fn into_hosting_error(
        self,
        otherwise: impl FnOnce(StatusCode) -> HostingError,
    ) -> HostingError {
        match self {
            Self::Refused { space_id, reason } => HostingError::SpaceRefused { space_id, reason },
            Self::Status(status) => otherwise(status),
            Self::Message(_) => otherwise(StatusCode::INTERNAL_SERVER_ERROR),
        }
    }
}

pub(crate) type OpenResult = Result<Arc<SpaceRuntime>, OpenFailure>;

/// One Space's in-flight runtime open, shared across concurrent callers and
/// decoupled from any single caller's cancellation.
///
/// The open runs on a dedicated spawned task so a cancelled HTTP handler (for
/// example Gateway's cold-wake timeout) cannot abort an in-progress
/// `open_space` and force the next waiter to start over.
#[derive(Clone)]
pub(crate) struct OpeningCell {
    inner: Arc<OpeningCellInner>,
}

struct OpeningCellInner {
    state: tokio::sync::watch::Sender<Option<OpenResult>>,
    /// Kept alive so `watch::Sender::subscribe()` always observes the stored
    /// value and `receiver_count() > 1` accurately reflects active waiters.
    _rx: tokio::sync::watch::Receiver<Option<OpenResult>>,
    started: AtomicBool,
    fenced: AtomicBool,
    task: std::sync::Mutex<Option<JoinHandle<()>>>,
}

struct ResolveOnDrop(OpeningCell);

impl Drop for ResolveOnDrop {
    fn drop(&mut self) {
        // `resolve` is write-once, so normal completions are a no-op while
        // panics or aborts (including aborts before first poll) still wake
        // every waiter cleanly.
        self.0.resolve(Err(OpenFailure::Message(
            "the Space open task did not finish".to_owned(),
        )));
    }
}

impl OpeningCell {
    pub(in crate::runtime) fn new() -> Self {
        let (state, _rx) = tokio::sync::watch::channel(None);
        Self {
            inner: Arc::new(OpeningCellInner {
                state,
                _rx,
                started: AtomicBool::new(false),
                fenced: AtomicBool::new(false),
                task: std::sync::Mutex::new(None),
            }),
        }
    }

    pub(in crate::runtime) fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub(in crate::runtime) fn initialized(&self) -> bool {
        self.inner.state.borrow().is_some()
    }

    pub(crate) fn get(&self) -> Option<OpenResult> {
        self.inner.state.borrow().clone()
    }

    #[cfg(all(test, feature = "postgres"))]
    pub(in crate::runtime) fn set(&self, result: OpenResult) -> bool {
        self.inner.started.store(true, Ordering::SeqCst);
        self.resolve(result)
    }

    pub(in crate::runtime) fn resolve(&self, result: OpenResult) -> bool {
        self.inner.state.send_if_modified(|slot| {
            if slot.is_none() {
                *slot = Some(result);
                true
            } else {
                false
            }
        })
    }

    pub(in crate::runtime) fn is_fenced(&self) -> bool {
        self.inner.fenced.load(Ordering::SeqCst)
    }

    pub(in crate::runtime) fn has_waiters(&self) -> bool {
        self.inner.state.receiver_count() > 1
    }

    /// Marks this opening fenced/abandoned and extracts any spawned task
    /// handle so the caller can abort (and optionally await) it.
    ///
    /// Storing `fenced` with `SeqCst` before locking `task` pairs with
    /// `start_or_wait`'s `SeqCst` check under the same lock, closing any
    /// window where a newly spawned task could miss an abort.
    pub(in crate::runtime) fn fence_and_take_task(&self) -> Option<JoinHandle<()>> {
        self.inner.fenced.store(true, Ordering::SeqCst);
        self.inner.task.lock().ok().and_then(|mut slot| slot.take())
    }

    pub(in crate::runtime) fn fence_and_abort(&self) {
        if let Some(handle) = self.fence_and_take_task() {
            handle.abort();
        }
    }

    async fn wait_on(mut rx: tokio::sync::watch::Receiver<Option<OpenResult>>) -> OpenResult {
        loop {
            if let Some(result) = rx.borrow_and_update().as_ref() {
                return result.clone();
            }
            if rx.changed().await.is_err() {
                return Err(OpenFailure::Message(
                    "the Space open was cancelled".to_owned(),
                ));
            }
        }
    }

    pub(in crate::runtime) async fn wait_or_cancel(&self, reason: &str) -> OpenResult {
        let rx = self.inner.state.subscribe();
        if self
            .inner
            .started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            self.resolve(Err(OpenFailure::Message(reason.to_owned())));
        }
        Self::wait_on(rx).await
    }

    pub(in crate::runtime) async fn start_or_wait<F>(
        &self,
        spawn_fn: impl FnOnce(Self) -> F,
    ) -> OpenResult
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        // Subscribe before spawning so `has_waiters()` sees this live caller
        // even if the spawned task resolves immediately.
        let rx = self.inner.state.subscribe();
        if self
            .inner
            .started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            if self.is_fenced() {
                self.resolve(Err(OpenFailure::Message("the Pod is fenced".to_owned())));
            } else {
                let cell = self.clone();
                // Construct the guard outside `async move` so a panic in
                // `spawn_fn` or an abort before the task's first poll still
                // runs `ResolveOnDrop::drop` and wakes waiters.
                let guard = ResolveOnDrop(cell.clone());
                let future = spawn_fn(cell.clone());
                let span = tracing::Span::current();
                let handle = tokio::spawn(
                    async move {
                        let _guard = guard;
                        future.await;
                        if let Ok(mut slot) = cell.inner.task.lock() {
                            slot.take();
                        }
                    }
                    .instrument(span),
                );
                let mut slot = self
                    .inner
                    .task
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if self.is_fenced() {
                    handle.abort();
                } else if !self.initialized() && !handle.is_finished() {
                    *slot = Some(handle);
                }
            }
        }
        Self::wait_on(rx).await
    }
}

/// The open failure that reports a Host-database read error rather than a
/// Space that no longer exists.
const OPEN_STORAGE_UNAVAILABLE: &str = "the Space storage is unavailable";

/// Keeps a refused Space store typed so the startup path can tell the operator
/// to restore a backup instead of answering a generic open failure.
fn space_store_failure(space_id: Id, error: neha_record_sql::store::StoreError) -> HostingError {
    match error {
        neha_record_sql::store::StoreError::Refused(reason) => {
            HostingError::SpaceRefused { space_id, reason }
        }
        error => HostingError::Store(error.to_string()),
    }
}

/// Removes one file, treating an absent file as success.
async fn remove_file_if_present(path: &std::path::Path) -> Result<(), HostingError> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

impl DeploymentRuntime {
    /// Returns the per-Space shutdown mutex that serializes every teardown of `id`.
    pub(super) async fn shutdown_lock(&self, id: Id) -> Arc<tokio::sync::Mutex<()>> {
        let mut shutdowns = self.shutdowns.lock().await;
        if let Some(lock) = shutdowns.get(&id).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        shutdowns.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        shutdowns.insert(id, Arc::downgrade(&lock));
        lock
    }

    /// Returns the per-Space gate that separates runtime publication from
    /// orphan opening reclamation.
    ///
    /// Opens take a shared read guard for their whole opening-cell window, so
    /// concurrent requests for one cold Space share its `OnceCell`; reclamation
    /// takes a non-blocking write guard and skips any Space with a live open.
    async fn publish_gate(&self, id: Id) -> Arc<tokio::sync::RwLock<()>> {
        let mut gates = self.publish_gates.lock().await;
        if let Some(gate) = gates.get(&id).and_then(std::sync::Weak::upgrade) {
            return gate;
        }
        gates.retain(|_, gate| gate.strong_count() > 0);
        let gate = Arc::new(tokio::sync::RwLock::new(()));
        gates.insert(id, Arc::downgrade(&gate));
        gate
    }

    /// Removes a Space from the serving maps and stops its runtime.
    pub(crate) async fn stop_space_runtime(&self, id: Id) {
        // Freeze and delete both stop one Space; the second waits for the
        // first, so neither can answer while the other still has an open in
        // flight.
        let stopping = self.shutdown_lock(id).await;
        let _stopping = stopping.lock().await;
        // An open may already own the OpeningCell. Waiting for it here means no
        // later initializer can start Runs after the delete answer.
        let opening = self.opening.lock().await.remove(&id);
        if let Some(cell) = opening
            && let Ok(runtime) = cell.wait_or_cancel("the Space was deleted").await
        {
            // `UnloadMode::Stop { passivate: false }` refuses new work, waits for
            // accepted socket handlers, settles billing, parks Hosted Workers,
            // and checkpoints without marking the shared Pod draining.
            let _ = runtime
                .unload(neha_space::UnloadMode::Stop { passivate: false })
                .await;
        }
        let runtime = self.spaces.write().await.remove(&id);
        self.forget_member_cleanup_check(id);
        if let Some(runtime) = runtime {
            let _ = runtime
                .unload(neha_space::UnloadMode::Stop { passivate: false })
                .await;
        }
    }

    /// Stops every worker that belongs to one deleted Space.
    pub(crate) async fn stop_space_workers(&self, id: Id, keep_data: bool) -> Result<(), String> {
        let epoch = self
            .fence_space(id)
            .await
            .map_err(|error| error.to_string())?;
        self.stop_space_workers_at(id, keep_data, epoch).await
    }

    /// Stops every Worker with the epoch produced by the durable fence.
    pub(crate) async fn stop_space_workers_at(
        &self,
        id: Id,
        keep_data: bool,
        epoch: u64,
    ) -> Result<(), String> {
        if !self.placement.hosts_spaces() {
            return Err("a stateless Host delegates Worker cleanup to a Space Pod".to_owned());
        }
        let config = match &self.workers {
            neha_space::config::WorkerPlan::Disabled => {
                return self.confirm_worker_cleanup(id, epoch).await;
            }
            neha_space::config::WorkerPlan::LocalOnly => {
                if self.placement.is_cluster() {
                    return Err("the Worker subsystem is not configured".to_owned());
                }
                return self.confirm_worker_cleanup(id, epoch).await;
            }
            neha_space::config::WorkerPlan::Supervisor(config) => config.as_ref(),
        };
        let result = neha_supervisor_client::stop_space_workers(
            config,
            self.shared_transport.worker_http(),
            &id.to_string(),
            keep_data,
            epoch,
        )
        .await;
        if result.is_ok() {
            self.confirm_worker_cleanup(id, epoch).await?;
        }
        result
    }

    /// Stops Workers for a durable control action without activating a Space.
    pub(crate) async fn stop_space_workers_for_control(
        &self,
        id: Id,
        keep_data: bool,
        epoch: u64,
    ) -> Result<(), HostingError> {
        // Local and Standalone deployments host every Space in-process.
        if !self.placement.is_cluster() {
            self.stop_space_runtime(id).await;
            return self
                .stop_space_workers_at(id, keep_data, epoch)
                .await
                .map_err(HostingError::Unavailable);
        }
        // A Cluster Pod stops Workers locally only for a Space in its own
        // pool. A Role::All Pod otherwise would command its own Supervisor
        // for another pool's Space and report a cleanup it never performed.
        let pool = self.required_space_compute_pool(id).await?;
        if !self.placement.hosts_spaces() || pool != self.compute_pool {
            if self.compute_pool_is_local(&pool) {
                let address = self.healthy_space_node(&pool).await?;
                return self.post_stop_workers(&address, id, keep_data, epoch).await;
            }
            let gateway = self.gateway_url().ok_or_else(|| {
                HostingError::Unavailable(
                    "the Space compute pool is remote but no Gateway URL is configured".to_owned(),
                )
            })?;
            return self
                .post_stop_workers_through_gateway(gateway, id, keep_data, epoch)
                .await;
        }
        self.stop_space_runtime(id).await;
        self.stop_space_workers_at(id, keep_data, epoch)
            .await
            .map_err(HostingError::Unavailable)
    }

    /// Sends the signed, non-activating Worker cleanup request to a Space Pod.
    async fn post_stop_workers(
        &self,
        address: &str,
        space_id: Id,
        keep_data: bool,
        epoch: u64,
    ) -> Result<(), HostingError> {
        let path = format!("/internal/spaces/{space_id}/stop-workers");
        let target = Self::internal_target(&format!("http://{address}"), &path, None)?;
        let response = self
            .signed_internal_post(&target, Duration::from_secs(2))?
            .json(&json!({"epoch": epoch, "keep_data": keep_data}))
            .send()
            .await
            .map_err(|error| {
                HostingError::Unavailable(format!("the Space Pod Worker cleanup failed: {error}"))
            })?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(HostingError::Unavailable(format!(
                "the Space Pod Worker cleanup returned {}",
                response.status()
            )))
        }
    }

    /// Sends Worker cleanup for a Space in another cluster's compute pool
    /// through this cluster's Edge Gateway.
    async fn post_stop_workers_through_gateway(
        &self,
        gateway: &str,
        space_id: Id,
        keep_data: bool,
        epoch: u64,
    ) -> Result<(), HostingError> {
        let path = format!("/internal/spaces/{space_id}/stop-workers");
        let target = Self::internal_target(gateway, &path, None)?;
        let response = self
            .signed_internal_post(&target, self.gateway_control_timeout)?
            .json(&json!({"epoch": epoch, "keep_data": keep_data}))
            .send()
            .await
            .map_err(|error| {
                HostingError::Unavailable(format!("the Gateway Worker cleanup failed: {error}"))
            })?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(HostingError::Unavailable(format!(
                "the Gateway Worker cleanup returned {}",
                response.status()
            )))
        }
    }

    pub(crate) async fn open_space(
        self: &Arc<Self>,
        space: &HostSpace,
    ) -> Result<Arc<SpaceRuntime>, HostingError> {
        if !self.placement.hosts_spaces() {
            return Err(HostingError::Unavailable(
                "a stateless Host cannot open a Space runtime".to_owned(),
            ));
        }
        // A Space in another compute pool belongs to another cluster's Pods;
        // claiming its lease here would serve it from the wrong pool.
        if space.compute_pool != self.compute_pool {
            return Err(HostingError::OwnerMoved);
        }
        let space_path = self.space_path(space.id);
        if self.placement.is_cluster() {
            tokio::fs::create_dir_all(&space_path).await?;
            let deployment_config = self.cp.config.root.join("config.toml");
            if deployment_config.exists() {
                tokio::fs::copy(deployment_config, space_path.join("config.toml")).await?;
            }
        }
        let home =
            Home::resolve(space_path).map_err(|error| HostingError::Home(error.to_string()))?;
        let ticket_path = if self.cp.single_origin()
            && self.cp.proxy.deployment() == neha_space::config::DeploymentMode::Local
        {
            neha_space::identity::ticket::path(&home)
        } else {
            None
        };
        let desktop_ticket_path = ticket_path.as_ref().and_then(|_| {
            neha_space::identity::ticket::desktop_session_path(
                &home,
                &super::local_domain(&self.cp.config.root),
            )
        });
        let storage = self.cp.storage.for_space(space.id);
        let public_url = self.cp.space_origin_of(space);
        let public_host =
            public_authority(&public_url).unwrap_or_else(|| self.cp.space_host_of(space));
        let workers = self
            .workers
            .for_space(space.id.to_string(), public_host.clone());
        let cluster_node = self.placement.cluster_node();
        // Bind the checks below to the node generation this open captured: a
        // fence that triggers a rejoin swaps in a fresh healthy node, and the
        // slowed open must still stop instead of building on the fenced one.
        let captured_node = cluster_node.clone();
        let delegated_models = self
            .cp
            .config
            .multi_space
            .then(|| Arc::clone(self) as Arc<dyn neha_space::server::DelegatedModels>);
        // One Hosted Compute price for every Hosted deployment: the Control
        // Plane's configuration row, read through this seam. A Local
        // deployment is free and has no Control Plane row to read.
        let hosted_compute = (self.cp.proxy.deployment()
            != neha_space::config::DeploymentMode::Local)
            .then(|| Arc::clone(self) as Arc<dyn neha_space::server::HostedComputePricing>);
        let mut options = neha_space::server::SpaceOptions::new(
            home,
            workers,
            self.cp.proxy.for_delegated_space(),
        );
        options.clock = Arc::clone(&self.clock);
        options.metrics_token = Some(self.cp.metrics_token());
        options.ui = self.cp.config.ui.clone();
        options.public_url = Some(public_url.clone());
        // Only a Local single-Space Space answers on two origins; a
        // multi-Space deployment keeps its one public origin.
        options.external_origin = self
            .cp
            .single_origin()
            .then(|| self.cp.external_origin().map(str::to_owned))
            .flatten();
        options.kek = self.kek.clone();
        options.containerized = self.containerized;
        options.database_plan = Some(self.database_plan.clone());
        options.protected_ui_paths = neha_space::server::protected_ui_paths_from_env();
        options.worker_space_url = neha_space::server::worker_space_url_from_env();
        #[cfg(any(test, feature = "test-support"))]
        {
            options.fast_sqlite_for_test = self.fast_sqlite_for_test;
        }
        options.delegated = Some(neha_space::server::DelegatedSpaceOptions {
            authority: Arc::clone(self) as Arc<dyn SessionAuthority>,
            directory: self.directory(),
            space_id: Some(space.id.to_string()),
            policy: self.cp.policy.clone(),
            cluster_node,
            database: None,
            space_id_override: None,
            storage: Some(storage),
            shared: Some(Arc::clone(&self.shared_transport)),
            models: delegated_models.clone(),
            deployment_plugins: Some(
                Arc::clone(self) as Arc<dyn neha_space::server::DeploymentPlugins>
            ),
            deployment_flags: Some(Arc::clone(self) as Arc<dyn neha_space::server::DeploymentFlags>),
            hosted_compute,
        });
        #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
        if let Some((pool, control)) = self.placement.cluster_test_pool() {
            let heartbeat = neha_record_sql::postgres::heartbeat_pool_from(&pool)
                .await
                .expect("the test heartbeat pool opens");
            let pools = Arc::new(neha_record_sql::postgres::PgPools {
                business: Arc::new(pool),
                control: Arc::new(control),
                heartbeat: Arc::new(heartbeat),
            });
            let delegated = options
                .delegated
                .as_mut()
                .expect("a delegated open carries its seams");
            delegated.database = Some(neha_record_sql::postgres::Database::Postgres(pools));
            delegated.space_id_override = Some(space.id);
        }
        let opening =
            neha_space::OpeningSpace::open(options)
                .await
                .map_err(|error| match error {
                    neha_space::server::ServerError::Store(error) => {
                        space_store_failure(space.id, error)
                    }
                    error => HostingError::Server(error.to_string()),
                })?;
        if self.cp.proxy.deployment() == neha_space::config::DeploymentMode::Local {
            opening.set_local_host(public_host);
        }
        let bot_url = if self.cp.proxy.deployment() == neha_space::config::DeploymentMode::Local {
            let mut url = reqwest::Url::parse(&public_url)
                .map_err(|error| HostingError::Message(format!("the Space origin: {error}")))?;
            url.set_host(Some("127.0.0.1"))
                .map_err(|_| HostingError::Message("the Space origin has no host".to_owned()))?;
            url.origin().ascii_serialization()
        } else {
            public_url.clone()
        };
        opening
            .set_bot_url(bot_url)
            .map_err(|message| HostingError::Message(message.to_owned()))?;
        // A drain or fence that began while the Space was opening must abort
        // before any billing, recovery, or Run work below starts on a runtime
        // the unload would never hand off.
        let stopped_opening = || {
            if captured_node
                .as_ref()
                .is_some_and(crate::runtime::cluster::node_is_fenced)
            {
                return Some(HostingError::Unavailable("the Pod is fenced".to_owned()));
            }
            self.stopped_opening()
        };
        if let Some(error) = stopped_opening() {
            self.abort_stopped_opening(space.id, opening).await;
            return Err(error);
        }
        opening.start_billing_reconciliation(delegated_models);
        let opened = async {
            let server = opening.server();
            #[cfg(any(test, feature = "test-support"))]
            self.channel_config.apply_to_space(&server.channels);
            let owner = self
                .cp
                .accounts()
                .account(space.owner_account_id)
                .await?
                .ok_or_else(|| HostingError::Message("the Space Owner is gone".to_owned()))?;
            server
                .provision_delegated_owner(
                    &self.cp.subject(space.id, owner.id),
                    &owner.display_name,
                )
                .await
                .map_err(|error| HostingError::Message(error.to_string()))?;
            // The Record may be ahead of the host cache after an ownership
            // transfer committed while this Space was closed.
            self.repair_local_identity_roles(server).await?;
            self.sync_directory(space, server).await?;
            if ticket_path.is_some() {
                server
                    .issue_local_ticket(ticket_path.clone(), &public_url)
                    .await
                    .map_err(|error| HostingError::Server(error.to_string()))?;
            }
            if ticket_path.is_some() {
                self.sync_desktop_session_ticket(
                    space.id,
                    owner.id,
                    desktop_ticket_path.as_deref(),
                    &public_url,
                )
                .await?;
            }
            self.refresh_invitations_on_open(space.id, server).await;
            // Sync installed built-in plugins before the cursor and recovery:
            // a resumed Run then sees this release's embedded Skills, and the
            // push follower does not announce a silent upgrade. The sync never
            // fails the open.
            opening.sync_builtin_plugins().await;
            // Take the cursor before recovery: a Run this recovery fails must be
            // seen by the push follower too.
            let cursor = opening
                .last_seq()
                .await
                .map_err(|error| space_store_failure(space.id, error))?;
            // Run work starts below. Re-check the drain before recovery,
            // background tasks, or Run pumps start. This deliberately does not
            // take the serving map: an open runs inside its OnceCell, and a
            // caller may already hold the map while waiting for this cell to
            // initialize (a deletion drains the open that way).
            #[cfg(test)]
            self.pause_before_recovery(space.id).await;
            if let Some(error) = stopped_opening() {
                return Err(error);
            }
            #[cfg(test)]
            record_open_step(space.id, "recovery");
            opening
                .recover_runs()
                .await
                .map_err(|error| space_store_failure(space.id, error))?;
            // A drain that began during recovery must not let the spawns and
            // pump wake below start work either.
            if let Some(error) = stopped_opening() {
                return Err(error);
            }
            // A scan the shutdown catches must not enqueue or wake work on
            // this still-unpublished runtime; the gate reads the live
            // deployment state instead of a value sampled before the awaits,
            // and fails closed if the deployment runtime has already dropped.
            let control = Arc::downgrade(self);
            let halt_node = captured_node.clone();
            let halt: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
                if halt_node
                    .as_ref()
                    .is_some_and(crate::runtime::cluster::node_is_fenced)
                {
                    return true;
                }
                control
                    .upgrade()
                    .is_none_or(|hosting| hosting.pod_is_draining() || hosting.pod_is_fenced())
            });
            opening
                .start_background_tasks(cursor, halt)
                .await
                .map_err(HostingError::Task)?;
            // Platform startup above awaits. A shutdown or fence that began
            // there must refuse this runtime before the queue wake can start a
            // Run or Model attempt on a Space this Pod is no longer opening.
            #[cfg(test)]
            self.pause_before_publish(space.id).await;
            if let Some(error) = stopped_opening() {
                return Err(error);
            }
            #[cfg(test)]
            record_open_step(space.id, "wake");
            Ok::<(), HostingError>(())
        }
        .await;
        if let Err(error) = opened {
            self.abort_stopped_opening(space.id, opening).await;
            return Err(error);
        }

        Ok(Arc::new(opening.finish()))
    }

    /// Keeps the Desktop session ticket beside the Local Computer ticket in
    /// step with whether this Space may still restore a Desktop session.
    ///
    /// `desktop-session.ticket` lives at
    /// `<config>/spaces/<browser-host-key>/desktop-session.ticket`, a sibling
    /// key folder to the per-Space `<config>/spaces/<space-home-key>/local-computer.ticket`
    /// inside the protected configuration directory that built-in Bot file
    /// tools and sandboxed MCP servers cannot read. Desktop derives the folder
    /// from the `Local browser:` origin, so it lives under the deployment's
    /// browser-host key. When the Desktop flag is off, or the Space is no
    /// longer a passwordless single-member Local Space, the file is removed
    /// and every issued ticket is cleared so a bare `neha serve` cannot leave
    /// a usable file or credential behind. A password, a bound passkey, a
    /// confirmed Authenticator, a second Member joining, or a redeemed ticket
    /// withdraws the file and live tickets at once.
    async fn sync_desktop_session_ticket(
        &self,
        space_id: Id,
        owner: Id,
        ticket_path: Option<&std::path::Path>,
        public_url: &str,
    ) -> Result<(), HostingError> {
        self.cp
            .remember_desktop_ticket_path(ticket_path.map(std::path::Path::to_path_buf));
        if !self.desktop_local_auth() {
            self.cp.clear_desktop_session_tickets().await?;
            if let Some(path) = ticket_path {
                remove_file_if_present(path).await?;
            }
            return Ok(());
        }
        match self
            .cp
            .refresh_desktop_session_ticket(space_id, owner)
            .await?
        {
            Some(ticket) => {
                if let Some(path) = ticket_path {
                    neha_space::identity::ticket::write(path, &ticket, public_url)
                        .await
                        .map_err(|error| HostingError::Server(error.to_string()))?;
                }
            }
            None => {
                if let Some(path) = ticket_path {
                    remove_file_if_present(path).await?;
                }
            }
        }
        Ok(())
    }

    /// Returns the running Space for one address and finishes any Member
    /// cleanup that committed while it was unavailable.
    pub(crate) async fn space(
        self: &Arc<Self>,
        address: &str,
    ) -> Result<Arc<SpaceRuntime>, StatusCode> {
        let space = self.space_row_by_address(address).await?;
        self.space_for(&space).await
    }

    /// Returns the running Space for an already-read Space row, finishes any
    /// pending Member cleanup that is due a check, and keeps the failure typed.
    pub(crate) async fn space_for_result(
        self: &Arc<Self>,
        space: &HostSpace,
    ) -> Result<Arc<SpaceRuntime>, OpenFailure> {
        let runtime = self.open_runtime_for_result(space).await?;
        if self.member_cleanup_check_due(space.id)
            && let Ok(pending) = self
                .cp
                .spaces()
                .pending_space_member_cleanups(space.id)
                .await
            && !pending.is_empty()
        {
            self.start_pending_member_cleanup(space.id, Arc::clone(&runtime))
                .await;
        }
        Ok(runtime)
    }

    /// Returns the running Space for an already-read Space row and finishes
    /// any pending Member cleanup that is due a check.
    pub(crate) async fn space_for(
        self: &Arc<Self>,
        space: &HostSpace,
    ) -> Result<Arc<SpaceRuntime>, StatusCode> {
        self.space_for_result(space)
            .await
            .map_err(|failure| failure.status())
    }

    /// Reads one Space row by address under the background step budget.
    pub(super) async fn space_row_by_address(
        &self,
        address: &str,
    ) -> Result<HostSpace, StatusCode> {
        if !self.placement.hosts_spaces() {
            return Err(StatusCode::MISDIRECTED_REQUEST);
        }
        if self.pod_is_fenced() {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        tokio::time::timeout(
            BACKGROUND_STEP_TIMEOUT,
            self.cp.spaces().space_by_address(address),
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::NOT_FOUND)
    }

    /// Reads one Space row by its configured custom hostname under the
    /// background step budget.
    pub(super) async fn space_row_by_custom_host(
        &self,
        host: &str,
    ) -> Result<HostSpace, StatusCode> {
        if !self.placement.hosts_spaces() {
            return Err(StatusCode::MISDIRECTED_REQUEST);
        }
        if self.pod_is_fenced() {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        tokio::time::timeout(
            BACKGROUND_STEP_TIMEOUT,
            self.cp.spaces().space_by_custom_host(host),
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::NOT_FOUND)
    }

    /// Returns whether this Pod has self-fenced after missed heartbeats.
    pub(super) fn pod_is_fenced(&self) -> bool {
        self.placement.is_fenced()
    }

    /// Returns whether this Pod stopped opening Spaces for the drain.
    ///
    /// A Cluster Pod persists the marker in `cluster_nodes`; every deployment
    /// also marks the in-process stop before it releases its first Space.
    pub(super) fn pod_is_draining(&self) -> bool {
        self.placement.is_node_draining() || self.cp.is_shutting_down()
    }

    /// Returns why this Pod must not finish opening a Space, when it must not.
    ///
    /// The open path re-checks this after the lease is acquired and before
    /// recovery, background tasks, or Run pumps start: a drain or fence that
    /// began while the Space was opening must not do work the unload would
    /// abort without a handoff checkpoint.
    pub(super) fn stopped_opening(&self) -> Option<HostingError> {
        // Fencing outranks a drain: a fenced Pod answers 503, never 421, even
        // when both began together.
        if self.pod_is_fenced() {
            return Some(HostingError::Unavailable("the Pod is fenced".to_owned()));
        }
        if self.pod_is_draining() {
            return Some(HostingError::OwnerMoved);
        }
        None
    }

    /// Aborts a live runtime that was refused before publication because the
    /// Pod began draining or fenced.
    pub(super) async fn abort_stopped_hosted(self: &Arc<Self>, id: Id, runtime: &SpaceRuntime) {
        if !self.pod_is_fenced() && self.pod_is_draining() {
            if runtime
                .abort_for_drain_with_fence(|| self.pod_is_fenced())
                .await
                && self.placement.is_cluster()
                && !self.pod_is_fenced()
                && let Some(wake) = self.fire_handoff_wake(id)
            {
                let _ = wake.await;
            }
        } else {
            runtime.abort().await;
        }
    }

    /// Aborts an incomplete activation refused because the Pod began draining
    /// or fenced.
    async fn abort_stopped_opening(self: &Arc<Self>, id: Id, opening: neha_space::OpeningSpace) {
        if !self.pod_is_fenced() && self.pod_is_draining() {
            if opening
                .abort_for_drain_with_fence(|| self.pod_is_fenced())
                .await
                && self.placement.is_cluster()
                && !self.pod_is_fenced()
                && let Some(wake) = self.fire_handoff_wake(id)
            {
                let _ = wake.await;
            }
        } else {
            opening.abort().await;
        }
    }

    /// Tears down a runtime built by `open_runtime` that cannot be published,
    /// serialized with `unload_runtime` and `stop_space_runtime` on
    /// `shutdowns[id]`.
    ///
    /// Keeps `id` registered in `self.opening` until teardown finishes (when
    /// this caller still owns `cell`) so `RunningHosting::shutdown()` cannot
    /// observe both `spaces` and `opening` empty and exit while a drain
    /// checkpoint is still running. If `unload_runtime` or `stop_space_runtime`
    /// already claimed and removed `cell` from `self.opening`, that caller
    /// already tore down `runtime` under `shutdowns[id]`, so this is a no-op.
    pub(super) async fn abort_unpublished_open(
        self: &Arc<Self>,
        id: Id,
        cell: &OpeningCell,
        runtime: &Arc<SpaceRuntime>,
        drain_handoff: bool,
    ) {
        let shutdown = self.shutdown_lock(id).await;
        let _shutdown = shutdown.lock().await;
        self.abort_unpublished_locked(id, cell, runtime, drain_handoff)
            .await;
    }

    /// Aborts a runtime that must not be published; the caller holds
    /// `shutdowns[id]`.
    async fn abort_unpublished_locked(
        self: &Arc<Self>,
        id: Id,
        cell: &OpeningCell,
        runtime: &Arc<SpaceRuntime>,
        drain_handoff: bool,
    ) {
        let still_owns_cell = {
            let opening = self.opening.lock().await;
            opening.get(&id).is_some_and(|current| current.ptr_eq(cell))
        };
        if !still_owns_cell {
            // `cluster_round` clears `self.opening` on a fence without awaiting
            // in-flight openings so a wedged open cannot block fencing. If
            // nobody else tore this runtime down, close and abort it here so
            // background tasks and Run pumps never leak alive on a fenced Pod.
            if !runtime.is_closed() {
                runtime.abort().await;
            }
            return;
        }
        if drain_handoff && !self.pod_is_fenced() {
            if runtime
                .abort_for_drain_with_fence(|| self.pod_is_fenced())
                .await
                && self.placement.is_cluster()
                && !self.pod_is_fenced()
                && let Some(wake) = self.fire_handoff_wake(id)
            {
                let _ = wake.await;
            }
        } else {
            runtime.abort().await;
        }
        let mut opening = self.opening.lock().await;
        if opening.get(&id).is_some_and(|current| current.ptr_eq(cell)) {
            opening.remove(&id);
        }
    }

    /// Waits for a Space that already entered its post-`store.drain()`
    /// checkpoint window to close, so callers receive `421` (or `503` if
    /// fenced) only after the lease is released rather than a transient `503`.
    pub(super) async fn wait_for_draining_close(&self, runtime: &SpaceRuntime) -> StatusCode {
        runtime.wait_for_close(SOCKET_CLOSE_GRACE).await;
        if self.pod_is_fenced() {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::MISDIRECTED_REQUEST
        }
    }

    /// Re-reads one Space host row under the background step budget without
    /// holding the serving-map lock.
    async fn current_open_space_row(&self, space_id: Id) -> Result<Option<HostSpace>, ()> {
        tokio::time::timeout(BACKGROUND_STEP_TIMEOUT, self.cp.spaces().space(space_id))
            .await
            .map_err(|_| ())?
            .map_err(|_| ())
    }

    /// Opens or returns a Space runtime without running pending Member cleanup.
    ///
    /// Address-based convenience for tests and for callers that do not already
    /// hold the Space row; request paths pass their read row to
    /// [`Self::open_runtime_for`] instead of reading it again.
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    pub(crate) async fn open_runtime(
        self: &Arc<Self>,
        address: &str,
    ) -> Result<Arc<SpaceRuntime>, StatusCode> {
        let space = self.space_row_by_address(address).await?;
        self.open_runtime_for(&space).await
    }

    /// Opens or returns a Space runtime for an already-read Space row without
    /// running pending Member cleanup.
    pub(crate) async fn open_runtime_for(
        self: &Arc<Self>,
        space: &HostSpace,
    ) -> Result<Arc<SpaceRuntime>, StatusCode> {
        self.open_runtime_for_result(space)
            .await
            .map_err(|failure| failure.status())
    }

    /// Opens or returns a Space runtime, keeping the failure typed until the
    /// caller chooses between an HTTP status and a startup refusal.
    pub(crate) async fn open_runtime_for_result(
        self: &Arc<Self>,
        space: &HostSpace,
    ) -> Result<Arc<SpaceRuntime>, OpenFailure> {
        if !self.placement.hosts_spaces() {
            return Err(OpenFailure::Status(StatusCode::MISDIRECTED_REQUEST));
        }
        if self.pod_is_fenced() {
            return Err(OpenFailure::Status(StatusCode::SERVICE_UNAVAILABLE));
        }
        // A Space in another compute pool is served by that pool's Pods. Refuse
        // it before any lease claim, runtime open, or Supervisor call, and
        // answer the bare 421 that moves the request to its real owner.
        if space.compute_pool != self.compute_pool {
            return Err(OpenFailure::Status(StatusCode::MISDIRECTED_REQUEST));
        }
        if space.deleted_at.is_some() || space.status != SpaceStatus::Active {
            return Err(OpenFailure::Status(StatusCode::NOT_FOUND));
        }
        // A Space this Pod already serves keeps serving while the Pod drains:
        // in-flight Bot CLI callbacks, client commands, and file reads must not
        // fail merely because no new Space is opened here. Once its store has
        // drained for the final checkpoint, wait for the close so the caller
        // gets `421` after the lease releases instead of a `503` from a closed
        // store.
        let cached = self.spaces.read().await.get(&space.id).cloned();
        if let Some(runtime) = cached {
            if runtime.is_draining_store_closed() {
                return Err(OpenFailure::Status(
                    self.wait_for_draining_close(&runtime).await,
                ));
            }
            if runtime.is_closed_or_lost_ownership() {
                // A runtime whose store failed or whose lease moved ownership
                // must not stay cached forever: evict it before the normal
                // reopen path claims a fresh lease and store.
                self.evict_dead_runtime(space.id, &runtime).await;
            } else {
                return Ok(runtime);
            }
        }
        // Fencing outranks draining; check both before any Cluster owner lookup
        // so a draining Pod avoids a redundant database roundtrip.
        if self.pod_is_fenced() {
            return Err(OpenFailure::Status(StatusCode::SERVICE_UNAVAILABLE));
        }
        // This Pod no longer holds the Space and is stopping: do not take the
        // lease back. Answer 421 so the client reaches the new Owner.
        if self.pod_is_draining() {
            return Err(OpenFailure::Status(StatusCode::MISDIRECTED_REQUEST));
        }
        #[cfg(feature = "postgres")]
        if self.placement.is_cluster() {
            match self.owner(space.id).await {
                Ok(control::Owner::Remote { .. }) => {
                    return Err(OpenFailure::Status(StatusCode::MISDIRECTED_REQUEST));
                }
                // An expired or missing Owner is claimable. The atomic lease
                // acquire below remains authoritative: draining only keeps
                // the Gateway from assigning new cold Spaces; liveness is
                // decided solely by the 15-second Pod heartbeat.
                Ok(control::Owner::Unavailable) => {}
                _ => {}
            }
        }
        #[cfg(test)]
        self.pause_opening_admission(space.id).await;
        // Publication and orphan reclamation share this per-Space gate. Opens
        // hold the shared side from before the opening cell is used through
        // the serving-map insertion, so concurrent requests for one cold Space
        // share its `OnceCell`. Reclamation only ever takes the exclusive side
        // with `try_write`, so a live open keeps it from reclaiming and a slow
        // open never blocks the cluster or maintenance round.
        let gate = self.publish_gate(space.id).await;
        let _gate = gate.read().await;
        // A concurrent open may have published while this request waited for
        // the shared gate; serve that runtime without another database read.
        if let Some(runtime) = self.spaces.read().await.get(&space.id).cloned() {
            if runtime.is_draining_store_closed() {
                return Err(OpenFailure::Status(
                    self.wait_for_draining_close(&runtime).await,
                ));
            }
            if !runtime.is_closed_or_lost_ownership() {
                return Ok(runtime);
            }
            self.evict_dead_runtime(space.id, &runtime).await;
        }
        // The check and the insertion share the opening lock, so a shutdown
        // that observed both maps empty cannot be broken by an open that was
        // descheduled between its check and this insertion.
        let cell = {
            let mut opening = self.opening.lock().await;
            if self.pod_is_fenced() {
                return Err(OpenFailure::Status(StatusCode::SERVICE_UNAVAILABLE));
            }
            if self.pod_is_draining() {
                return Err(OpenFailure::Status(StatusCode::MISDIRECTED_REQUEST));
            }
            opening
                .entry(space.id)
                .or_insert_with(OpeningCell::new)
                .clone()
        };
        let hosting_for_open = Arc::clone(self);
        let space_for_open = space.clone();
        let result = cell
            .start_or_wait(|open_cell| async move {
                let opened = async {
                    #[cfg(any(test, feature = "test-support"))]
                    hosting_for_open.pause_open(space_for_open.id).await;
                    let current = match tokio::time::timeout(
                        BACKGROUND_STEP_TIMEOUT,
                        hosting_for_open.cp.spaces().space(space_for_open.id),
                    )
                    .await
                    {
                        Ok(Ok(current)) => current,
                        _ => {
                            return Err(OpenFailure::Message(OPEN_STORAGE_UNAVAILABLE.to_owned()));
                        }
                    };
                    if current.is_none_or(|current| {
                        current.compute_pool != hosting_for_open.compute_pool
                            || current.deleted_at.is_some()
                            || current.status != SpaceStatus::Active
                    }) {
                        return Err(OpenFailure::Message("the Space was deleted".to_owned()));
                    }
                    hosting_for_open.open_space(&space_for_open).await.map_err(
                        |error| match error {
                            HostingError::SpaceRefused { space_id, reason } => {
                                OpenFailure::Refused { space_id, reason }
                            }
                            error => OpenFailure::Message(error.to_string()),
                        },
                    )
                }
                .await;
                match opened {
                    Ok(runtime) => {
                        if hosting_for_open.pod_is_fenced() || open_cell.is_fenced() {
                            runtime.abort().await;
                            {
                                let mut opening = hosting_for_open.opening.lock().await;
                                if opening
                                    .get(&space_for_open.id)
                                    .is_some_and(|current| current.ptr_eq(&open_cell))
                                {
                                    opening.remove(&space_for_open.id);
                                }
                            }
                            open_cell
                                .resolve(Err(OpenFailure::Message("the Pod is fenced".to_owned())));
                            return;
                        }
                        open_cell.resolve(Ok(Arc::clone(&runtime)));
                        if !open_cell.has_waiters() {
                            // All callers were cancelled while `open_space` ran
                            // (for example Gateway's cold-wake timeout). Publish
                            // the opened runtime under the shared publication
                            // gate so the next retry finds it warm immediately
                            // instead of racing orphan reclamation.
                            let gate = hosting_for_open.publish_gate(space_for_open.id).await;
                            let _gate = gate.read().await;
                            let _ = hosting_for_open
                                .publish_opened_runtime(space_for_open.id, &open_cell, &runtime)
                                .await;
                        } else if (open_cell.is_fenced() || hosting_for_open.pod_is_fenced())
                            && !runtime.is_closed()
                        {
                            runtime.abort().await;
                        }
                    }
                    Err(error) => {
                        // Clear the failed cell before waking waiters so no new
                        // request can observe a stale failure in `opening`.
                        {
                            let mut opening = hosting_for_open.opening.lock().await;
                            if opening
                                .get(&space_for_open.id)
                                .is_some_and(|current| current.ptr_eq(&open_cell))
                            {
                                opening.remove(&space_for_open.id);
                            }
                        }
                        open_cell.resolve(Err(error));
                    }
                }
            })
            .await;
        match result {
            Ok(runtime) => {
                #[cfg(test)]
                self.pause_after_open_init(space.id).await;
                self.publish_opened_runtime(space.id, &cell, &runtime)
                    .await
                    .map_err(OpenFailure::Status)
            }
            Err(error) => {
                // A failed open leaves no cached failure: the next request
                // tries again after a transient disk or lock problem.
                {
                    let mut opening = self.opening.lock().await;
                    if opening
                        .get(&space.id)
                        .is_some_and(|current| current.ptr_eq(&cell))
                    {
                        opening.remove(&space.id);
                    }
                }
                // Fencing outranks a drain: a fenced Pod must answer 503 even
                // when a stop began during the same open.
                if self.pod_is_fenced() {
                    return Err(OpenFailure::Status(StatusCode::SERVICE_UNAVAILABLE));
                }
                // A stop that began during the open makes another Pod the
                // right destination, whatever the local failure was.
                if self.pod_is_draining() {
                    return Err(OpenFailure::Status(StatusCode::MISDIRECTED_REQUEST));
                }
                let message = match error {
                    OpenFailure::Refused { space_id, reason } => {
                        tracing::error!(
                            target: "neha::hosting",
                            event = "hosting.space.refused",
                            space = %space_id,
                            reason = %reason,
                            "the Space's saved state cannot be trusted; refusing to open"
                        );
                        return Err(OpenFailure::Refused { space_id, reason });
                    }
                    OpenFailure::Message(message) => message,
                    OpenFailure::Status(status) => return Err(OpenFailure::Status(status)),
                };
                if message == OPEN_STORAGE_UNAVAILABLE {
                    return Err(OpenFailure::Status(StatusCode::SERVICE_UNAVAILABLE));
                }
                tracing::warn!(
                    target: "neha::hosting",
                    space = %space.id,
                    error = %message,
                    "a Space could not be opened"
                );
                #[cfg(feature = "postgres")]
                let status = if self.placement.is_cluster() {
                    if matches!(
                        self.owner(space.id).await,
                        Ok(control::Owner::Remote { .. })
                    ) {
                        StatusCode::MISDIRECTED_REQUEST
                    } else {
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                };
                #[cfg(feature = "postgres")]
                return Err(OpenFailure::Status(status));
                #[cfg(not(feature = "postgres"))]
                {
                    let _ = space;
                    Err(OpenFailure::Status(StatusCode::INTERNAL_SERVER_ERROR))
                }
            }
        }
    }

    /// Validates and publishes an already-opened Space runtime into `spaces`,
    /// or aborts it if the Space was deleted, stopped, drained, or fenced.
    ///
    /// Callers must hold the shared `publish_gate(space_id)` read guard.
    async fn publish_opened_runtime(
        self: &Arc<Self>,
        space_id: Id,
        cell: &OpeningCell,
        runtime: &Arc<SpaceRuntime>,
    ) -> Result<Arc<SpaceRuntime>, StatusCode> {
        // Re-read the host row before taking the serving-map lock: a silent
        // database failure must never hold `spaces` while a fenced unload
        // needs it. The read is bounded like every other background database
        // step.
        let current = match self.current_open_space_row(space_id).await {
            Ok(current) => current,
            Err(()) => {
                self.abort_unpublished_open(space_id, cell, runtime, false)
                    .await;
                return Err(StatusCode::SERVICE_UNAVAILABLE);
            }
        };
        let active = |row: &Option<HostSpace>| {
            row.as_ref().is_some_and(|current| {
                current.compute_pool == self.compute_pool
                    && current.deleted_at.is_none()
                    && current.status == SpaceStatus::Active
            })
        };
        if !active(&current) {
            self.abort_unpublished_open(space_id, cell, runtime, false)
                .await;
            return Err(StatusCode::NOT_FOUND);
        }
        // Confirm this request still owns the opening cell before it publishes.
        // A fence, stop, or newer open may have cleared it while this runtime
        // was being built.
        let still_opening = {
            let opening = self.opening.lock().await;
            opening
                .get(&space_id)
                .is_some_and(|current| current.ptr_eq(cell))
        };
        if !still_opening {
            let deleted = matches!(
                self.current_open_space_row(space_id).await,
                Ok(current) if !active(&current)
            );
            self.abort_unpublished_open(space_id, cell, runtime, false)
                .await;
            return Err(if deleted {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            });
        }
        // The publication gate already serializes this insertion with orphan
        // reclamation: a runtime inserted here is published and must never be
        // aborted by reclamation.
        let mut spaces = self.spaces.write().await;
        // Another request may have won the insertion while this one waited for
        // the shared open: it is the serving runtime unless it has since died
        // and this fresh runtime must replace it.
        loop {
            let Some(existing) = spaces.get(&space_id).cloned() else {
                break;
            };
            drop(spaces);
            if existing.is_draining_store_closed() {
                return Err(self.wait_for_draining_close(&existing).await);
            }
            if !existing.is_closed_or_lost_ownership() {
                return Ok(existing);
            }
            self.evict_dead_runtime(space_id, &existing).await;
            spaces = self.spaces.write().await;
        }
        // A fence or a drain that began during the open must abort the runtime
        // this request just built, before it can serve a single request or
        // keep a lease this Pod may no longer hold.
        if self.pod_is_fenced() {
            drop(spaces);
            self.abort_unpublished_open(space_id, cell, runtime, false)
                .await;
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        if self.pod_is_draining() {
            drop(spaces);
            self.abort_unpublished_open(space_id, cell, runtime, true)
                .await;
            return Err(StatusCode::MISDIRECTED_REQUEST);
        }
        if runtime.is_closed_or_lost_ownership() {
            drop(spaces);
            let deleted = matches!(
                self.current_open_space_row(space_id).await,
                Ok(current) if !active(&current)
            );
            self.abort_unpublished_open(space_id, cell, runtime, false)
                .await;
            return Err(if deleted {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            });
        }
        spaces.insert(space_id, Arc::clone(runtime));
        Ok(Arc::clone(runtime))
    }

    /// Evicts one closed or ownership-lost runtime from the serving map and
    /// finishes its teardown before the Space is reopened.
    ///
    /// Serialized with `unload_runtime` and `stop_space_runtime` on
    /// `shutdowns[id]`, but claims only the given cached runtime and its
    /// matching `opening` cell: a concurrent open may already have registered
    /// a fresh cell that this eviction must not clear.
    async fn evict_dead_runtime(self: &Arc<Self>, id: Id, stale: &Arc<SpaceRuntime>) {
        let shutdown = self.shutdown_lock(id).await;
        let _shutdown = shutdown.lock().await;
        // Keep the dead runtime in the serving map through teardown so every
        // concurrent request for it waits on `shutdowns[id]` instead of opening
        // a second runtime against the same home and lease.
        let still_cached = self
            .spaces
            .read()
            .await
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, stale));
        if !still_cached {
            return;
        }
        let runtime = Arc::clone(stale);
        let mode = if self.pod_is_fenced() {
            neha_space::UnloadMode::Fenced
        } else {
            neha_space::UnloadMode::Stop { passivate: false }
        };
        let _ = runtime
            .unload_with_fence(mode, || self.pod_is_fenced())
            .await;
        let removed = {
            let mut spaces = self.spaces.write().await;
            if spaces
                .get(&id)
                .is_some_and(|current| Arc::ptr_eq(current, &runtime))
            {
                spaces.remove(&id).is_some()
            } else {
                false
            }
        };
        if removed {
            self.forget_member_cleanup_check(id);
        }
        {
            let mut opening = self.opening.lock().await;
            let matching = opening.get(&id).is_some_and(|cell| {
                cell.get()
                    .and_then(Result::ok)
                    .is_some_and(|current| Arc::ptr_eq(&current, &runtime))
            });
            if matching {
                opening.remove(&id);
            }
        }
    }

    /// Reclaims initialized openings that were never published because the
    /// requesting client went away, so their background tasks and lease do not
    /// leak until the Space is opened again.
    pub(super) async fn reclaim_orphaned_opening(self: &Arc<Self>) {
        let candidates = {
            let published: HashSet<Id> = self.spaces.read().await.keys().copied().collect();
            let opening = self.opening.lock().await;
            opening
                .iter()
                .filter(|(id, cell)| !published.contains(id) && cell.initialized())
                .map(|(id, cell)| (*id, cell.clone()))
                .collect::<Vec<_>>()
        };
        for (id, cell) in candidates {
            #[cfg(test)]
            self.pause_reclaim_orphan_before_lock(id).await;
            let gate = self.publish_gate(id).await;
            let Ok(_gate) = gate.try_write() else {
                // A live open still holds the shared gate while it uses or
                // publishes this cell, so it is not an orphan. Skip it instead
                // of blocking the cluster or maintenance round behind a slow
                // open; the next round reclaims it if that open was cancelled.
                continue;
            };
            // Publication holds the shared gate until its runtime is in
            // `spaces` (or aborted); with the exclusive gate held no open can
            // publish, and a runtime that did reach the serving map must never
            // be aborted here.
            if self.spaces.read().await.contains_key(&id) {
                continue;
            }
            let current = {
                let opening = self.opening.lock().await;
                opening
                    .get(&id)
                    .filter(|current| current.ptr_eq(&cell))
                    .cloned()
            };
            let Some(current) = current else {
                continue;
            };
            let Some(Ok(runtime)) = current.get() else {
                // A failed initialization left an empty cache entry behind;
                // drop it so the next request retries the open.
                let mut opening = self.opening.lock().await;
                if opening
                    .get(&id)
                    .is_some_and(|current| current.ptr_eq(&cell))
                {
                    opening.remove(&id);
                }
                continue;
            };
            // Teardown is serialized through `shutdowns[id]`; the publication
            // gate held above guarantees no publisher can insert meanwhile.
            self.abort_unpublished_open(id, &cell, &runtime, false)
                .await;
        }
    }

    /// Releases one Space during a bounded Pod drain and returns any spawned
    /// handoff wake task so shutdown can await it before exiting.
    pub(crate) async fn drain_space(
        self: &Arc<Self>,
        id: Id,
        drain: Option<SpaceDrain>,
    ) -> Option<JoinHandle<()>> {
        let (result, wake) = self.unload_runtime_with_wake(id, true, false, drain).await;
        if let Err(error) = result {
            tracing::warn!(
                target: "neha::cluster",
                event = "cluster.drain_space_failed",
                space = %id,
                error = %error,
                "the Space could not finish its drain checkpoint"
            );
        }
        wake
    }

    /// Closes and removes one runtime, optionally persisting passivation state.
    ///
    /// `drain` is `Some(request)` when a stopping Pod unloads the Space: it
    /// reaches a safe point for its active Runs (at most `request.budget`),
    /// its commands settle, its checkpoint releases the lease, and only then
    /// does it stop serving and answer `1012`. A Cluster handoff has a
    /// successor Owner and skips worker parking; a Standalone stop has none
    /// and stops its Hosted Workers before the final flush.
    pub(crate) async fn unload_runtime(
        self: &Arc<Self>,
        id: Id,
        release: bool,
        prepare_passivation: bool,
        drain: Option<SpaceDrain>,
    ) -> Result<(), HostingError> {
        self.unload_runtime_with_wake(id, release, prepare_passivation, drain)
            .await
            .0
    }

    async fn unload_runtime_with_wake(
        self: &Arc<Self>,
        id: Id,
        release: bool,
        prepare_passivation: bool,
        drain: Option<SpaceDrain>,
    ) -> (Result<(), HostingError>, Option<JoinHandle<()>>) {
        let shutdown = self.shutdown_lock(id).await;
        let _shutdown = shutdown.lock().await;
        let opening = self.opening.lock().await.remove(&id);
        let runtime = self.spaces.read().await.get(&id).cloned();
        let runtime = match (runtime, opening) {
            (Some(runtime), _) => Some(runtime),
            (None, Some(cell)) => cell.wait_or_cancel("the Space is draining").await.ok(),
            (None, None) => None,
        };
        let Some(runtime) = runtime else {
            return (Ok(()), None);
        };
        let fenced = self.pod_is_fenced();
        let drain = drain.filter(|_| release && !fenced);
        let mode = match (release && !fenced, drain) {
            (false, _) => neha_space::UnloadMode::Fenced,
            (true, Some(request)) => neha_space::UnloadMode::Drain {
                budget: request.budget,
                handoff: request.handoff,
            },
            (true, None) => neha_space::UnloadMode::Stop {
                passivate: prepare_passivation,
            },
        };
        let outcome = runtime
            .unload_with_fence(mode, || self.pod_is_fenced())
            .await;
        let drained = drain.is_some() && !outcome.fenced;
        #[cfg(test)]
        if drained {
            if outcome.parked_workers {
                record_drain_step(id, "manager_stopped");
                record_drain_step(id, "parked_workers");
            }
            record_drain_step(id, "checkpoint");
        }
        if self.spaces.write().await.remove(&id).is_some() {
            self.forget_member_cleanup_check(id);
        }
        #[cfg(test)]
        if drained {
            record_drain_step(id, "removed");
        }
        if drained {
            // The last thing a drain does to its clients: `pod_draining()` is
            // still true, so every socket handler answers a standard 1012 and
            // the client reconnects silently to the new or restarted Space.
            runtime.close();
            #[cfg(test)]
            record_drain_step(id, "closed");
        }
        let wake = if outcome.wake_after_handoff
            && !outcome.fenced
            && !self.pod_is_fenced()
            && drain.is_some_and(|request| request.handoff)
        {
            self.fire_handoff_wake(id)
        } else {
            None
        };
        // Wait for accepted WebSocket handlers (clients, Computers, and
        // Viewers) to finish flushing their `1012` close frame before the
        // process can exit, bounded so a wedged peer cannot stall shutdown.
        if drained
            && !runtime
                .wait_for_accepted_sockets_bounded(SOCKET_CLOSE_GRACE)
                .await
        {
            tracing::warn!(
                target: "neha::cluster",
                event = "cluster.drain_socket_close_timeout",
                space = %id,
                "accepted WebSocket handlers did not finish flushing 1012 within the grace"
            );
        }
        drop(runtime);
        (
            outcome
                .checkpoint_result
                .map_err(|error| HostingError::Store(error.to_string())),
            wake,
        )
    }

    /// Asks the Gateway to wake this Space's new Owner and returns the spawned
    /// handle so shutdown can await it before exiting.
    ///
    /// The due-now wakeup the drain checkpoint wrote keeps the work from
    /// stalling even when this request fails; firing it here cuts the
    /// Unattended Run handoff to about one request.
    pub(super) fn fire_handoff_wake(self: &Arc<Self>, id: Id) -> Option<JoinHandle<()>> {
        #[cfg(test)]
        record_drain_step(id, "wake");
        #[cfg(feature = "postgres")]
        {
            let gateway = self.gateway_url()?.to_owned();
            let hosting = Arc::clone(self);
            Some(tokio::spawn(async move {
                if let Err(error) = hosting
                    .wake_space_through_gateway(id, &gateway, LOCAL_GATEWAY_CONTROL_TIMEOUT)
                    .await
                {
                    tracing::warn!(
                        target: "neha::cluster",
                        event = "cluster.handoff_wake_failed",
                        space = %id,
                        error = %error,
                        "the handoff wake failed; the due-now wakeup remains for the scanner"
                    );
                }
            }))
        }
        #[cfg(not(feature = "postgres"))]
        {
            let _ = id;
            None
        }
    }

    pub(super) fn gateway_url(&self) -> Option<&str> {
        self.gateway_url.get().map(String::as_str)
    }

    /// Opens one active Space in this process without routing through the Gateway.
    pub(crate) async fn wake_space_local(self: &Arc<Self>, id: Id) -> Result<(), HostingError> {
        let Some(space) = tokio::time::timeout(BACKGROUND_STEP_TIMEOUT, self.cp.spaces().space(id))
            .await
            .map_err(|_| HostingError::Message("the Space wake lookup timed out".to_owned()))??
        else {
            return Ok(());
        };
        if space.deleted_at.is_some() || space.status != SpaceStatus::Active {
            return Ok(());
        }
        if space.compute_pool != self.compute_pool {
            return Err(HostingError::OwnerMoved);
        }
        let runtime = self
            .open_runtime_for_result(&space)
            .await
            .map_err(|failure| {
                failure.into_hosting_error(|status| {
                    if status == StatusCode::MISDIRECTED_REQUEST {
                        HostingError::OwnerMoved
                    } else {
                        HostingError::Unavailable(format!(
                            "the Space could not be woken locally ({status})"
                        ))
                    }
                })
            })?;
        runtime.wake();
        Ok(())
    }

    /// Activates one restored Space and synchronously finishes Member cleanup.
    pub(crate) async fn unfreeze_space_local(self: &Arc<Self>, id: Id) -> Result<(), HostingError> {
        if !self.placement.hosts_spaces() {
            return Err(HostingError::OwnerMoved);
        }
        let space = self
            .cp
            .spaces()
            .space(id)
            .await?
            .filter(|space| space.deleted_at.is_none() && space.status == SpaceStatus::Active)
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.compute_pool != self.compute_pool {
            return Err(HostingError::OwnerMoved);
        }
        #[cfg(any(test, feature = "test-support"))]
        let _done = UnfreezeDoneGuard(self.take_unfreeze_done(id));
        let runtime = self
            .open_runtime_for_result(&space)
            .await
            .map_err(|failure| {
                failure.into_hosting_error(|status| {
                    if status == StatusCode::MISDIRECTED_REQUEST {
                        HostingError::OwnerMoved
                    } else {
                        HostingError::Unavailable(format!(
                            "the Space could not be opened ({status})"
                        ))
                    }
                })
            })?;
        runtime.wake();
        #[cfg(any(test, feature = "test-support"))]
        self.pause_unfreeze_cleanup(id).await;
        if let Err(error) = self.cleanup_pending_members(id, &runtime).await {
            self.stop_space_runtime(id).await;
            if let Some(current) = self.cp.spaces().space(id).await?
                && (current.status != SpaceStatus::Active || current.deleted_at.is_some())
            {
                return Err(HostingError::Unavailable(
                    "the Space was disabled while unfreezing".to_owned(),
                ));
            }
            return Err(error);
        }
        if let Some(current) = self.cp.spaces().space(id).await?
            && (current.status != SpaceStatus::Active || current.deleted_at.is_some())
        {
            self.stop_space_runtime(id).await;
            return Err(HostingError::Unavailable(
                "the Space was disabled while unfreezing".to_owned(),
            ));
        }
        Ok(())
    }

    /// Activates a restored Space through the Gateway or a healthy Space Pod.
    pub(crate) async fn unfreeze_space_through_gateway(
        self: &Arc<Self>,
        id: Id,
    ) -> Result<(), HostingError> {
        let path = format!("/internal/spaces/{id}/unfreeze");
        let pool = self.required_space_compute_pool(id).await?;
        if self.compute_pool_is_local(&pool) {
            if let Some(gateway) = self.gateway_url() {
                let target = Self::internal_target(gateway, &path, None)?;
                return self.post_unfreeze(id, &target, self.unfreeze_timeout).await;
            }
            let address = self.healthy_space_node(&pool).await?;
            let target = Self::internal_target(&format!("http://{address}"), &path, None)?;
            return self.post_unfreeze(id, &target, self.unfreeze_timeout).await;
        }
        let gateway = self.gateway_url().ok_or_else(|| {
            HostingError::Unavailable(
                "the Space compute pool is remote but no Gateway URL is configured".to_owned(),
            )
        })?;
        let target = Self::internal_target(gateway, &path, None)?;
        // A cross-pool unfreeze traverses both Gateways; the shorter generic
        // Gateway control budget must not cut the Space's own wait in half.
        let timeout = self.unfreeze_timeout.max(self.gateway_control_timeout);
        self.post_unfreeze(id, &target, timeout).await
    }

    async fn post_unfreeze(
        &self,
        id: Id,
        target: &InternalTarget,
        timeout: Duration,
    ) -> Result<(), HostingError> {
        let _ = id;
        #[cfg(any(test, feature = "test-support"))]
        let held_timeout = self.take_unfreeze_timeout(id);
        #[cfg(any(test, feature = "test-support"))]
        let request_timeout = if held_timeout.is_some() {
            Duration::from_secs(60)
        } else {
            timeout
        };
        #[cfg(not(any(test, feature = "test-support")))]
        let request_timeout = timeout;
        let request = self.signed_internal_post(target, request_timeout)?.send();
        #[cfg(any(test, feature = "test-support"))]
        let response = match held_timeout {
            Some(trigger) => tokio::select! {
                response = request => response,
                _ = trigger.notified() => {
                    return Err(HostingError::Unavailable(
                        "the Space unfreeze timed out".to_owned(),
                    ));
                }
            },
            None => request.await,
        };
        #[cfg(not(any(test, feature = "test-support")))]
        let response = request.await;
        let response = response.map_err(|error| {
            HostingError::Message(format!("the Space unfreeze failed: {error}"))
        })?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(HostingError::Unavailable(format!(
                "the Space unfreeze returned {}",
                response.status()
            )))
        }
    }

    /// Broadcasts one committed Session revocation to its Account's Spaces.
    pub(crate) async fn notify_revoked_sessions(
        &self,
        space_ids: &[Id],
        revoked: &SessionRevocation,
        stop_work: bool,
    ) -> Result<(), HostingError> {
        let mut space_ids = space_ids.to_vec();
        space_ids.sort_unstable();
        space_ids.dedup();
        let account_spaces: HashSet<Id> = space_ids.iter().copied().collect();
        let mut failure = None;
        for space_id in space_ids {
            for session_id in &revoked.sessions {
                if let Err(error) = self
                    .deliver_control(ControlRequest::SessionRevoke {
                        space_id,
                        account_id: revoked.account_id,
                        session_id: *session_id,
                        stop_work,
                    })
                    .await
                {
                    failure.get_or_insert(error);
                }
            }
        }
        for (space_id, session_id) in &revoked.credentials {
            if account_spaces.contains(space_id) {
                continue;
            }
            if let Err(error) = self
                .deliver_control(ControlRequest::SessionRevoke {
                    space_id: *space_id,
                    account_id: revoked.account_id,
                    session_id: *session_id,
                    stop_work: false,
                })
                .await
            {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), |error| Err(Self::notification_pending(error)))
    }

    pub(super) fn notification_pending(error: HostingError) -> HostingError {
        tracing::warn!(
            target: "neha::hosting",
            event = "hosting.session_revocation.notification_pending",
            error = %error,
            "the Session change committed; Space notification will be retried"
        );
        HostingError::NotificationPending
    }
}
