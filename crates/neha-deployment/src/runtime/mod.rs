//! Deployment runtime: live Space lifecycle, startup/shutdown, directory
//! reconciliation, routing, and Control Plane adapters.

mod authority;
pub(crate) mod cluster;
pub(crate) mod control;
mod delegated_models;
mod deployment_flags;
mod deployment_plugins;
mod direct;
mod directory;
mod directory_sync;
pub use direct::DirectOptions;
mod dispatch;
mod lifecycle;
mod membership;
mod placement;
mod push_relay;
mod space_import;
mod space_routes;
mod spaces;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use neha::cluster::GATEWAY_SIGNATURE_HEADER;
use neha::id::Id;
use neha::time::Timestamp;
use neha_blob::blobs::Blobs;
#[cfg(any(test, all(feature = "postgres", feature = "test-support")))]
use neha_net::proxy::ProxyConfig;
#[cfg(any(test, all(feature = "postgres", feature = "test-support")))]
use neha_space::config::DeploymentPolicy;
use neha_space::config::{AddressMode, Storage};
#[allow(unused_imports)]
pub(in crate::runtime) use neha_space::identity::SessionClient;
use neha_space::server::ServerError;
use neha_space::server::SpaceServer;
use neha_space::transport::SharedTransport;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use neha_host::auth::state as auth_state;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use neha_host::control_plane::directory::{
    has_directory_sync_failure, take_directory_sync_failure,
};
pub(in crate::runtime) use neha_host::control_plane::{
    ControlPlane, ControlPlaneInit, address, key, mail, routes, seam, security, security::HostLogin,
};
pub(in crate::runtime) use neha_host::store::{self, *};
pub(in crate::runtime) use neha_host::types::*;
pub(in crate::runtime) use placement::SpacePlacement;
#[cfg(test)]
pub(crate) use spaces::fail_next_database_purge_for_test;

#[cfg(any(test, feature = "test-support"))]
use neha_record::pause::{PauseGuard, PauseMap};

pub(crate) type SpaceRuntime = neha_space::HostedSpace;

#[derive(Default)]
pub(super) struct DirectoryDriftState {
    pub(super) next_cursor: Option<Id>,
    pub(super) last_cluster_run: Option<std::time::Instant>,
}

/// A running multi-Space deployment.
pub struct RunningHosting {
    /// The address the listener bound.
    pub addr: SocketAddr,
    pub(crate) hosting: Arc<DeploymentRuntime>,
    direct: Option<Arc<direct::DirectRuntime>>,
    task: Option<JoinHandle<()>>,
    maintenance: Option<JoinHandle<()>>,
    channel_stop: tokio::sync::watch::Sender<bool>,
    /// The listener's graceful-shutdown signal, owned by the runtime.
    shutdown: tokio::sync::watch::Sender<bool>,
    channel_task: Option<JoinHandle<()>>,
    /// The one-time setup URL, before the first Account exists.
    setup_url: Option<String>,
    cluster_task: Option<JoinHandle<()>>,
    /// The Push Relay maintenance and PostgreSQL listener task.
    push_relay_task: Option<JoinHandle<()>>,
}

/// One Deployment's live Space runtime state.
///
/// The runtime owns the Spaces it opens, their lifecycle and coordination
/// locks, and the adapters that point into the Control Plane. The Control
/// Plane owns every Account and directory fact; the runtime asks it through
/// `self.cp` and never writes its tables directly.
pub struct DeploymentRuntime {
    /// The Control Plane this runtime serves.
    pub(crate) cp: Arc<ControlPlane>,
    /// The deployment-wide feature flag ruleset loaded from `[features]` TOML
    /// and environment variables at startup.
    pub(crate) feature_flags: Arc<neha::flags::FlagRuleSet>,
    /// Whether Neha Desktop manages this Local Space and enabled its
    /// passwordless Owner setup, session restore, and browser handoff routes
    /// (`NEHA_DESKTOP_LOCAL_AUTH=1`).
    pub(crate) desktop_local_auth: std::sync::atomic::AtomicBool,
    /// The name a new Local Space defaults to when setup names none. Filled
    /// from the computer the deployment runs on; Hosted deployments keep it
    /// `None` and never use it.
    pub(crate) default_local_space_name: Option<String>,
    /// The custom Push Relay base URL a Local Space advertises in
    /// `GET /api/push`, when `NEHA_PUSH_RELAY_URL` configured one.
    pub(crate) local_push_relay_url: Option<String>,
    /// Where Spaces execute and which request planes this process serves.
    pub(crate) placement: SpacePlacement,
    /// Set when a critical background task exits unexpectedly or a fenced
    /// unload wedges; `/healthz` then fails so the supervisor restarts the Pod.
    pub(crate) internal_fatal: std::sync::atomic::AtomicBool,
    /// The open Space runtimes by id. Request paths hold the shared read lock;
    /// publication, eviction, and stop take the exclusive write lock.
    pub(crate) spaces: tokio::sync::RwLock<HashMap<Id, Arc<SpaceRuntime>>>,
    /// Per-Space wake activations the cluster task spawned instead of blocking
    /// fencing and maintenance behind a slow cold open.
    pub(crate) background_wakes: tokio::sync::Mutex<HashMap<Id, (String, JoinHandle<()>)>>,
    pub(crate) opening: tokio::sync::Mutex<Opening>,
    pub(crate) shutdowns: tokio::sync::Mutex<HashMap<Id, std::sync::Weak<tokio::sync::Mutex<()>>>>,
    /// Per-Space gates serializing runtime publication against orphan-opening
    /// reclamation without blocking teardown locks.
    pub(crate) publish_gates: PublishGates,
    pub(crate) member_cleanups: MemberCleanupLocks,
    pub(crate) member_cleanup_tasks: std::sync::Mutex<HashSet<Id>>,
    /// Bounded per-Space throttle for the request-time pending Member cleanup
    /// check, so every request does not read the Record for it.
    pub(in crate::runtime) member_cleanup_checks: std::sync::Mutex<membership::MemberCleanupChecks>,
    /// Spaces whose portable archive import is currently executing in this process.
    pub(crate) in_flight_imports: std::sync::Mutex<HashSet<Id>>,
    pub(crate) restores: RestoreLocks,
    pub(crate) control_retries:
        tokio::sync::Mutex<std::collections::VecDeque<control::PendingControl>>,
    pub(crate) directory_syncs: SpaceLocks,
    pub(crate) transfer_locks: SpaceLocks,
    pub(crate) pending_directory_syncs: std::sync::Mutex<BTreeSet<Id>>,
    pub(crate) directory_drift: std::sync::Mutex<DirectoryDriftState>,
    pub(crate) invitation_refreshes: std::sync::Mutex<HashSet<Id>>,
    pub(crate) default_space_lock: tokio::sync::Mutex<()>,
    pub(crate) shared_transport: Arc<SharedTransport>,
    pub(crate) workers: neha_space::config::WorkerPlan,
    pub(crate) kek: Option<Arc<dyn neha_crypto::kek::KekProvider>>,
    pub(crate) containerized: bool,
    pub(crate) database_plan: neha_space::DatabasePlan,
    pub(crate) unfreeze_timeout: Duration,
    /// The overall wait for a cold Cluster Owner to provision a Member (in ms).
    member_provision_wait_ms: std::sync::atomic::AtomicU64,
    /// The pause between retried Cluster Member provisioning attempts.
    pub(crate) member_provision_retry: Duration,
    /// The interval between wakes of a still-cold Owner while entry waits.
    pub(crate) member_provision_rewake: Duration,
    /// The interval between Cluster maintenance rounds.
    pub(crate) cluster_round_interval: Duration,
    /// This process's compute pool (`NEHA_COMPUTE_POOL`).
    pub(crate) compute_pool: String,
    /// The compute pools new Spaces may be assigned to (`NEHA_COMPUTE_POOLS`).
    pub(crate) compute_pools: Vec<String>,
    /// The compute pools this cluster's Pod IPs can reach directly
    /// (`NEHA_LOCAL_COMPUTE_POOLS`).
    pub(crate) local_compute_pools: Vec<String>,
    /// How long one control request through the Gateway may take.
    pub(crate) gateway_control_timeout: Duration,
    /// How long one control-retry round may spend before leaving the rest queued.
    pub(crate) control_retry_round_budget: Duration,
    pub(crate) passivation_idle: Duration,
    pub(crate) gateway_url: std::sync::OnceLock<String>,
    /// Cached root-domain (Host) router.
    ///
    /// Its handlers hold only a `Weak` to this runtime (plus the Control
    /// Plane), so the cache is not a self-cycle: the runtime drops normally
    /// and tests keep unique access without clearing it. Handlers read live
    /// runtime and Control Plane state instead of snapshots taken while
    /// building routes.
    pub(crate) host_router: std::sync::RwLock<Option<Router>>,
    /// Per-deployment channel manager and endpoint configuration.
    pub(crate) channel_config: crate::channel::ChannelRuntimeConfig,
    /// The clock opened Spaces read for expiry, presence, token lifetimes,
    /// compute metering, and background backoff.
    pub(crate) clock: Arc<dyn neha::clock::Clock>,
    /// Test-only pauses and holds scoped to this runtime.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) barriers: Arc<DeploymentTestBarriers>,
    /// Opens local SQLite Host and Space databases with fast test durability.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fast_sqlite_for_test: bool,
}

/// The historical name of the Deployment runtime.
pub type Hosting = DeploymentRuntime;

/// The bounded waits and cadences one runtime uses for lifecycle and Cluster
/// coordination.
#[derive(Clone, Copy)]
struct RuntimeTimers {
    /// How long a cross-pool unfreeze waits for the Space Pod to activate.
    unfreeze_timeout: Duration,
    /// The overall wait for a cold Cluster Owner to provision a Member.
    member_provision_wait: Duration,
    /// The pause between retried Cluster Member provisioning attempts.
    member_provision_retry: Duration,
    /// The interval between wakes of a still-cold Owner while entry waits.
    member_provision_rewake: Duration,
    /// The interval between Cluster maintenance rounds.
    cluster_round_interval: Duration,
    /// Argon2id cost parameters for Control Plane password hashing.
    password_hash_params: neha_host::password::PasswordHashParams,
    /// Opens local SQLite Host and Space databases with fast test durability.
    #[cfg(any(test, feature = "test-support"))]
    fast_sqlite_for_test: bool,
}

impl RuntimeTimers {
    /// Production budgets: bounded below the Gateway's thirty-second response
    /// timeout while leaving a cold Owner room to open.
    const PRODUCTION: Self = Self {
        unfreeze_timeout: Duration::from_secs(10),
        member_provision_wait: Duration::from_secs(10),
        member_provision_retry: Duration::from_millis(200),
        member_provision_rewake: Duration::from_secs(1),
        cluster_round_interval: Duration::from_secs(1),
        password_hash_params: neha_host::password::PasswordHashParams::PRODUCTION,
        #[cfg(any(test, feature = "test-support"))]
        fast_sqlite_for_test: false,
    };

    /// Short budgets for integration fixtures so no test waits out a
    /// production timer.
    #[cfg(any(test, all(feature = "postgres", feature = "test-support")))]
    const FOR_TEST: Self = Self {
        // 300 ms and the old 2 s budget both flaked under 8-way hosted CI
        // PostgreSQL load while a Space Pod was activating; keep a bounded
        // budget that is short of the 10 s production timeout but ample for a
        // loaded runner.
        unfreeze_timeout: Duration::from_secs(5),
        // 1 s still timed out in hosted CI and eight-way local runs when
        // `cluster_cold_invitation_entry_waits_out_a_slow_owner_open` opened
        // the Owner Pod under load; keep a bounded budget below production.
        member_provision_wait: Duration::from_secs(5),
        member_provision_retry: Duration::from_millis(25),
        member_provision_rewake: Duration::from_millis(50),
        cluster_round_interval: Duration::from_millis(25),
        password_hash_params: neha_host::password::PasswordHashParams::FAST_FOR_TEST,
        #[cfg(any(test, feature = "test-support"))]
        fast_sqlite_for_test: true,
    };
}

/// Runs `f` with unique access to a test Deployment's runtime fields.
///
/// The installed SpaceControl seam holds a `Weak` to the runtime, and
/// `Arc::get_mut` refuses to hand out a mutable reference while any weak
/// reference exists. Detach the seam for the closure and reinstall it after.
#[cfg(test)]
pub(crate) fn with_runtime_mut<R>(
    hosting: &mut Arc<DeploymentRuntime>,
    f: impl FnOnce(&mut DeploymentRuntime) -> R,
) -> R {
    // The cached router holds a `Weak` to this runtime, which blocks
    // `Arc::get_mut`; drop the cache to take unique access.
    hosting
        .host_router
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    let had_seam = hosting
        .cp
        .space_control
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
        .is_some();
    let result = f(Arc::get_mut(hosting).expect("the test Deployment is not shared yet"));
    if had_seam {
        hosting.install_space_control();
    }
    result
}

/// Runs `f` with unique access to a test Deployment's Control Plane fields.
#[cfg(test)]
pub(crate) fn with_control_plane_mut<R>(
    hosting: &mut Arc<DeploymentRuntime>,
    f: impl FnOnce(&mut ControlPlane) -> R,
) -> R {
    // The cached router holds a `Weak` to this runtime, which blocks
    // `Arc::get_mut`; drop the cache to take unique access.
    hosting
        .host_router
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    let had_seam = hosting
        .cp
        .space_control
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
        .is_some();
    let runtime = Arc::get_mut(hosting).expect("the test Deployment is not shared yet");
    let cp = Arc::get_mut(&mut runtime.cp).expect("the test Control Plane is not shared yet");
    let result = f(cp);
    if had_seam {
        hosting.install_space_control();
    }
    result
}

pub(crate) use lifecycle::{OpenFailure, OpeningCell};
type Opening = HashMap<Id, OpeningCell>;

/// The deployment's hosting state.
type MemberCleanupLock = Arc<tokio::sync::Mutex<()>>;
type MemberCleanupLocks =
    tokio::sync::Mutex<HashMap<(Id, Id), std::sync::Weak<tokio::sync::Mutex<()>>>>;
type RestoreLocks = tokio::sync::Mutex<HashMap<Id, std::sync::Weak<tokio::sync::Mutex<()>>>>;
type SpaceLocks = tokio::sync::Mutex<HashMap<Id, std::sync::Weak<tokio::sync::Mutex<()>>>>;
/// Per-Space publication gates. A shared read guard spans one runtime open,
/// so concurrent opens of a cold Space share its `OnceCell`; reclamation takes
/// a non-blocking write guard and skips whenever any open is still in flight.
type PublishGates = tokio::sync::Mutex<HashMap<Id, std::sync::Weak<tokio::sync::RwLock<()>>>>;

/// Test-only pauses and holds attached to one Deployment runtime.
///
/// Each entry is consumed by an operation on this same runtime, so tests in
/// one process never capture another deployment's operation.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub(crate) struct DeploymentTestBarriers {
    open: PauseMap<Id>,
    cold_provision: PauseMap<Id>,
    unfreeze_cleanup: PauseMap<Id>,
    unfreeze_done: std::sync::Mutex<HashMap<Id, Arc<tokio::sync::Notify>>>,
    unfreeze_timeouts: std::sync::Mutex<HashMap<Id, Arc<tokio::sync::Notify>>>,
    member_provision: PauseMap<Id>,
    default_reservation: PauseMap<()>,
    #[cfg(test)]
    open_recovery: PauseMap<Id>,
    #[cfg(test)]
    opening_admission: PauseMap<Id>,
    #[cfg(test)]
    open_publish: PauseMap<Id>,
    #[cfg(test)]
    reclaim_orphan: PauseMap<Id>,
    #[cfg(test)]
    after_open_init: PauseMap<Id>,
}

/// Holds the Host's next unfreeze timeout for one Space until the test fires it.
///
/// Dropping the hold removes an unfired installation, so a test that fails
/// before its unfreeze request cannot leave the timeout installed for the same
/// Space later.
#[cfg(feature = "test-support")]
pub struct UnfreezeTimeoutHold {
    id: Id,
    trigger: Arc<tokio::sync::Notify>,
    barriers: Arc<DeploymentTestBarriers>,
}

#[cfg(feature = "test-support")]
impl UnfreezeTimeoutHold {
    /// Fires the held timeout so the Host compensates as it does on expiry.
    pub fn expire(&self) {
        self.trigger.notify_one();
    }
}

#[cfg(feature = "test-support")]
impl Drop for UnfreezeTimeoutHold {
    fn drop(&mut self) {
        if let Ok(mut holds) = self.barriers.unfreeze_timeouts.lock()
            && holds
                .get(&self.id)
                .is_some_and(|trigger| Arc::ptr_eq(trigger, &self.trigger))
        {
            holds.remove(&self.id);
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) struct UnfreezeDoneGuard(Option<Arc<tokio::sync::Notify>>);

#[cfg(any(test, feature = "test-support"))]
impl Drop for UnfreezeDoneGuard {
    fn drop(&mut self) {
        if let Some(done) = self.0.take() {
            done.notify_one();
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl DeploymentRuntime {
    /// Pauses this runtime's next open for one Space before it activates.
    pub(crate) fn pause_open_for_test(&self, id: Id) -> PauseGuard<Id> {
        self.barriers.open.arm(id)
    }

    /// Pauses the next open for one Space at its queue-wake boundary.
    #[cfg(test)]
    pub(crate) fn pause_before_publish_for_test(&self, id: Id) -> PauseGuard<Id> {
        self.barriers.open_publish.arm(id)
    }

    /// Pauses the next open for one Space before recovery starts.
    #[cfg(test)]
    pub(crate) fn pause_before_recovery_for_test(&self, id: Id) -> PauseGuard<Id> {
        self.barriers.open_recovery.arm(id)
    }

    /// Pauses the next admitted open for one Space before it registers in
    /// `opening`.
    #[cfg(test)]
    pub(crate) fn pause_opening_admission_for_test(&self, id: Id) -> PauseGuard<Id> {
        self.barriers.opening_admission.arm(id)
    }

    /// Pauses the next orphan-opening reclamation for one candidate Space.
    #[cfg(test)]
    pub(crate) fn pause_reclaim_orphan_for_test(&self, id: Id) -> PauseGuard<Id> {
        self.barriers.reclaim_orphan.arm(id)
    }

    /// Pauses the next open for one Space after its opening cell initialized.
    #[cfg(test)]
    pub(crate) fn pause_after_open_init_for_test(&self, id: Id) -> PauseGuard<Id> {
        self.barriers.after_open_init.arm(id)
    }

    /// Pauses cold bootstrap after its Record is provisioned and before the
    /// Host row is activated.
    #[cfg(all(test, feature = "postgres"))]
    pub(crate) fn pause_cold_provision_for_test(&self, id: Id) -> PauseGuard<Id> {
        self.barriers.cold_provision.arm(id)
    }

    /// Pauses this runtime's next default-Space reservation after its row
    /// commits.
    #[cfg(test)]
    pub(crate) fn pause_default_reservation_for_test(&self) -> PauseGuard<()> {
        self.barriers.default_reservation.arm(())
    }

    /// Pauses this runtime's next offline directory reconciliation for one
    /// Space.
    #[cfg(test)]
    pub(crate) fn pause_offline_directory_for_test(&self, id: Id) -> PauseGuard<Id> {
        self.cp.pause_offline_directory_for_test(id)
    }

    /// Pauses this runtime's next MemberProvision control after the request is
    /// decoded and before the Owner rechecks its lease.
    #[cfg(feature = "test-support")]
    pub(crate) fn pause_member_provision_for_test(&self, id: Id) -> PauseGuard<Id> {
        self.barriers.member_provision.arm(id)
    }

    /// Pauses the next synchronous unfreeze cleanup for one Space.
    #[cfg(feature = "test-support")]
    pub(crate) fn pause_unfreeze_cleanup_for_test(&self, id: Id) -> PauseGuard<Id> {
        self.barriers.unfreeze_cleanup.arm(id)
    }

    /// Returns a notification fired when one unfreeze handler leaves.
    #[cfg(feature = "test-support")]
    pub(crate) fn unfreeze_done_for_test(&self, id: Id) -> Arc<tokio::sync::Notify> {
        let done = Arc::new(tokio::sync::Notify::new());
        self.barriers
            .unfreeze_done
            .lock()
            .expect("unfreeze completion lock")
            .insert(id, Arc::clone(&done));
        done
    }

    /// Holds the Host's next unfreeze request for `id` open until the test
    /// fires the timeout.
    #[cfg(feature = "test-support")]
    pub(crate) fn hold_unfreeze_timeout_for_test(&self, id: Id) -> UnfreezeTimeoutHold {
        let trigger = Arc::new(tokio::sync::Notify::new());
        self.barriers
            .unfreeze_timeouts
            .lock()
            .expect("unfreeze timeout hold lock")
            .insert(id, Arc::clone(&trigger));
        UnfreezeTimeoutHold {
            id,
            trigger,
            barriers: Arc::clone(&self.barriers),
        }
    }

    /// Pauses the next open for one Space before it activates.
    async fn pause_open(&self, id: Id) {
        self.barriers.open.hit(&id).await;
    }

    /// Pauses cold bootstrap after its Record is provisioned.
    async fn pause_cold_provision(&self, id: Id) {
        self.barriers.cold_provision.hit(&id).await;
    }

    /// Pauses the next synchronous unfreeze cleanup.
    async fn pause_unfreeze_cleanup(&self, id: Id) {
        self.barriers.unfreeze_cleanup.hit(&id).await;
    }

    /// Pauses the next MemberProvision control before the Owner rechecks its
    /// lease.
    async fn pause_member_provision(&self, id: Id) {
        self.barriers.member_provision.hit(&id).await;
    }

    /// Pauses the next default-Space reservation after its row commits, bounded
    /// so a forgotten release fails the setup instead of wedging it.
    pub(super) async fn pause_default_reservation(&self) {
        tokio::time::timeout(
            Duration::from_secs(10),
            self.barriers.default_reservation.hit(&()),
        )
        .await
        .expect("the default-Space reservation pause was not released");
    }

    /// Pauses the next open for one Space before recovery starts.
    #[cfg(test)]
    async fn pause_before_recovery(&self, id: Id) {
        self.barriers.open_recovery.hit(&id).await;
    }

    /// Pauses the next admitted open for one Space before its registration.
    #[cfg(test)]
    async fn pause_opening_admission(&self, id: Id) {
        self.barriers.opening_admission.hit(&id).await;
    }

    /// Pauses the next open for one Space at its publish boundary.
    #[cfg(test)]
    async fn pause_before_publish(&self, id: Id) {
        self.barriers.open_publish.hit(&id).await;
    }

    /// Pauses the next orphan-opening reclamation before it claims one gate.
    #[cfg(test)]
    async fn pause_reclaim_orphan_before_lock(&self, id: Id) {
        self.barriers.reclaim_orphan.hit(&id).await;
    }

    /// Pauses the next open for one Space after its opening cell initialized.
    #[cfg(test)]
    async fn pause_after_open_init(&self, id: Id) {
        self.barriers.after_open_init.hit(&id).await;
    }

    /// Takes the completion notification installed for one Space, if any.
    pub(crate) fn take_unfreeze_done(&self, id: Id) -> Option<Arc<tokio::sync::Notify>> {
        self.barriers
            .unfreeze_done
            .lock()
            .ok()
            .and_then(|mut completions| completions.remove(&id))
    }

    /// Takes the held unfreeze timeout installed for one Space, if any.
    pub(crate) fn take_unfreeze_timeout(&self, id: Id) -> Option<Arc<tokio::sync::Notify>> {
        self.barriers
            .unfreeze_timeouts
            .lock()
            .ok()
            .and_then(|mut holds| holds.remove(&id))
    }
}

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support {
    use neha::id::Id;

    #[cfg(feature = "test-support")]
    pub use crate::channel::ChannelRuntimeConfig;

    /// Updates one running deployment's channel reconciliation cadence in tests.
    #[cfg(feature = "test-support")]
    pub fn set_channel_reconcile_interval_for_test(
        running: &super::RunningHosting,
        interval: std::time::Duration,
    ) {
        running
            .hosting
            .channel_config
            .set_reconcile_interval(interval);
    }

    /// Returns the PostgreSQL Pod id of one running Cluster deployment.
    #[cfg(all(feature = "postgres", feature = "test-support"))]
    pub fn pod_id_for_test(running: &super::RunningHosting) -> Option<String> {
        running
            .hosting
            .placement
            .cluster_node()
            .map(|node| node.pod_id().to_string())
    }

    /// Marks one running Cluster deployment's Pod draining in PostgreSQL.
    ///
    /// The marked node stops competing in the channel poller election while a
    /// Space it already serves keeps answering requests.
    #[cfg(all(feature = "postgres", feature = "test-support"))]
    pub async fn drain_pod_for_test(running: &super::RunningHosting) -> Result<(), String> {
        let node = running
            .hosting
            .placement
            .cluster_node()
            .ok_or_else(|| "the deployment is not a Cluster Space Pod".to_owned())?;
        node.drain().await.map_err(|error| error.to_string())
    }

    /// Self-fences one running Cluster deployment's Pod.
    #[cfg(all(feature = "postgres", feature = "test-support"))]
    pub fn fence_pod_for_test(running: &super::RunningHosting) {
        if let Some(node) = running.hosting.placement.cluster_node() {
            node.expire_watchdog_for_test();
        }
    }

    /// Fails the next directory reconciliation for one Space.
    pub fn fail_next_directory_sync_for_test(space_id: Id) {
        neha_host::control_plane::directory::fail_next_directory_sync_for_test(space_id);
    }

    /// Seals a test Authenticator seed with the production Host-key format.
    #[cfg(any(feature = "test-support", all(test, feature = "postgres")))]
    pub fn seal_authenticator_seed(key: &[u8; 32], account: Id, seed: &[u8]) -> Vec<u8> {
        neha_crypto::crypto::seal(
            key,
            seed,
            &neha_host::control_plane::security::authenticator_aad(account),
        )
        .expect("a test Authenticator seed seals")
    }
}

/// How a stopping deployment releases the Spaces it still holds.
#[derive(Clone, Copy, Debug)]
pub struct DrainPolicy {
    /// The longest one Space waits for its active Runs to reach a safe point.
    /// `None` stops without waiting.
    budget: Option<Duration>,
    /// Whether another Pod serves the Space after this one stops. A Cluster
    /// handoff has a successor Owner; a Standalone stop does not.
    handoff: bool,
}

impl DrainPolicy {
    /// Hosted deployments wait one Model attempt for active work to settle.
    ///
    /// Neha does not stream replies, so a safe point is one finished attempt
    /// or Action, and no complete Step can be bounded by anything shorter.
    /// `handoff` marks a Cluster deployment whose successor Owner claims the
    /// Space; without one, Hosted Workers must stop in this process.
    pub fn graceful(handoff: bool) -> Self {
        Self {
            budget: Some(neha_model_client::MODEL_ATTEMPT_TIMEOUT),
            handoff,
        }
    }

    /// A Local desktop waits briefly for active work to reach a safe point.
    ///
    /// A Local Space stops or updates in place, so it gives in-flight work a
    /// short drain window before exiting. A second Ctrl-C still stops at once.
    pub fn local_graceful() -> Self {
        Self {
            budget: Some(LOCAL_DRAIN_BUDGET),
            handoff: false,
        }
    }

    /// Returns how one Space unloads, when the deployment waits for a safe
    /// point.
    fn drain(&self) -> Option<SpaceDrain> {
        self.budget.map(|budget| {
            if self.handoff {
                SpaceDrain::handoff(budget)
            } else {
                SpaceDrain::restart(budget)
            }
        })
    }
}

/// How a stopping Pod unloads one Space.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SpaceDrain {
    /// The safe-point wait for active Runs.
    budget: Duration,
    /// Whether a successor Owner serves the Space after this Pod stops.
    handoff: bool,
}

impl SpaceDrain {
    /// A Cluster handoff: a successor Owner claims the Space.
    pub(crate) fn handoff(budget: Duration) -> Self {
        Self {
            budget,
            handoff: true,
        }
    }

    /// A Standalone stop with no successor: Hosted Workers stop here.
    pub(crate) fn restart(budget: Duration) -> Self {
        Self {
            budget,
            handoff: false,
        }
    }
}

/// How many Spaces one stopping Pod releases at the same time.
const DRAIN_CONCURRENCY: usize = 16;

/// How long a stopping Local Space waits for active Runs to reach a safe point.
const LOCAL_DRAIN_BUDGET: Duration = Duration::from_secs(20);

/// How long a stopping listener may take to finish short in-flight HTTP.
const LISTENER_GRACE: Duration = Duration::from_secs(5);

/// How long a draining Space waits for accepted WebSocket handlers to finish
/// flushing their `1012` close frame before the runtime drops.
pub(in crate::runtime) const SOCKET_CLOSE_GRACE: Duration = Duration::from_secs(3);

/// How long shutdown waits for outbound handoff wake requests to finish.
/// Each wake request carries a 2-second HTTP timeout, so this caps the batch.
const HANDOFF_WAKE_GRACE: Duration = Duration::from_secs(3);

/// How long shutdown waits for the channel manager to stop active pollers and
/// drop its offline SQLite handles before aborting it.
const CHANNEL_TASK_GRACE: Duration = Duration::from_secs(4);

/// How long one control request relayed through the Gateway may take.
///
/// A cross-cluster control request traverses the Edge Gateway and the target
/// pool's Gateway before it reaches the Owner Pod, so it gets more time than a
/// direct same-cluster request.
pub(in crate::runtime) const GATEWAY_CONTROL_TIMEOUT: Duration = Duration::from_secs(5);

/// How long one same-cluster control request through the local Gateway may
/// take. The shorter budget keeps the cold-Space wake retry loop responsive.
const LOCAL_GATEWAY_CONTROL_TIMEOUT: Duration = Duration::from_secs(2);

/// Reports an unexpected exit of a critical background task as an internal
/// fatal failure. Normal shutdown disarms it by marking the deployment as
/// shutting down before aborting the task.
struct BackgroundTaskGuard(std::sync::Weak<DeploymentRuntime>);

impl Drop for BackgroundTaskGuard {
    fn drop(&mut self) {
        if let Some(hosting) = self.0.upgrade()
            && !hosting.cp.is_shutting_down()
        {
            hosting.mark_internal_fatal("hosting.background_task_exited");
        }
    }
}

/// Bounds one step of a background loop so a silent database failure cannot
/// wedge the singleton task forever.
pub(crate) async fn background_step<T>(
    step: &'static str,
    future: impl std::future::Future<Output = Result<T, HostingError>>,
) -> Result<T, HostingError> {
    match tokio::time::timeout(BACKGROUND_STEP_TIMEOUT, future).await {
        Ok(result) => result,
        Err(_) => {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.background_step_timeout",
                step,
                "a background step did not finish within its budget"
            );
            Err(HostingError::Message(format!(
                "the background step {step} timed out"
            )))
        }
    }
}

/// Records the last steps of a handoff per Space so tests can assert their order.
#[cfg(test)]
static DRAIN_STEPS: std::sync::Mutex<Option<HashMap<Id, Vec<&'static str>>>> =
    std::sync::Mutex::new(None);

/// Records the pre-work steps of one Space open for drain-race tests.
#[cfg(test)]
static OPEN_STEPS: std::sync::Mutex<Option<HashMap<Id, Vec<&'static str>>>> =
    std::sync::Mutex::new(None);

/// Records one handoff step for `id`.
#[cfg(test)]
pub(crate) fn record_drain_step(id: Id, step: &'static str) {
    DRAIN_STEPS
        .lock()
        .expect("the drain step trace")
        .get_or_insert_with(HashMap::new)
        .entry(id)
        .or_default()
        .push(step);
}

/// Returns the handoff steps recorded for one Space, in order, and clears them.
#[cfg(test)]
pub(crate) fn drain_steps_for_test(id: Id) -> Vec<&'static str> {
    DRAIN_STEPS
        .lock()
        .expect("the drain step trace")
        .as_mut()
        .and_then(|steps| steps.remove(&id))
        .unwrap_or_default()
}

/// Records one pre-work open step for `id`.
#[cfg(test)]
pub(crate) fn record_open_step(id: Id, step: &'static str) {
    OPEN_STEPS
        .lock()
        .expect("the open step trace")
        .get_or_insert_with(HashMap::new)
        .entry(id)
        .or_default()
        .push(step);
}

/// Returns the pre-work open steps recorded for one Space, in order.
#[cfg(test)]
pub(crate) fn open_steps_for_test(id: Id) -> Vec<&'static str> {
    OPEN_STEPS
        .lock()
        .expect("the open step trace")
        .as_mut()
        .and_then(|steps| steps.remove(&id))
        .unwrap_or_default()
}

/// Returns the `host[:port]` authority of one public origin.
pub(crate) fn public_authority(value: &str) -> Option<String> {
    let url = reqwest::Url::parse(value).ok()?;
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// One signed internal request target built from a Pod or Gateway base URL.
pub(crate) struct InternalTarget {
    /// The full request URL: the Gateway origin plus `/internal/spaces/...`.
    pub(crate) url: reqwest::Url,
    /// The `Host` header the signature covers.
    pub(crate) host: String,
    /// The request target (`path[?query]`) the signature covers.
    pub(crate) uri: axum::http::Uri,
}

impl DeploymentRuntime {
    /// Returns whether the Desktop-managed Local-only routes are enabled.
    #[must_use]
    pub(crate) fn desktop_local_auth(&self) -> bool {
        self.desktop_local_auth
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Enables or disables the Desktop-managed Local-only routes for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_desktop_local_auth_for_test(&self, enabled: bool) {
        self.desktop_local_auth
            .store(enabled, std::sync::atomic::Ordering::SeqCst);
    }

    /// Returns the cold-Owner Member provisioning wait budget.
    pub(crate) fn member_provision_wait(&self) -> Duration {
        Duration::from_millis(
            self.member_provision_wait_ms
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    /// Builds one internal request target beneath `base` for `path` and `query`.
    ///
    /// `base` must be an `http://` or `https://` origin (an empty path or `/`)
    /// naming a Pod or the Gateway. Internal control routes start at
    /// `/internal`, so a path prefix is refused rather than silently dropped:
    /// the returned `Host` header and signed target then describe exactly the
    /// request the Gateway verifies and routes.
    pub(super) fn internal_target(
        base: &str,
        path: &str,
        query: Option<&str>,
    ) -> Result<InternalTarget, HostingError> {
        let mut url = reqwest::Url::parse(base)
            .map_err(|error| HostingError::Message(format!("the internal base URL: {error}")))?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return Err(HostingError::Message(
                "the internal base URL must be an http or https URL with a host".to_owned(),
            ));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(HostingError::Message(
                "the internal base URL must not carry credentials".to_owned(),
            ));
        }
        if !url.path().is_empty() && url.path() != "/" {
            return Err(HostingError::Message(
                "use the gateway origin; internal control routes start at /internal".to_owned(),
            ));
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(HostingError::Message(
                "the internal base URL must be one http or https origin".to_owned(),
            ));
        }
        url.set_path(path);
        url.set_query(query);
        let host = match (url.host_str(), url.port()) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_owned(),
            (None, _) => {
                return Err(HostingError::Message(
                    "the internal base URL has no host".to_owned(),
                ));
            }
        };
        let target = match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_owned(),
        };
        let uri = target.parse::<axum::http::Uri>().map_err(|error| {
            HostingError::Message(format!("the internal control path: {error}"))
        })?;
        Ok(InternalTarget { url, host, uri })
    }

    /// Starts one signed internal POST to `target` with `timeout`.
    pub(super) fn signed_internal_post(
        &self,
        target: &InternalTarget,
        timeout: Duration,
    ) -> Result<reqwest::RequestBuilder, HostingError> {
        let signature = self
            .cp
            .proxy
            .sign_internal(&axum::http::Method::POST, &target.uri, &target.host)
            .ok_or_else(|| {
                HostingError::Message("the Gateway secret is not configured".to_owned())
            })?;
        Ok(self
            .cp
            .mail_http
            .post(target.url.clone())
            .header("host", target.host.clone())
            .header(GATEWAY_SIGNATURE_HEADER, signature)
            .timeout(timeout))
    }
}

/// Returns the stable loopback hostname a Local deployment derives from its
/// canonical home path.
#[must_use]
pub fn local_domain(root: &Path) -> String {
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    neha_space::server::local_browser_host(&root)
}

/// Validates the external HTTPS origin a Local Space additionally serves.
///
/// Only a Local deployment may have one, it must be a canonical HTTPS origin
/// with no path, query, fragment, or credentials, and it must name a public
/// host rather than a loopback or unspecified address.
fn normalize_external_origin(
    external: Option<String>,
    deployment: neha_space::config::DeploymentMode,
    multi_space: bool,
    local_origin: &str,
) -> Result<Option<String>, HostingError> {
    let Some(value) = external else {
        return Ok(None);
    };
    if deployment != neha_space::config::DeploymentMode::Local || multi_space {
        return Err(HostingError::Message(
            "an external origin is available only to a Local single-Space deployment".to_owned(),
        ));
    }
    let origin = neha_space::server::normalize_public_url(Some(value))
        .map_err(|error| HostingError::Message(error.to_string()))?
        .expect("a supplied external origin normalizes to one origin");
    // A Local Space's loopback listener is plain HTTP, so an external HTTPS
    // origin can never literally equal it. What must be refused is a public
    // URL that names the same machine anyway: a proxy pointing at
    // `localhost`/`*.localhost`/a loopback or unspecified address would make
    // the deployment treat its own plaintext loopback traffic as the TLS
    // origin, pin HSTS there, and cut off the local computer ticket.
    let parsed = reqwest::Url::parse(&origin)
        .map_err(|error| HostingError::Message(format!("the external origin: {error}")))?;
    let host = parsed.host_str().unwrap_or_default();
    let local_host = reqwest::Url::parse(local_origin)
        .ok()
        .and_then(|local| local.host_str().map(str::to_owned));
    let same_local_host = local_host
        .as_deref()
        .is_some_and(|local| bare_host(host).eq_ignore_ascii_case(bare_host(local)));
    if local_http_host(host) || unspecified_host(host) || same_local_host {
        return Err(HostingError::Message(
            "the external origin must name a public host, not a loopback or unspecified address \
             or the Local origin's host"
                .to_owned(),
        ));
    }
    Ok(Some(origin))
}

/// Returns a host with its optional trailing DNS dot and IPv6 brackets removed.
pub(crate) fn bare_host(host: &str) -> &str {
    let host = host.strip_suffix('.').unwrap_or(host);
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
}

/// Returns whether an HTTP origin names this loopback listener safely.
fn local_http_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let host = bare_host(&host);
    host == "localhost"
        || host
            .strip_suffix(".localhost")
            .is_some_and(|name| !name.is_empty())
        || host.parse::<std::net::IpAddr>().is_ok_and(loopback_address)
}

/// Returns whether one host names an unspecified address such as `0.0.0.0`.
fn unspecified_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    bare_host(&host)
        .parse::<std::net::IpAddr>()
        .is_ok_and(neha::cluster::is_unspecified_ip)
}

/// Returns whether one address is loopback, including an IPv4-mapped IPv6
/// address such as `::ffff:127.0.0.1` that reaches the same interface.
fn loopback_address(address: std::net::IpAddr) -> bool {
    neha::cluster::canonical_ip(address).is_loopback()
}

/// Returns whether Neha Desktop launched this process with its Local-only
/// authentication routes enabled (`NEHA_DESKTOP_LOCAL_AUTH=1`).
fn desktop_local_auth_from_env() -> bool {
    desktop_local_auth_from_value(std::env::var("NEHA_DESKTOP_LOCAL_AUTH").ok().as_deref())
}

/// Returns whether a `NEHA_DESKTOP_LOCAL_AUTH` value enables the Local-only
/// authentication routes.
fn desktop_local_auth_from_value(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Returns whether a Host authority names the SingleOrigin listener's origin.
pub(crate) fn single_origin_host(host: &str, origin: &reqwest::Url) -> bool {
    let Some((scheme, _)) = origin.as_str().split_once("://") else {
        return false;
    };
    let Some(origin_host) = origin.host_str() else {
        return false;
    };
    let authority = match origin.port() {
        Some(port) => format!("{origin_host}:{port}"),
        None => origin_host.to_owned(),
    };
    neha_space::server::canonical_authority(&authority, scheme)
        .zip(neha_space::server::canonical_authority(host, scheme))
        .is_some_and(|(expected, actual)| expected == actual)
}

/// Refuses the Local-only origin shapes from a Cluster SingleOrigin listener.
pub fn validate_cluster_single_origin_origin(
    deployment: neha_space::config::DeploymentMode,
    multi_space: bool,
    origin: &reqwest::Url,
) -> Result<(), HostingError> {
    if !deployment.is_cluster() || multi_space {
        return Ok(());
    }
    let host = origin.host_str().unwrap_or_default();
    let local = host.eq_ignore_ascii_case("localhost")
        || host.to_ascii_lowercase().ends_with(".localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    if origin.scheme() != "https" || host.is_empty() || local {
        return Err(HostingError::Message(
            "a Cluster SingleOrigin deployment needs a public domain and HTTPS, not a Local origin"
                .to_owned(),
        ));
    }
    Ok(())
}

/// Returns the visitor address a relayed stream may claim.
///
/// A missing or loopback address becomes `0.0.0.0:0`: a tunnel must never be
/// able to act as the local machine or as the loopback origin.
fn relay_visitor(peer: Option<SocketAddr>) -> SocketAddr {
    peer.filter(|address| !loopback_address(address.ip()))
        .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], 0)))
}

impl DeploymentRuntime {
    /// Returns the single Local Space's server, when this process is serving
    /// exactly one Space. Direct pairing is only available to such a Space.
    pub(crate) async fn local_space_server(&self) -> Option<Arc<SpaceServer>> {
        let spaces = self.spaces.read().await;
        if spaces.len() != 1 {
            return None;
        }
        spaces
            .values()
            .next()
            .map(|runtime| Arc::clone(&runtime.server))
    }
}

/// Runs one leased Push Relay maintenance pass and logs a transient failure.
async fn maintain_push_relay(hosting: &DeploymentRuntime) {
    let lease = match background_step("push relay maintenance lock", async {
        hosting
            .cp
            .maintenance()
            .try_push_relay_lock()
            .await
            .map_err(HostingError::from)
    })
    .await
    {
        Ok(Some(lease)) => lease,
        Ok(None) => return,
        Err(error) => {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.push_relay.maintenance_failed",
                error = %error,
                "Push Relay maintenance lock acquisition will be retried"
            );
            return;
        }
    };
    let _lease = lease;
    if let Err(error) = background_step("push relay maintenance", async {
        hosting
            .cp
            .maintenance()
            .maintain_push_relay(neha_host::control_plane::push_relay::relay_now())
            .await
            .map_err(HostingError::from)
    })
    .await
    {
        tracing::warn!(
            target: "neha::hosting",
            event = "hosting.push_relay.maintenance_failed",
            error = %error,
            "Push Relay maintenance will be retried"
        );
    }
}

impl RunningHosting {
    /// Ends the listener's graceful accept loop and wakes Push Relay streams.
    fn stop_listener(&self) {
        let _ = self.shutdown.send_replace(true);
        self.hosting.cp.notify_push_relay_shutdown();
    }

    /// Returns the one-time setup URL for an uninitialized SingleOrigin deployment.
    #[must_use]
    pub fn setup_url(&self) -> Option<&str> {
        self.setup_url.as_deref()
    }

    /// Overrides the Bearer token required by `GET /metrics` on this Host and
    /// on any Space it subsequently opens (tests only).
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_metrics_token_for_test(&self, token: Option<&str>) {
        self.hosting.cp.set_metrics_token_for_test(token);
    }

    /// Returns the File store configuration shared by this deployment's Spaces.
    #[must_use]
    pub fn storage(&self) -> &Storage {
        &self.hosting.cp.storage
    }

    /// Returns the base domain the deployment serves.
    #[must_use]
    pub fn domain(&self) -> &str {
        self.hosting.cp.domain()
    }

    /// Returns the external HTTPS origin this deployment also serves.
    #[must_use]
    pub fn external_origin(&self) -> Option<&str> {
        self.hosting.cp.external_origin()
    }

    /// Returns the router one relay tunnel stream serves.
    ///
    /// Only requests whose `Host` is exactly this deployment's external
    /// origin pass; any other `Host` is refused before the normal dispatcher
    /// sees it. The request's visitor address must not be loopback: a missing
    /// or loopback address becomes `0.0.0.0:0`, so a tunnel can never act as
    /// the local machine.
    #[must_use]
    pub fn external_router(&self) -> Option<Router> {
        let external = self.hosting.cp.external_origin()?.to_owned();
        let router = self.hosting.deployment_router();
        Some(router.layer(axum::middleware::from_fn(
            move |mut request: axum::http::Request<axum::body::Body>,
                  next: axum::middleware::Next| {
                let external = external.clone();
                async move {
                    let host_matches = request
                        .headers()
                        .get(axum::http::header::HOST)
                        .and_then(|value| value.to_str().ok())
                        .is_some_and(|host| {
                            neha_space::server::same_authority(&external, host, "https")
                        });
                    if !host_matches {
                        return axum::response::IntoResponse::into_response(
                            axum::http::StatusCode::FORBIDDEN,
                        );
                    }
                    let visitor = relay_visitor(
                        request
                            .extensions()
                            .get::<axum::extract::ConnectInfo<SocketAddr>>()
                            .map(|info| info.0),
                    );
                    request
                        .extensions_mut()
                        .insert(axum::extract::ConnectInfo(visitor));
                    next.run(request).await
                }
            },
        )))
    }

    /// Starts the self-hosted direct endpoint for a Local single-Space server.
    ///
    /// Returns an unavailable error when the deployment is not Local or serves
    /// several Spaces. The runtime registers its connect-code issuer with the
    /// Control Plane and is stopped by [`Self::shutdown`].
    pub async fn start_direct(
        &mut self,
        options: direct::DirectOptions,
    ) -> Result<String, HostingError> {
        let direct = direct::DirectRuntime::start(&self.hosting, options).await?;
        let slug = direct.slug16();
        self.direct = Some(direct);
        Ok(slug)
    }

    /// Resolves when a critical internal task exits unexpectedly, naming it.
    ///
    /// A healthy deployment never resolves this future: the listener, the
    /// maintenance scanner, and the Cluster fencing task run until `shutdown`
    /// stops them. The CLI races it against the stop signal so an internal
    /// failure exits non-zero and a process supervisor restarts the process.
    /// Observe this once; a consumed task handle is skipped by `shutdown`.
    pub async fn wait_fatal(&mut self) -> &'static str {
        enum Winner {
            Listener,
            Maintenance,
            Cluster,
        }
        let winner = {
            let Self {
                task,
                maintenance,
                cluster_task,
                ..
            } = self;
            let listener = async move {
                match task.as_mut() {
                    Some(task) => {
                        let _ = task.await;
                    }
                    None => std::future::pending::<()>().await,
                }
            };
            let maint = async move {
                match maintenance.as_mut() {
                    Some(maintenance) => {
                        let _ = maintenance.await;
                    }
                    None => std::future::pending::<()>().await,
                }
            };
            let cluster = async move {
                match cluster_task.as_mut() {
                    Some(cluster_task) => {
                        let _ = cluster_task.await;
                    }
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                _ = listener => Winner::Listener,
                _ = maint => Winner::Maintenance,
                _ = cluster => Winner::Cluster,
            }
        };
        match winner {
            Winner::Listener => {
                self.task = None;
                "the HTTP listener task exited"
            }
            Winner::Maintenance => {
                self.maintenance = None;
                "the hosting maintenance task exited"
            }
            Winner::Cluster => {
                self.cluster_task = None;
                "the Cluster task exited"
            }
        }
    }

    /// Returns one open Space runtime for integration assertions.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn space_server_for_test(&self, space_id: Id) -> Option<Arc<SpaceServer>> {
        self.hosting
            .spaces
            .read()
            .await
            .get(&space_id)
            .map(|runtime| Arc::clone(&runtime.server))
    }

    /// Pauses this deployment's next runtime open for one Space before it
    /// activates.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pause_open_for_test(&self, space_id: Id) -> PauseGuard<Id> {
        self.hosting.pause_open_for_test(space_id)
    }

    /// Pauses this deployment's next MemberProvision control before the Owner
    /// rechecks its lease.
    #[cfg(feature = "test-support")]
    pub fn pause_member_provision_for_test(&self, space_id: Id) -> PauseGuard<Id> {
        self.hosting.pause_member_provision_for_test(space_id)
    }

    /// Pauses this deployment's next synchronous unfreeze cleanup for one
    /// Space after the Space opens.
    #[cfg(feature = "test-support")]
    pub fn pause_unfreeze_cleanup_for_test(&self, space_id: Id) -> PauseGuard<Id> {
        self.hosting.pause_unfreeze_cleanup_for_test(space_id)
    }

    /// Returns a notification fired when this deployment's unfreeze handler
    /// leaves for one Space.
    #[cfg(feature = "test-support")]
    pub fn unfreeze_done_for_test(&self, space_id: Id) -> Arc<tokio::sync::Notify> {
        self.hosting.unfreeze_done_for_test(space_id)
    }

    /// Holds this deployment's next unfreeze timeout for one Space open until
    /// the test fires it.
    #[cfg(feature = "test-support")]
    pub fn hold_unfreeze_timeout_for_test(&self, space_id: Id) -> UnfreezeTimeoutHold {
        self.hosting.hold_unfreeze_timeout_for_test(space_id)
    }

    /// Opens one Space through the Hosting claim path for failover tests.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn open_runtime_for_test(
        &self,
        address: &str,
    ) -> Result<Arc<SpaceServer>, StatusCode> {
        self.hosting
            .open_runtime(address)
            .await
            .map(|runtime| runtime.server.clone())
    }

    /// Sets the Gateway used by wake and retry paths in integration tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_gateway_url_for_test(&self, url: String) {
        let _ = self.hosting.gateway_url.set(url);
    }

    /// Overrides the cold-Owner Member provisioning wait budget for one test
    /// Deployment and returns the previous duration.
    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    pub fn set_member_provision_wait_for_test(&self, wait: Duration) -> Duration {
        let ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
        Duration::from_millis(
            self.hosting
                .member_provision_wait_ms
                .swap(ms, std::sync::atomic::Ordering::Relaxed),
        )
    }

    /// Stops one local runtime so a failover test can reacquire its lease.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn stop_runtime_for_test(&self, space_id: Id) {
        self.hosting.stop_space_runtime(space_id).await;
    }

    /// Runs one expired-Space purge round for integration assertions.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn purge_expired_spaces_for_test(&self) -> Result<Vec<(Id, String)>, HostingError> {
        self.hosting.purge_expired_spaces().await
    }

    /// Runs one maintenance round for durable-cleanup integration assertions.
    /// Returns `true` when this Pod acquired the maintenance lock and ran the round.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn maintenance_round_for_test(&self) -> Result<bool, HostingError> {
        self.hosting.maintenance_round().await
    }

    /// Creates one Space invitation link as the root Account a cookie names.
    ///
    /// Integration tests use this in place of the removed duplicate Host route
    /// so a stateless Host still exercises its remote InvitationRefresh.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn create_space_invitation_for_test(
        &self,
        root_cookie: &str,
        space_id: impl std::fmt::Display,
        label: Option<&str>,
    ) -> Result<serde_json::Value, HostingError> {
        self.create_space_invitation_with_landing_for_test(root_cookie, space_id, label, None, None)
            .await
    }

    /// Creates one Space invitation link with an optional landing target as
    /// the root Account a cookie names.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn create_space_invitation_with_landing_for_test(
        &self,
        root_cookie: &str,
        space_id: impl std::fmt::Display,
        label: Option<&str>,
        landing_kind: Option<&str>,
        landing_id: Option<Id>,
    ) -> Result<serde_json::Value, HostingError> {
        let space_id: Id = space_id
            .to_string()
            .parse()
            .map_err(|_| HostingError::NotFound("no such Space"))?;
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            axum::http::HeaderValue::from_str(&self.hosting.cp.config.domain).map_err(|_| {
                HostingError::Message("the deployment domain is not a valid Host".to_owned())
            })?,
        );
        headers.insert(
            axum::http::header::COOKIE,
            axum::http::HeaderValue::from_str(root_cookie)
                .map_err(|_| HostingError::Unauthorized("a session is required"))?,
        );
        let (account, _) = self
            .hosting
            .cp
            .session_from_cookie(&headers)
            .await
            .ok_or(HostingError::Unauthorized("a session is required"))?;
        let (url, invitation) = self
            .hosting
            .cp
            .create_space_invitation_idempotent(
                &account,
                space_id,
                label,
                1,
                landing_kind,
                landing_id,
                None,
            )
            .await?;
        Ok(serde_json::json!({"url": url, "invitation": invitation}))
    }

    /// Stops the listener and every Space this deployment opened.
    pub async fn shutdown(mut self) {
        // Readiness answers 503 from this instant and the scanners stop, before
        // the first database await can delay the marker. The listener keeps
        // serving the Spaces still held below until they are released.
        self.hosting.cp.begin_shutdown();
        if let Some(direct) = self.direct.take() {
            direct.shutdown().await;
        }
        if let Some(maintenance) = self.maintenance.take()
            && !maintenance.is_finished()
        {
            maintenance.abort();
            let _ = maintenance.await;
        }
        self.hosting.abort_all_background_wakes().await;
        self.hosting.drain_cluster_node_marker().await;
        // Wake the channel manager so pollers stop, draining Cluster leases are
        // released, and offline SQLite pools close before Spaces finish draining.
        let _ = self.channel_stop.send(true);
        if let Some(mut channel_task) = self.channel_task.take()
            && !channel_task.is_finished()
            && tokio::time::timeout(CHANNEL_TASK_GRACE, &mut channel_task)
                .await
                .is_err()
        {
            channel_task.abort();
            let _ = channel_task.await;
        }
        let policy = match self.hosting.cp.proxy.deployment() {
            neha_space::config::DeploymentMode::Local => DrainPolicy::local_graceful(),
            // A Cluster handoff leaves the Space to a successor Owner; a
            // Standalone stop has none and must stop its Hosted Workers.
            neha_space::config::DeploymentMode::Cluster => DrainPolicy::graceful(true),
            neha_space::config::DeploymentMode::Standalone => DrainPolicy::graceful(false),
        };
        // No new Space opens once `begin_shutdown` ran, so at most the opens
        // already in flight remain. Drain until both maps are empty so the
        // listener never stops while a Space could still be inserted behind
        // it; a round that makes no progress is reported and bounded.
        let mut previous: Vec<Id> = Vec::new();
        let mut handoff_wakes: Vec<JoinHandle<()>> = Vec::new();
        loop {
            let mut spaces = self
                .hosting
                .spaces
                .read()
                .await
                .keys()
                .copied()
                .collect::<Vec<_>>();
            spaces.extend(self.hosting.opening.lock().await.keys().copied());
            spaces.sort_unstable();
            spaces.dedup();
            if spaces.is_empty() {
                break;
            }
            if spaces == previous {
                tracing::warn!(
                    target: "neha::cluster",
                    event = "cluster.drain_incomplete",
                    remaining = spaces.len(),
                    "Spaces remain after a drain round; stopping the listener anyway"
                );
                break;
            }
            previous.clone_from(&spaces);
            // Sixteen Spaces release at once: the per-Space safe-point wait is
            // bounded by the drain policy, not by a rate limit.
            let mut drains = tokio::task::JoinSet::new();
            for id in spaces {
                while drains.len() >= DRAIN_CONCURRENCY {
                    if let Some(Ok(Some(wake))) = drains.join_next().await {
                        handoff_wakes.push(wake);
                    }
                }
                let hosting = Arc::clone(&self.hosting);
                let drain = policy.drain();
                drains.spawn(async move { hosting.drain_space(id, drain).await });
            }
            while let Some(joined) = drains.join_next().await {
                if let Ok(Some(wake)) = joined {
                    handoff_wakes.push(wake);
                }
            }
        }
        // Every Space released: stop accepting new HTTP and let the short
        // in-flight requests finish. The WebSocket handlers already flushed
        // their 1012 when each Space closed, so this wait is only HTTP's.
        self.stop_listener();
        self.hosting.cp.push_relay.wake_all();
        let listener = self.task.take();
        let cluster_task = self.cluster_task.take();
        let push_relay_task = self.push_relay_task.take();
        let hosting = &self.hosting;
        let stop_listener = async move {
            if let Some(mut listener) = listener
                && !listener.is_finished()
                && tokio::time::timeout(LISTENER_GRACE, &mut listener)
                    .await
                    .is_err()
            {
                tracing::warn!(
                    target: "neha::cluster",
                    event = "cluster.listener_stop_timeout",
                    "the listener did not stop within its grace; aborting it"
                );
                listener.abort();
                let _ = listener.await;
            }
        };
        // Finish any outbound handoff wake requests before the process exits;
        // each request carries a 2-second timeout, and this grace caps the
        // batch so a wedged Gateway can never stall shutdown.
        let finish_handoff_wakes = async move {
            if !handoff_wakes.is_empty() {
                let mut remaining = handoff_wakes;
                let wait = async {
                    for wake in &mut remaining {
                        let _ = wake.await;
                    }
                };
                if tokio::time::timeout(HANDOFF_WAKE_GRACE, wait)
                    .await
                    .is_err()
                {
                    for wake in remaining {
                        wake.abort();
                    }
                }
            }
        };
        // The fencing monitor ran through the drain; the scans stop last. A
        // rejoin drain already in flight gets a short grace to persist its
        // marker before the task is aborted. Background wakes are aborted
        // after the cluster task settles, before any membership row is removed.
        let finish_cluster = async move {
            if let Some(task) = cluster_task {
                hosting.finish_cluster_task(task).await;
            }
            hosting.abort_all_background_wakes().await;
        };
        let stop_push_relay = async move {
            if let Some(mut task) = push_relay_task
                && !task.is_finished()
                && tokio::time::timeout(CHANNEL_TASK_GRACE, &mut task)
                    .await
                    .is_err()
            {
                task.abort();
                let _ = task.await;
            }
        };
        // These four tails are independent once the listener and Push Relay
        // have been woken. Waiting for all of them before deleting the
        // membership row keeps the Pod visible while any database writer is
        // still running, and bounds their combined worst case by the longest
        // grace instead of their sum.
        tokio::join!(
            stop_listener,
            finish_handoff_wakes,
            finish_cluster,
            stop_push_relay
        );
        hosting.leave_cluster_node().await;
        hosting.cp.close().await;
    }
}

impl Drop for RunningHosting {
    fn drop(&mut self) {
        self.hosting.cp.begin_shutdown();
        let _ = self.channel_stop.send(true);
        self.stop_listener();
        if let Some(task) = self.task.take() {
            task.abort();
        }
        if let Some(maintenance) = self.maintenance.take() {
            maintenance.abort();
        }
        if let Some(channel_task) = self.channel_task.take() {
            channel_task.abort();
        }
        if let Some(push_relay_task) = self.push_relay_task.take() {
            push_relay_task.abort();
        }
        if let Some(cluster_task) = self.cluster_task.take() {
            cluster_task.abort();
        }
        if let Ok(mut wakes) = self.hosting.background_wakes.try_lock() {
            for (_, (_, handle)) in wakes.drain() {
                handle.abort();
            }
        }
        if let Ok(mut opening) = self.hosting.opening.try_lock() {
            for (_, cell) in opening.drain() {
                cell.fence_and_abort();
            }
        }
    }
}

impl std::fmt::Debug for RunningHosting {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RunningHosting")
            .field("addr", &self.addr)
            .finish()
    }
}

impl DeploymentRuntime {
    /// Marks an unrecoverable internal failure so `/healthz` fails and the
    /// process supervisor restarts this deployment.
    pub(crate) fn mark_internal_fatal(&self, event: &'static str) {
        if !self
            .internal_fatal
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            tracing::error!(
                target: "neha::hosting",
                event,
                "a critical Hosting background task stopped unexpectedly"
            );
        }
    }

    /// Whether a critical internal task exited or a fenced unload wedged.
    pub(crate) fn is_internally_fatal(&self) -> bool {
        self.internal_fatal
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Waits for every wake activation spawned by `wake_round` to settle.
    #[cfg(all(test, feature = "postgres"))]
    pub(crate) async fn wait_for_background_wakes_for_test(&self) {
        let handles = {
            let mut wakes = self.background_wakes.lock().await;
            wakes
                .drain()
                .map(|(_, (_, handle))| handle)
                .collect::<Vec<_>>()
        };
        for handle in handles {
            let _ = handle.await;
        }
    }

    /// Aborts every in-flight wake activation and waits a bounded time for
    /// their futures to drop. Cancelling an unpublished open releases its
    /// resources through the normal drop paths.
    pub(crate) async fn abort_all_background_wakes(&self) {
        let mut handles = {
            let mut wakes = self.background_wakes.lock().await;
            wakes
                .drain()
                .map(|(_, (_, handle))| handle)
                .collect::<Vec<_>>()
        };
        if handles.is_empty() {
            return;
        }
        for handle in &mut handles {
            handle.abort();
        }
        let joined = async {
            for handle in handles {
                let _ = handle.await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(2), joined).await;
    }

    /// Installs a Cluster placement pinned to `node` for unit tests outside
    /// this module.
    #[cfg(all(test, feature = "postgres"))]
    pub(crate) fn install_cluster_node_for_test(
        &mut self,
        node: Arc<neha_record_sql::postgres::cluster::ClusterNode>,
    ) {
        self.placement = SpacePlacement::cluster(Role::All, Some(node));
    }

    /// Returns whether this cluster's Pod IPs can reach `pool` directly.
    ///
    /// A process that hosts Spaces (Space Pod, `Role::All`, in-process)
    /// always reaches its own pool, so a Space Pod only needs
    /// `NEHA_COMPUTE_POOL`. A stateless `Role::Host` only has a management
    /// label in `NEHA_COMPUTE_POOL`; it reaches a pool only when that pool is
    /// listed in `NEHA_LOCAL_COMPUTE_POOLS`.
    pub(super) fn compute_pool_is_local(&self, pool: &str) -> bool {
        self.local_compute_pools.iter().any(|local| local == pool)
            || (self.placement.hosts_spaces() && pool == self.compute_pool)
    }

    /// Returns one Space's compute pool, or `None` when its Host row is gone.
    pub(super) async fn space_compute_pool(
        &self,
        space_id: Id,
    ) -> Result<Option<String>, HostingError> {
        let space = tokio::time::timeout(BACKGROUND_STEP_TIMEOUT, self.cp.spaces().space(space_id))
            .await
            .map_err(|_| {
                HostingError::Message("the Space compute pool lookup timed out".to_owned())
            })??;
        Ok(space.map(|space| space.compute_pool))
    }

    /// Returns one Space's compute pool, failing closed when it cannot be known.
    ///
    /// A missing Host row or a malformed stored value must never be treated as
    /// this process's pool: guessing could dial a remote pool's Pod address.
    pub(super) async fn required_space_compute_pool(
        &self,
        space_id: Id,
    ) -> Result<String, HostingError> {
        let pool = self.space_compute_pool(space_id).await?.ok_or_else(|| {
            HostingError::Unavailable(
                "the Space compute pool is unavailable; the Space row is gone".to_owned(),
            )
        })?;
        if !neha_host::valid_compute_pool(&pool) {
            return Err(HostingError::Unavailable(
                "the Space compute pool is invalid".to_owned(),
            ));
        }
        Ok(pool)
    }

    /// Builds hosting state without a listener for backend-boundary tests.
    #[cfg(test)]
    pub(crate) fn for_test(config: Config, store: HostStore) -> Arc<Self> {
        let workers =
            neha_space::config::WorkerPlan::from_parts(config.worker_config.clone(), false);
        let policy = DeploymentPolicy::resolve(
            neha_space::config::DeploymentMode::Local,
            config.multi_space,
            Some(&config.domain),
            workers.is_supervisor(),
            false,
            None,
        )
        .expect("a test deployment policy");
        Self::for_test_with_policy(config, store, policy)
    }

    /// Builds hosting state from one resolved policy for policy-boundary tests.
    #[cfg(test)]
    pub(crate) fn for_test_with_policy(
        config: Config,
        store: HostStore,
        policy: DeploymentPolicy,
    ) -> Arc<Self> {
        let pool_config = ComputePoolConfig::default();
        let workers =
            neha_space::config::WorkerPlan::from_parts(config.worker_config.clone(), false);
        let proxy = ProxyConfig::from_env(neha_space::config::DeploymentMode::Local)
            .expect("the local proxy policy");
        let mail_http = mail::build_http_client().expect("a mail client");
        let shared_transport =
            Arc::new(SharedTransport::new(policy.security.clone()).expect("the shared HTTP pools"));
        let auth_state = auth_state::local();
        let passkeys = security::passkeys(&config.origin, Arc::clone(&auth_state), "host");
        let external_passkeys = config.external_origin.as_deref().and_then(|origin| {
            security::passkeys(origin, Arc::clone(&auth_state), "host-external")
        });
        let authenticators =
            neha_host::authenticator::Challenges::with_backend(Arc::clone(&auth_state), "host");
        let security = policy.security.clone();
        let env_default_space_quota = if matches!(policy.ux_mode, neha_space::config::UxMode::Multi)
        {
            1
        } else {
            0
        };
        let auth = neha_space::config::AuthConfig::default();
        // The test runtime configures no provider, so there is nothing to build.
        let external_sign_in =
            neha_host::oauth::ExternalSignIn::new(&auth, policy.security.clone())
                .expect("an empty provider list builds no client");
        let key = [7; 32];
        let timers = RuntimeTimers::FOR_TEST;
        store.set_subject_key(key);
        let hosting = Arc::new(Self {
            cp: Arc::new(ControlPlane::new(ControlPlaneInit {
                policy,
                storage: config.storage.clone(),
                config,
                host_schema_version: store.schema_version(),
                store,
                space_backend: Arc::new(neha_space::space_backend::SqliteSpaceBackend::new(
                    std::path::PathBuf::new(),
                )),
                key,
                plugin_seed: Default::default(),
                auth_state,
                reads_shared_direct_invitations: false,
                auth,
                external: external_sign_in,
                passkeys,
                external_passkeys,
                authenticators,
                proxy,
                password_work: Arc::new(tokio::sync::Semaphore::new(4)),
                password_hash_params: timers.password_hash_params,
                dummy_password_hash: Arc::new(std::sync::OnceLock::new()),
                account_changes: tokio::sync::Mutex::new(()),
                mail_http,
                catalog: neha_model_client::CatalogStore::with_cache(
                    &neha::catalog::CatalogConfig::default(),
                    neha_model_client::CatalogCache::Memory,
                    security,
                ),
                env_registration_mode: neha_host::RegistrationMode::InviteOnly,
                env_default_space_quota,
                billing_support_url: None,
                account_reservations: Arc::new(neha::billing::QuotaReservations::default()),
                client_downloads: neha_host::client_downloads::ClientDownloads::default(),
                cluster_pool: neha_host::control_plane::ClusterPool::Local,
                space_control: std::sync::Mutex::new(None),
                direct_access: std::sync::RwLock::new(None),
                desktop_ticket_path: std::sync::Mutex::new(None),
                draining: std::sync::atomic::AtomicBool::new(false),
                push_relay: std::sync::Arc::new(
                    neha_host::control_plane::push_relay::PushRelay::for_test(),
                ),
            })),
            feature_flags: Arc::new(neha::flags::FlagRuleSet::default()),
            placement: SpacePlacement::in_process(),
            internal_fatal: std::sync::atomic::AtomicBool::new(false),
            desktop_local_auth: std::sync::atomic::AtomicBool::new(false),
            default_local_space_name: None,
            local_push_relay_url: None,
            spaces: tokio::sync::RwLock::new(HashMap::new()),
            background_wakes: tokio::sync::Mutex::new(HashMap::new()),
            opening: tokio::sync::Mutex::new(HashMap::new()),
            shutdowns: tokio::sync::Mutex::new(HashMap::new()),
            publish_gates: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanups: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanup_tasks: std::sync::Mutex::new(HashSet::new()),
            member_cleanup_checks: std::sync::Mutex::new(membership::MemberCleanupChecks::default()),
            in_flight_imports: std::sync::Mutex::new(HashSet::new()),
            restores: tokio::sync::Mutex::new(HashMap::new()),
            control_retries: tokio::sync::Mutex::new(std::collections::VecDeque::new()),
            directory_syncs: tokio::sync::Mutex::new(HashMap::new()),
            transfer_locks: tokio::sync::Mutex::new(HashMap::new()),
            pending_directory_syncs: std::sync::Mutex::new(BTreeSet::new()),
            directory_drift: std::sync::Mutex::new(DirectoryDriftState::default()),
            invitation_refreshes: std::sync::Mutex::new(HashSet::new()),
            default_space_lock: tokio::sync::Mutex::new(()),
            shared_transport,
            workers,
            kek: None,
            containerized: false,
            database_plan: neha_space::DatabasePlan::Sqlite,
            unfreeze_timeout: timers.unfreeze_timeout,
            member_provision_wait_ms: std::sync::atomic::AtomicU64::new(
                u64::try_from(timers.member_provision_wait.as_millis()).unwrap_or(u64::MAX),
            ),
            member_provision_retry: timers.member_provision_retry,
            member_provision_rewake: timers.member_provision_rewake,
            cluster_round_interval: timers.cluster_round_interval,
            compute_pool: pool_config.compute_pool,
            compute_pools: pool_config.compute_pools,
            local_compute_pools: pool_config.local_compute_pools,
            gateway_control_timeout: GATEWAY_CONTROL_TIMEOUT,
            control_retry_round_budget: control::CONTROL_RETRY_ROUND_BUDGET,
            passivation_idle: neha_space::config::DEFAULT_PASSIVATION_IDLE,
            gateway_url: std::sync::OnceLock::new(),
            host_router: std::sync::RwLock::new(None),
            channel_config: crate::channel::ChannelRuntimeConfig::for_test(),
            clock: Arc::new(neha_net::clock::SystemClock),
            #[cfg(any(test, feature = "test-support"))]
            barriers: Arc::new(DeploymentTestBarriers::default()),
            #[cfg(any(test, feature = "test-support"))]
            fast_sqlite_for_test: timers.fast_sqlite_for_test,
        });
        hosting.install_space_control();
        hosting
    }

    /// Opens the hosting state and serves it on `listener`.
    pub async fn start(
        config: Config,
        listener: TcpListener,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_with_role(config, listener, Role::All).await
    }

    /// Opens hosting state for one request plane.
    pub async fn start_with_role(
        config: Config,
        listener: TcpListener,
        role: Role,
    ) -> Result<RunningHosting, HostingError> {
        let normalized_domain = config.domain.trim_end_matches('.').to_ascii_lowercase();
        let domain = (!normalized_domain.is_empty()).then_some(normalized_domain.as_str());
        let mut plan = neha_space::DeploymentPlan::from_env(
            config.storage.clone(),
            config.multi_space,
            domain,
            role != Role::Host,
        )
        .map_err(|error| HostingError::Message(error.to_string()))?;
        if let Some(worker_config) = config.worker_config.clone() {
            if plan.workers.is_disabled() {
                return Err(HostingError::Message(
                    "the Worker subsystem cannot be both enabled and disabled".to_owned(),
                ));
            }
            plan.workers = neha_space::config::WorkerPlan::Supervisor(Box::new(worker_config));
        }
        Self::start_with_plan(config, plan, listener, role).await
    }

    /// Starts a real Hosting listener that distributes an explicit set of
    /// client installers, for the download routes' end-to-end tests.
    #[cfg(test)]
    pub(crate) async fn start_for_test_with_client_downloads(
        config: Config,
        listener: TcpListener,
        deployment: neha_space::config::DeploymentMode,
        client_downloads: neha_host::client_downloads::ClientDownloads,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_for_test_inner_with_downloads(
            config,
            listener,
            deployment,
            None,
            None,
            Some(client_downloads),
        )
        .await
    }

    /// Starts a real Hosting listener with an explicit policy and channel
    /// configuration for tests.
    #[cfg(test)]
    pub(crate) async fn start_for_test_with_channels(
        config: Config,
        listener: TcpListener,
        deployment: neha_space::config::DeploymentMode,
        channel_config: crate::channel::ChannelRuntimeConfig,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_for_test_inner_with_downloads_and_channels(
            config,
            listener,
            deployment,
            None,
            None,
            None,
            channel_config,
        )
        .await
    }

    /// Starts a real Hosting listener with an explicit policy for tests.
    #[cfg(test)]
    pub(crate) async fn start_for_test(
        config: Config,
        listener: TcpListener,
        deployment: neha_space::config::DeploymentMode,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_for_test_inner(config, listener, deployment, None, None).await
    }

    /// Starts a real Hosting listener with an explicit clock propagated to
    /// opened Spaces, for deterministic timing tests.
    #[cfg(test)]
    pub(crate) async fn start_for_test_with_clock(
        config: Config,
        listener: TcpListener,
        deployment: neha_space::config::DeploymentMode,
        clock: Arc<dyn neha::clock::Clock>,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_for_test_inner_with_options(
            config,
            listener,
            deployment,
            None,
            None,
            None,
            crate::channel::ChannelRuntimeConfig::for_test(),
            false,
            clock,
        )
        .await
    }

    /// Starts a real Hosting listener with an injected Local default Space
    /// name, as `neha serve` does from the computer's own name.
    #[cfg(test)]
    pub(crate) async fn start_for_test_with_local_space_name(
        config: Config,
        listener: TcpListener,
        deployment: neha_space::config::DeploymentMode,
        default_local_space_name: &str,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_for_test_inner(
            config,
            listener,
            deployment,
            None,
            Some(default_local_space_name.to_owned()),
        )
        .await
    }

    /// Starts a real Hosting listener that offers the given external sign-in
    /// providers instead of reading them from the deployment root.
    #[cfg(test)]
    pub(crate) async fn start_for_test_with_auth(
        config: Config,
        listener: TcpListener,
        deployment: neha_space::config::DeploymentMode,
        auth: neha_space::config::AuthConfig,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_for_test_inner(config, listener, deployment, Some(auth), None).await
    }

    #[cfg(test)]
    pub(crate) async fn start_for_test_with_auth_and_private_endpoints(
        config: Config,
        listener: TcpListener,
        deployment: neha_space::config::DeploymentMode,
        auth: neha_space::config::AuthConfig,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_for_test_inner_with_options(
            config,
            listener,
            deployment,
            Some(auth),
            None,
            None,
            crate::channel::ChannelRuntimeConfig::for_test(),
            true,
            Arc::new(neha_net::clock::SystemClock),
        )
        .await
    }

    #[cfg(test)]
    async fn start_for_test_inner(
        config: Config,
        listener: TcpListener,
        deployment: neha_space::config::DeploymentMode,
        auth: Option<neha_space::config::AuthConfig>,
        default_local_space_name: Option<String>,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_for_test_inner_with_downloads(
            config,
            listener,
            deployment,
            auth,
            default_local_space_name,
            None,
        )
        .await
    }

    #[cfg(test)]
    async fn start_for_test_inner_with_downloads(
        config: Config,
        listener: TcpListener,
        deployment: neha_space::config::DeploymentMode,
        auth: Option<neha_space::config::AuthConfig>,
        default_local_space_name: Option<String>,
        client_downloads: Option<neha_host::client_downloads::ClientDownloads>,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_for_test_inner_with_downloads_and_channels(
            config,
            listener,
            deployment,
            auth,
            default_local_space_name,
            client_downloads,
            crate::channel::ChannelRuntimeConfig::for_test(),
        )
        .await
    }

    #[cfg(test)]
    async fn start_for_test_inner_with_downloads_and_channels(
        config: Config,
        listener: TcpListener,
        deployment: neha_space::config::DeploymentMode,
        auth: Option<neha_space::config::AuthConfig>,
        default_local_space_name: Option<String>,
        client_downloads: Option<neha_host::client_downloads::ClientDownloads>,
        channel_config: crate::channel::ChannelRuntimeConfig,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_for_test_inner_with_options(
            config,
            listener,
            deployment,
            auth,
            default_local_space_name,
            client_downloads,
            channel_config,
            false,
            Arc::new(neha_net::clock::SystemClock),
        )
        .await
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    async fn start_for_test_inner_with_options(
        config: Config,
        listener: TcpListener,
        deployment: neha_space::config::DeploymentMode,
        auth: Option<neha_space::config::AuthConfig>,
        default_local_space_name: Option<String>,
        client_downloads: Option<neha_host::client_downloads::ClientDownloads>,
        channel_config: crate::channel::ChannelRuntimeConfig,
        allow_private_endpoints: bool,
        clock: Arc<dyn neha::clock::Clock>,
    ) -> Result<RunningHosting, HostingError> {
        let normalized_domain = config.domain.trim_end_matches('.').to_ascii_lowercase();
        let workers =
            neha_space::config::WorkerPlan::from_parts(config.worker_config.clone(), false);
        let mut policy = DeploymentPolicy::resolve(
            deployment,
            config.multi_space,
            Some(&normalized_domain),
            workers.is_supervisor(),
            false,
            None,
        )
        .map_err(|error| HostingError::Message(error.to_string()))?;
        if allow_private_endpoints {
            policy.security.allow_private_endpoints = true;
        }
        let proxy = ProxyConfig::from_env(deployment).map_err(HostingError::Message)?;
        let plan = neha_space::DeploymentPlan {
            deployment,
            policy,
            proxy,
            storage: config.storage.clone(),
            database: neha_space::DatabasePlan::Sqlite,
            kek: None,
            workers,
            containerized: false,
            passivation_idle: neha_space::config::DEFAULT_PASSIVATION_IDLE,
            gateway_url: None,
            default_local_space_name,
            local_push_relay_url: None,
        };
        Self::start_with_plan_and_auth_and_downloads(
            config,
            plan,
            listener,
            Role::All,
            auth,
            RuntimeTimers::FOR_TEST,
            client_downloads,
            channel_config,
            clock,
        )
        .await
    }

    /// Opens hosting state using an already-parsed [`neha_space::DeploymentPlan`],
    /// without re-reading deployment environment variables.
    pub async fn start_with_plan(
        config: Config,
        plan: neha_space::DeploymentPlan,
        listener: TcpListener,
        role: Role,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_with_plan_and_auth(
            config,
            plan,
            listener,
            role,
            None,
            RuntimeTimers::PRODUCTION,
        )
        .await
    }

    async fn start_with_plan_and_auth(
        config: Config,
        plan: neha_space::DeploymentPlan,
        listener: TcpListener,
        role: Role,
        auth: Option<neha_space::config::AuthConfig>,
        timers: RuntimeTimers,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_with_plan_and_auth_and_downloads(
            config,
            plan,
            listener,
            role,
            auth,
            timers,
            None,
            crate::channel::ChannelRuntimeConfig::production(),
            Arc::new(neha_net::clock::SystemClock),
        )
        .await
    }

    /// Starts hosting with an explicit client-installer distribution.
    ///
    /// The environment is read only when the caller passes none, so a test can
    /// exercise each distribution plan without touching process-global state.
    #[allow(clippy::too_many_arguments)]
    async fn start_with_plan_and_auth_and_downloads(
        mut config: Config,
        mut plan: neha_space::DeploymentPlan,
        listener: TcpListener,
        role: Role,
        auth: Option<neha_space::config::AuthConfig>,
        timers: RuntimeTimers,
        client_downloads: Option<neha_host::client_downloads::ClientDownloads>,
        channel_config: crate::channel::ChannelRuntimeConfig,
        clock: Arc<dyn neha::clock::Clock>,
    ) -> Result<RunningHosting, HostingError> {
        let deployment = plan.deployment;
        if !deployment.is_cluster() && role != Role::All {
            return Err(HostingError::Message(
                "split Host and Space roles require a Cluster deployment".to_owned(),
            ));
        }
        if config.multi_space != matches!(plan.policy.ux_mode, neha_space::config::UxMode::Multi) {
            return Err(HostingError::Message(
                "the deployment plan does not match the multi-Space setting".to_owned(),
            ));
        }
        reject_legacy_home(&config.root)?;
        let origin = reqwest::Url::parse(config.origin.trim_end_matches('/'))
            .map_err(|error| HostingError::Message(format!("the deployment origin: {error}")))?;
        // A Local Space never listens beyond this machine: its external origin
        // is reached through a proxy the User runs, not by binding the public
        // network in plaintext.
        if deployment == neha_space::config::DeploymentMode::Local
            && !listener.local_addr()?.ip().is_loopback()
        {
            return Err(HostingError::Message(
                "a Local Space is a loopback development listener; NEHA_BIND must name a \
                 loopback address"
                    .to_owned(),
            ));
        }
        config.external_origin = normalize_external_origin(
            config.external_origin,
            deployment,
            config.multi_space,
            &config.origin,
        )?;
        if !matches!(origin.scheme(), "http" | "https")
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
            || !origin.username().is_empty()
            || origin.password().is_some()
        {
            return Err(HostingError::Message(
                "the deployment origin is one http or https origin with no path".to_owned(),
            ));
        }
        if config.domain.is_empty()
            || config.domain.contains('/')
            || config.domain.contains(':')
            || config.domain.contains(' ')
        {
            return Err(HostingError::Message(
                "the deployment domain is a bare host".to_owned(),
            ));
        }
        config.domain = config.domain.trim_end_matches('.').to_ascii_lowercase();
        if config.domain.is_empty() {
            return Err(HostingError::Message(
                "the deployment domain is a bare host".to_owned(),
            ));
        }
        if let AddressMode::Subdomain { domain } = &mut plan.policy.address_mode {
            *domain = config.domain.clone();
        }
        if let Some(mailer) = &mut config.mailer {
            if let MailTransport::Http { url, token } = &mut mailer.transport {
                let parsed = reqwest::Url::parse(url.trim()).map_err(|error| {
                    HostingError::Message(format!("the email gateway URL: {error}"))
                })?;
                if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                    return Err(HostingError::Message(
                        "the email gateway URL must be an http or https URL".to_owned(),
                    ));
                }
                *url = parsed.to_string();
                if let Some(token) = token {
                    *token = token.trim().to_owned();
                }
            }
            mailer.from = mailer.from.trim().to_owned();
            // The HTTP gateway takes the From value as it is; SMTP needs one
            // parseable mailbox, so an unusable value is refused before the
            // listener serves anything.
            mailer.validate().map_err(HostingError::Message)?;
        }
        config.origin = origin.origin().ascii_serialization();
        let addr = listener.local_addr()?;
        let origin_host = origin.host_str().unwrap_or_default();
        if !origin_host.eq_ignore_ascii_case(&config.domain) {
            return Err(HostingError::Message(
                "the deployment origin's host must be the deployment domain".to_owned(),
            ));
        }
        if origin.scheme() == "http" && (!addr.ip().is_loopback() || !local_http_host(origin_host))
        {
            return Err(HostingError::Message(
                "an http deployment origin is only for a loopback development listener".to_owned(),
            ));
        }
        validate_cluster_single_origin_origin(deployment, config.multi_space, &origin)?;
        let env_registration_mode = neha_host::registration_mode_from_env()
            .map_err(|error| HostingError::Message(error.to_string()))?;
        let env_default_space_quota = neha_space::config::default_space_quota_from_env()
            .map_err(|error| HostingError::Message(error.to_string()))?
            .unwrap_or(if config.multi_space { 1 } else { 0 });
        let billing_support_url = neha_host::billing_support_url_from_env()
            .map_err(|error| HostingError::Message(error.to_string()))?;
        // A Cluster deployment owns no local volumes, so a distribution
        // directory there is refused rather than silently ignored. A release
        // build links its own version; a development build links only the
        // releases page, never a version that was never published.
        let client_downloads = match client_downloads {
            Some(downloads) => downloads,
            None => neha_host::client_downloads::ClientDownloads::resolve_from_env(
                neha::client_downloads::ClientDownloadsFacts {
                    cluster: deployment.is_cluster(),
                    official_version: neha::build_info::is_release_build()
                        .then_some(neha::build_info::APP_VERSION),
                },
            )
            .map_err(|error| HostingError::Message(error.to_string()))?,
        };
        let pool_config = ComputePoolConfig::from_env()?;
        let single_origin = matches!(
            plan.policy.address_mode,
            neha_space::config::AddressMode::SingleOrigin { .. }
        );
        pool_config
            .validate_for_role(role, single_origin)
            .map_err(HostingError::Message)?;
        let neha_space::DeploymentPlan {
            deployment,
            policy,
            proxy,
            storage,
            database: database_plan,
            kek,
            workers,
            containerized,
            passivation_idle,
            gateway_url: plan_gateway_url,
            default_local_space_name,
            local_push_relay_url,
        } = plan;
        // Internal control routes start at `/internal`, so a prefix would
        // disagree with the Gateway's route and HMAC raw target. Refuse it
        // instead of stripping it silently.
        let plan_gateway_url = plan_gateway_url
            .map(|url| neha_host::types::gateway_origin(&url).map_err(HostingError::Message))
            .transpose()?;
        // A Local deployment never offers external sign-in, and a Hosted one
        // reads its providers once at start, so a malformed entry fails here
        // rather than on the first sign-in attempt.
        // A Space Pod serves no root sign-in page and is never given the
        // identity-provider secrets, so it reads no `[auth]` section at all.
        let auth = if role == Role::Space {
            neha_space::config::AuthConfig::default()
        } else {
            match auth {
                Some(auth) => auth,
                None => neha_space::config::deployment_auth(&config.root)
                    .map_err(|error| HostingError::Message(error.to_string()))?,
            }
        };
        auth.validate_for(deployment)
            .map_err(|error| HostingError::Message(error.to_string()))?;
        let policy = policy.with_require_email(deployment, auth.require_email);
        // The Deployment's plugin directory seeds and OAuth clients are read
        // once at start; a Space sees the effective values through the seam.
        let plugin_seed = neha_space::config::deployment_plugin_seed(&config.root)
            .map_err(|error| HostingError::Message(error.to_string()))?;
        let feature_flags = Arc::new(
            neha_space::config::deployment_feature_seed(&config.root)
                .map_err(|error| HostingError::Message(error.to_string()))?,
        );
        let external_sign_in = if role == Role::Space {
            None
        } else {
            neha_host::oauth::ExternalSignIn::new(&auth, policy.security.clone())
                .map_err(HostingError::Message)?
        };
        config.storage = storage.clone();
        config.worker_config = workers.supervisor().cloned();
        let hosts_spaces = role != Role::Host;
        if hosts_spaces {
            Self::check_deployment_storage(&storage).await?;
        }
        let crate::runtime::cluster::OpenedBackend {
            store,
            space_backend,
            auth_state,
            placement,
            cluster_pool,
        } = crate::runtime::cluster::open_backend(
            &database_plan,
            deployment,
            role,
            &config,
            &pool_config,
            hosts_spaces,
            addr,
            #[cfg(any(test, feature = "test-support"))]
            timers.fast_sqlite_for_test,
        )
        .await?;
        let key = key::HostKeyStore::from_env(&config.root, deployment)?.load_or_create()?;
        store.set_subject_key(key);
        let mail_http = mail::build_http_client()
            .map_err(|_| HostingError::Message("the email could not be sent".to_owned()))?;
        let shared_transport = Arc::new(SharedTransport::new(policy.security.clone()).map_err(
            |error| {
                HostingError::Message(format!("the shared HTTP pools could not be built: {error}"))
            },
        )?);
        let gateway_url = std::sync::OnceLock::new();
        if let Some(url) = plan_gateway_url {
            let _ = gateway_url.set(url);
        }
        let passkeys = security::passkeys(&config.origin, Arc::clone(&auth_state), "host");
        let external_passkeys = config.external_origin.as_deref().and_then(|origin| {
            security::passkeys(origin, Arc::clone(&auth_state), "host-external")
        });
        let authenticators =
            neha_host::authenticator::Challenges::with_backend(Arc::clone(&auth_state), "host");
        let security = policy.security.clone();
        let hosting = Arc::new(Self {
            cp: Arc::new(ControlPlane::new(ControlPlaneInit {
                policy,
                storage,
                config,
                host_schema_version: store.schema_version(),
                store,
                space_backend,
                key,
                plugin_seed,
                auth_state,
                reads_shared_direct_invitations: deployment.is_cluster() && role == Role::Space,
                auth,
                external: external_sign_in,
                passkeys,
                external_passkeys,
                authenticators,
                proxy,
                password_work: Arc::new(tokio::sync::Semaphore::new(4)),
                password_hash_params: timers.password_hash_params,
                dummy_password_hash: Arc::new(std::sync::OnceLock::new()),
                account_changes: tokio::sync::Mutex::new(()),
                mail_http,
                catalog: neha_model_client::CatalogStore::with_cache(
                    &neha::catalog::CatalogConfig::default(),
                    neha_model_client::CatalogCache::Memory,
                    security,
                ),
                env_registration_mode,
                env_default_space_quota,
                billing_support_url,
                account_reservations: Arc::new(neha::billing::QuotaReservations::default()),
                client_downloads,
                cluster_pool,
                space_control: std::sync::Mutex::new(None),
                direct_access: std::sync::RwLock::new(None),
                desktop_ticket_path: std::sync::Mutex::new(None),
                draining: std::sync::atomic::AtomicBool::new(false),
                push_relay: std::sync::Arc::new(
                    neha_host::control_plane::push_relay::PushRelay::from_environment(),
                ),
            })),
            feature_flags,
            placement,
            internal_fatal: std::sync::atomic::AtomicBool::new(false),
            desktop_local_auth: std::sync::atomic::AtomicBool::new(desktop_local_auth_from_env()),
            default_local_space_name,
            local_push_relay_url,
            spaces: tokio::sync::RwLock::new(HashMap::new()),
            background_wakes: tokio::sync::Mutex::new(HashMap::new()),
            opening: tokio::sync::Mutex::new(HashMap::new()),
            shutdowns: tokio::sync::Mutex::new(HashMap::new()),
            publish_gates: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanups: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanup_tasks: std::sync::Mutex::new(HashSet::new()),
            member_cleanup_checks: std::sync::Mutex::new(membership::MemberCleanupChecks::default()),
            in_flight_imports: std::sync::Mutex::new(HashSet::new()),
            restores: tokio::sync::Mutex::new(HashMap::new()),
            control_retries: tokio::sync::Mutex::new(std::collections::VecDeque::new()),
            directory_syncs: tokio::sync::Mutex::new(HashMap::new()),
            transfer_locks: tokio::sync::Mutex::new(HashMap::new()),
            pending_directory_syncs: std::sync::Mutex::new(BTreeSet::new()),
            directory_drift: std::sync::Mutex::new(DirectoryDriftState::default()),
            invitation_refreshes: std::sync::Mutex::new(HashSet::new()),
            default_space_lock: tokio::sync::Mutex::new(()),
            shared_transport,
            workers,
            kek,
            containerized,
            database_plan,
            unfreeze_timeout: timers.unfreeze_timeout,
            member_provision_wait_ms: std::sync::atomic::AtomicU64::new(
                u64::try_from(timers.member_provision_wait.as_millis()).unwrap_or(u64::MAX),
            ),
            member_provision_retry: timers.member_provision_retry,
            member_provision_rewake: timers.member_provision_rewake,
            cluster_round_interval: timers.cluster_round_interval,
            compute_pool: pool_config.compute_pool,
            compute_pools: pool_config.compute_pools,
            local_compute_pools: pool_config.local_compute_pools,
            gateway_control_timeout: GATEWAY_CONTROL_TIMEOUT,
            control_retry_round_budget: control::CONTROL_RETRY_ROUND_BUDGET,
            passivation_idle,
            gateway_url,
            host_router: std::sync::RwLock::new(None),
            channel_config,
            clock,
            #[cfg(any(test, feature = "test-support"))]
            barriers: Arc::new(DeploymentTestBarriers::default()),
            #[cfg(any(test, feature = "test-support"))]
            fast_sqlite_for_test: timers.fast_sqlite_for_test,
        });
        hosting.install_space_control();
        Box::pin(hosting.serve(listener, addr)).await
    }

    /// Refuses a permanent File store failure but tolerates a temporary outage.
    pub(crate) async fn check_deployment_storage(storage: &Storage) -> Result<(), HostingError> {
        if matches!(storage, Storage::Local) {
            return Ok(());
        }
        match Blobs::check_storage(storage).await {
            Ok(()) => Ok(()),
            Err(error) if error.is_unavailable() => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.storage.unavailable",
                    storage_kind = neha_space::diagnostics::storage_kind(storage),
                    error_kind = error.kind(),
                    "the File store is temporarily unavailable; the deployment will start"
                );
                Ok(())
            }
            Err(source) => Err(HostingError::Server(
                ServerError::FileStore {
                    storage: Box::new(storage.clone()),
                    kind: source.kind(),
                }
                .to_string(),
            )),
        }
    }

    /// Starts the listener and maintenance tasks for prepared hosting state.
    async fn serve(
        self: Arc<Self>,
        listener: TcpListener,
        addr: SocketAddr,
    ) -> Result<RunningHosting, HostingError> {
        if !self.placement.serves_host_plane() {
            self.observe_plugin_sources().await;
        }
        self.validate_single_origin_layout(false).await?;
        self.validate_custom_space_domains_policy().await?;
        let setup_url = if self.placement.serves_host_plane() {
            self.prepare_operator_token().await?
        } else {
            None
        };
        self.recover_single_origin_space().await?;
        if self.placement.hosts_spaces() {
            self.reconcile_spaces().await?;
        }
        let initialized = self.cp.accounts().has_accounts().await?;
        self.validate_single_origin_layout(initialized).await?;
        self.validate_custom_space_domains_policy().await?;
        self.publish_deployment_capabilities().await?;
        if let Err(error) = Box::pin(self.maintenance_round()).await {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.maintenance_failed",
                error = %error,
                "Hosting maintenance will be retried"
            );
        }
        let router = self.deployment_router();
        // A stop ends the listener gracefully: short in-flight HTTP finishes
        // instead of being reset by an abort. The runtime owns this signal; the
        // Control Plane only records draining and wakes Push Relay streams.
        let (shutdown_sender, mut shutdown) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(async move {
            use axum::serve::ListenerExt as _;
            let listener = listener.tap_io(|stream| {
                let _ = stream.set_nodelay(true);
            });
            let _ = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = shutdown.changed().await;
            })
            .await;
        });
        let maintenance_hosting = Arc::downgrade(&self);
        let maintenance_guard = BackgroundTaskGuard(maintenance_hosting.clone());
        let maintenance = tokio::spawn(async move {
            let _fatal = maintenance_guard;
            loop {
                tokio::time::sleep(SPACE_PURGE_INTERVAL).await;
                let Some(hosting) = maintenance_hosting.upgrade() else {
                    break;
                };
                if let Err(error) = hosting.maintenance_round().await {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.maintenance_failed",
                        error = %error,
                        "Hosting maintenance will be retried"
                    );
                }
            }
        });
        let push_relay_task = if self.placement.serves_host_plane() && self.cp.push_relay.enabled()
        {
            let relay_hosting = Arc::downgrade(&self);
            let relay_guard = BackgroundTaskGuard(relay_hosting.clone());
            let mut relay_stop = shutdown_sender.subscribe();
            Some(tokio::spawn(async move {
                let _fatal = relay_guard;
                let has_pg_listener = relay_hosting
                    .upgrade()
                    .is_some_and(|hosting| hosting.cp.maintenance().supports_push_relay_wakes());
                let mut listener: Option<neha_host::control_plane::PushRelayListener> =
                    if has_pg_listener {
                        match relay_hosting.upgrade() {
                            Some(hosting) => {
                                // Until LISTEN is subscribed a cross-Pod wake can
                                // be missed: start degraded so streams already open
                                // poll quickly, then flip to healthy (which wakes
                                // them) once the subscription is live.
                                hosting.cp.push_relay.set_notify_healthy(false);
                                let listener =
                                    hosting.cp.maintenance().connect_push_relay_wakes().await;
                                hosting.cp.push_relay.set_notify_healthy(listener.is_some());
                                listener
                            }
                            None => return,
                        }
                    } else {
                        None
                    };
                let mut backoff = push_relay::PushRelayBackoff::new();
                let mut connected_at = listener.as_ref().map(|_| tokio::time::Instant::now());
                let mut reconnect_at = (has_pg_listener && listener.is_none())
                    .then(|| tokio::time::Instant::now() + backoff.next_delay());
                // The first tick fires at once, so maintenance starts at boot
                // instead of waiting one interval.
                let mut tick = tokio::time::interval(push_relay::PUSH_RELAY_TICK);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    if *relay_stop.borrow() {
                        break;
                    }
                    let Some(hosting) = relay_hosting.upgrade() else {
                        break;
                    };
                    if let Some(active) = listener.as_mut() {
                        let event = tokio::select! {
                            biased;
                            changed = relay_stop.changed() => {
                                let _ = changed;
                                break;
                            }
                            payload = active.recv() => Some(payload),
                            _ = tick.tick() => {
                                if connected_at.is_some_and(|at| at.elapsed() >= push_relay::PushRelayBackoff::INITIAL) {
                                    backoff.mark_healthy();
                                }
                                maintain_push_relay(&hosting).await;
                                None
                            }
                        };
                        if let Some(payload) = event {
                            match payload {
                                Some(channel_id) => {
                                    backoff.mark_healthy();
                                    if channel_id.is_empty() {
                                        hosting.cp.push_relay.wake_all();
                                    } else {
                                        hosting.cp.push_relay.wake_channel(&channel_id);
                                    }
                                }
                                None if !active.is_connected() => {
                                    // Dropped connection: enter the None branch so
                                    // reconnect waits behind capped exponential backoff.
                                    listener = None;
                                    connected_at = None;
                                    reconnect_at =
                                        Some(tokio::time::Instant::now() + backoff.next_delay());
                                    hosting.cp.push_relay.set_notify_healthy(false);
                                }
                                None => {}
                            }
                        }
                    } else if has_pg_listener {
                        let deadline = *reconnect_at.get_or_insert_with(|| {
                            tokio::time::Instant::now() + backoff.next_delay()
                        });
                        let should_reconnect = tokio::select! {
                            biased;
                            changed = relay_stop.changed() => {
                                let _ = changed;
                                break;
                            }
                            _ = tokio::time::sleep_until(deadline) => true,
                            _ = tick.tick() => {
                                maintain_push_relay(&hosting).await;
                                false
                            }
                        };
                        if should_reconnect {
                            listener = hosting.cp.maintenance().connect_push_relay_wakes().await;
                            if listener.is_some() {
                                // Do not reset backoff on connect() alone; wait
                                // for a notification or a sustained tick so a
                                // connect-then-immediate-drop loop still backs off.
                                connected_at = Some(tokio::time::Instant::now());
                                reconnect_at = None;
                                // Flipping back to healthy wakes every open
                                // stream, which also self-heals notifications
                                // missed while the listener was down.
                                hosting.cp.push_relay.set_notify_healthy(true);
                            } else {
                                reconnect_at =
                                    Some(tokio::time::Instant::now() + backoff.next_delay());
                            }
                        }
                    } else {
                        tokio::select! {
                            biased;
                            changed = relay_stop.changed() => {
                                let _ = changed;
                                break;
                            }
                            _ = tick.tick() => {
                                maintain_push_relay(&hosting).await;
                            }
                        }
                    }
                }
            }))
        } else {
            None
        };
        let cluster_task = Self::spawn_cluster_task(&self, shutdown_sender.subscribe());

        // The channel manager polls this deployment's Spaces from one process
        // task. It holds only a Weak runtime and wakes immediately on shutdown.
        let (channel_stop, channel_stop_rx) = tokio::sync::watch::channel(false);
        let channel_task = crate::channel::spawn(Arc::downgrade(&self), channel_stop_rx);

        Ok(RunningHosting {
            addr,
            hosting: Arc::clone(&self),
            direct: None,
            task: Some(task),
            maintenance: Some(maintenance),
            channel_stop,
            shutdown: shutdown_sender,
            channel_task: Some(channel_task),
            setup_url,
            cluster_task,
            push_relay_task,
        })
    }

    /// Records which Deployment plugin and OAuth client sources a Space Pod
    /// resolved at start, without any client secret or client address.
    ///
    /// A Space Pod reads the plugin seed from its own `config.toml`; when its
    /// Pod mounted no seed while the Host Pod did, the Console database
    /// override is the only way it sees the Deployment's settings. The log
    /// names the source and seed counts so that mismatch is visible at start.
    async fn observe_plugin_sources(&self) {
        let seed = &self.cp.plugin_seed;
        let (plugins_source, oauth_clients_source) = match self.cp.plugin_sources().await {
            Ok(sources) => (sources.plugins, sources.oauth_clients),
            Err(error) => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.plugin_sources.unreadable",
                    error = %error,
                    "the Space Pod could not read which Deployment plugin settings are in effect"
                );
                ("unavailable", "unavailable")
            }
        };
        let oauth_clients_with_secret = seed
            .oauth_clients
            .iter()
            .filter(|client| client.client_secret.is_some())
            .count();
        tracing::info!(
            target: "neha::hosting",
            event = "hosting.plugin_sources",
            role = "space",
            plugins_source,
            oauth_clients_source,
            config_sources = seed.plugins.sources.len(),
            config_indexes = seed.plugins.indexes.len(),
            config_oauth_clients = seed.oauth_clients.len(),
            config_oauth_clients_with_secret = oauth_clients_with_secret,
            "the Space Pod resolved the Deployment plugin and OAuth client sources"
        );
        if plugins_source == "config"
            && oauth_clients_source == "config"
            && plugin_seed_is_empty(seed)
        {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.plugin_sources.empty",
                role = "space",
                "the Space Pod read no Deployment plugin or OAuth client seed from its \
                 config.toml; mount the shared ConfigMap and secret environment on Space Pods \
                 or save the settings in Console"
            );
        }
    }

    /// Publishes the deployment-wide direct-invitation capability into shared
    /// authentication state.
    ///
    /// A Host or All Pod owns the authoritative configuration and overwrites
    /// the row on every start, so a Host Pod restart takes effect without a
    /// lease renewal or SQL migration. A Space Pod never holds mail or
    /// identity-provider secrets and never writes the capability: it reads this
    /// row and fails closed when the row is absent.
    ///
    /// A publish failure fails startup instead of leaving a stale `1` in
    /// shared auth state for a Space Pod to trust after the Host's
    /// configuration no longer verifies email addresses.
    async fn publish_deployment_capabilities(&self) -> Result<(), HostingError> {
        if !self.placement.serves_host_plane() {
            return Ok(());
        }
        let enabled = self.cp.local_direct_space_invitations_enabled();
        publish_direct_space_invitations_capability(self.cp.auth_state.as_ref(), enabled)
            .await
            .map_err(|error| {
                HostingError::Message(format!(
                    "the direct-invitation capability could not be published: {error}"
                ))
            })
    }

    /// Starts a real PostgreSQL Cluster Hosting listener for integration tests.
    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    #[allow(clippy::too_many_arguments)]
    pub async fn start_postgres_for_test(
        config: Config,
        listener: TcpListener,
        role: Role,
        pool: sqlx::PgPool,
        control: sqlx::PgPool,
        host_key: [u8; 32],
        gateway_secret: &str,
        trusted_proxies: &str,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_postgres_for_test_with_kek(
            config,
            listener,
            role,
            pool,
            control,
            host_key,
            gateway_secret,
            trusted_proxies,
            None,
        )
        .await
    }

    /// Starts a real PostgreSQL Cluster Hosting listener with the deployment
    /// KEK a channel integration fixture needs to unseal a Space master key.
    ///
    /// A production Cluster always resolves `NEHA_KEK` / `NEHA_KEK_FILE`; the
    /// plainer test constructor passes `None`, which keeps the Space master
    /// key in the Space home directory and therefore cannot serve a Space from
    /// another Pod.
    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    #[allow(clippy::too_many_arguments)]
    pub async fn start_postgres_for_test_with_kek(
        config: Config,
        listener: TcpListener,
        role: Role,
        pool: sqlx::PgPool,
        control: sqlx::PgPool,
        host_key: [u8; 32],
        gateway_secret: &str,
        trusted_proxies: &str,
        kek: Option<Arc<dyn neha_crypto::kek::KekProvider>>,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_postgres_for_test_with_kek_and_channels(
            config,
            listener,
            role,
            pool,
            control,
            host_key,
            gateway_secret,
            trusted_proxies,
            kek,
            crate::channel::ChannelRuntimeConfig::for_test(),
        )
        .await
    }

    /// Starts one Cluster deployment node with explicit KEK and per-deployment
    /// channel configuration for integration tests.
    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    #[allow(clippy::too_many_arguments)]
    pub async fn start_postgres_for_test_with_kek_and_channels(
        config: Config,
        listener: TcpListener,
        role: Role,
        pool: sqlx::PgPool,
        control: sqlx::PgPool,
        host_key: [u8; 32],
        gateway_secret: &str,
        trusted_proxies: &str,
        kek: Option<Arc<dyn neha_crypto::kek::KekProvider>>,
        channel_config: crate::channel::ChannelRuntimeConfig,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_postgres_mode_for_test(
            neha_space::config::DeploymentMode::Cluster,
            config,
            listener,
            role,
            pool,
            control,
            host_key,
            Some((gateway_secret, trusted_proxies)),
            kek,
            channel_config,
        )
        .await
    }

    /// Starts one Standalone PostgreSQL deployment with explicit optional KEK
    /// and per-deployment channel configuration for integration tests.
    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    #[allow(clippy::too_many_arguments)]
    pub async fn start_standalone_postgres_for_test_with_channels(
        config: Config,
        listener: TcpListener,
        pool: sqlx::PgPool,
        control: sqlx::PgPool,
        host_key: [u8; 32],
        kek: Option<Arc<dyn neha_crypto::kek::KekProvider>>,
        channel_config: crate::channel::ChannelRuntimeConfig,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_postgres_mode_for_test(
            neha_space::config::DeploymentMode::Standalone,
            config,
            listener,
            Role::All,
            pool,
            control,
            host_key,
            None,
            kek,
            channel_config,
        )
        .await
    }

    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    #[allow(clippy::too_many_arguments)]
    async fn start_postgres_mode_for_test(
        deployment: neha_space::config::DeploymentMode,
        config: Config,
        listener: TcpListener,
        role: Role,
        pool: sqlx::PgPool,
        control: sqlx::PgPool,
        host_key: [u8; 32],
        cluster_proxy: Option<(&str, &str)>,
        kek: Option<Arc<dyn neha_crypto::kek::KekProvider>>,
        channel_config: crate::channel::ChannelRuntimeConfig,
    ) -> Result<RunningHosting, HostingError> {
        let pool_config = ComputePoolConfig::default();
        let workers =
            neha_space::config::WorkerPlan::from_parts(config.worker_config.clone(), false);
        let policy = DeploymentPolicy::resolve(
            deployment,
            config.multi_space,
            Some(&config.domain),
            workers.is_supervisor(),
            false,
            None,
        )
        .map_err(|error| HostingError::Message(error.to_string()))?;
        let origin = reqwest::Url::parse(&config.origin)
            .map_err(|error| HostingError::Message(format!("the deployment origin: {error}")))?;
        if deployment.is_cluster() {
            validate_cluster_single_origin_origin(deployment, config.multi_space, &origin)?;
        }
        let addr = listener.local_addr()?;
        if role != Role::Host {
            Self::check_deployment_storage(&config.storage).await?;
        }
        let proxy = match cluster_proxy {
            Some((gateway_secret, trusted_proxies)) => {
                ProxyConfig::cluster_for_test(gateway_secret, trusted_proxies)
                    .map_err(HostingError::Message)?
            }
            None => ProxyConfig::standalone_for_test(),
        };
        let node = if role == Role::Host {
            None
        } else {
            Some(
                neha_record_sql::postgres::cluster::ClusterNode::start(
                    control.clone(),
                    addr.to_string(),
                    &pool_config.compute_pool,
                )
                .await
                .map_err(|error| HostingError::Store(error.to_string()))?,
            )
        };
        let store = HostStore::open_postgres_with_control(pool.clone(), control.clone()).await?;
        store.set_subject_key(host_key);
        let space_backend: Arc<dyn neha_space::space_backend::SpaceBackend> = Arc::new(
            neha_space::space_backend::postgres::PgSpaceBackend::new(pool.clone(), control.clone()),
        );
        let mail_http = mail::build_http_client()
            .map_err(|_| HostingError::Message("the email could not be sent".to_owned()))?;
        let shared_transport = Arc::new(SharedTransport::new(policy.security.clone()).map_err(
            |error| {
                HostingError::Message(format!("the shared HTTP pools could not be built: {error}"))
            },
        )?);
        let auth = neha_space::config::AuthConfig::default();
        let external_sign_in =
            neha_host::oauth::ExternalSignIn::new(&auth, policy.security.clone())
                .map_err(HostingError::Message)?;
        let auth_state = auth_state::postgres(pool.clone());
        let passkeys = security::passkeys(&config.origin, Arc::clone(&auth_state), "host");
        let external_passkeys = config.external_origin.as_deref().and_then(|origin| {
            security::passkeys(origin, Arc::clone(&auth_state), "host-external")
        });
        let authenticators =
            neha_host::authenticator::Challenges::with_backend(Arc::clone(&auth_state), "host");
        let security = policy.security.clone();
        let env_default_space_quota = if matches!(policy.ux_mode, neha_space::config::UxMode::Multi)
        {
            1
        } else {
            0
        };
        let timers = RuntimeTimers::FOR_TEST;
        let placement = if deployment.is_cluster() {
            SpacePlacement::cluster(role, node)
        } else {
            SpacePlacement::in_process_with_node(node.expect("standalone node"))
        };
        placement.set_cluster_test_pool(pool.clone(), control.clone());
        let hosting = Arc::new(Self {
            cp: Arc::new(ControlPlane::new(ControlPlaneInit {
                policy,
                storage: config.storage.clone(),
                config,
                host_schema_version: store.schema_version(),
                store,
                space_backend,
                key: host_key,
                plugin_seed: Default::default(),
                auth_state,
                reads_shared_direct_invitations: role == Role::Space,
                auth,
                external: external_sign_in,
                passkeys,
                external_passkeys,
                authenticators,
                proxy,
                password_work: Arc::new(tokio::sync::Semaphore::new(4)),
                password_hash_params: timers.password_hash_params,
                dummy_password_hash: Arc::new(std::sync::OnceLock::new()),
                account_changes: tokio::sync::Mutex::new(()),
                mail_http,
                catalog: neha_model_client::CatalogStore::with_cache(
                    &neha::catalog::CatalogConfig::default(),
                    neha_model_client::CatalogCache::Memory,
                    security,
                ),
                env_registration_mode: neha_host::RegistrationMode::InviteOnly,
                env_default_space_quota,
                billing_support_url: None,
                account_reservations: Arc::new(neha::billing::QuotaReservations::default()),
                client_downloads: neha_host::client_downloads::ClientDownloads::default(),
                cluster_pool: neha_host::control_plane::ClusterPool::Postgres(pool.clone()),
                space_control: std::sync::Mutex::new(None),
                direct_access: std::sync::RwLock::new(None),
                desktop_ticket_path: std::sync::Mutex::new(None),
                draining: std::sync::atomic::AtomicBool::new(false),
                push_relay: std::sync::Arc::new(
                    neha_host::control_plane::push_relay::PushRelay::for_test(),
                ),
            })),
            feature_flags: Arc::new(neha::flags::FlagRuleSet::default()),
            placement,
            internal_fatal: std::sync::atomic::AtomicBool::new(false),
            desktop_local_auth: std::sync::atomic::AtomicBool::new(false),
            default_local_space_name: None,
            local_push_relay_url: None,
            spaces: tokio::sync::RwLock::new(HashMap::new()),
            background_wakes: tokio::sync::Mutex::new(HashMap::new()),
            opening: tokio::sync::Mutex::new(HashMap::new()),
            shutdowns: tokio::sync::Mutex::new(HashMap::new()),
            publish_gates: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanups: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanup_tasks: std::sync::Mutex::new(HashSet::new()),
            member_cleanup_checks: std::sync::Mutex::new(membership::MemberCleanupChecks::default()),
            in_flight_imports: std::sync::Mutex::new(HashSet::new()),
            restores: tokio::sync::Mutex::new(HashMap::new()),
            control_retries: tokio::sync::Mutex::new(std::collections::VecDeque::new()),
            directory_syncs: tokio::sync::Mutex::new(HashMap::new()),
            transfer_locks: tokio::sync::Mutex::new(HashMap::new()),
            pending_directory_syncs: std::sync::Mutex::new(BTreeSet::new()),
            directory_drift: std::sync::Mutex::new(DirectoryDriftState::default()),
            invitation_refreshes: std::sync::Mutex::new(HashSet::new()),
            default_space_lock: tokio::sync::Mutex::new(()),
            shared_transport,
            workers,
            kek,
            containerized: false,
            database_plan: neha_space::DatabasePlan::Sqlite,
            unfreeze_timeout: timers.unfreeze_timeout,
            member_provision_wait_ms: std::sync::atomic::AtomicU64::new(
                u64::try_from(timers.member_provision_wait.as_millis()).unwrap_or(u64::MAX),
            ),
            member_provision_retry: timers.member_provision_retry,
            member_provision_rewake: timers.member_provision_rewake,
            cluster_round_interval: timers.cluster_round_interval,
            compute_pool: pool_config.compute_pool,
            compute_pools: pool_config.compute_pools,
            local_compute_pools: pool_config.local_compute_pools,
            gateway_control_timeout: GATEWAY_CONTROL_TIMEOUT,
            control_retry_round_budget: control::CONTROL_RETRY_ROUND_BUDGET,
            passivation_idle: neha_space::config::DEFAULT_PASSIVATION_IDLE,
            gateway_url: std::sync::OnceLock::new(),
            host_router: std::sync::RwLock::new(None),
            channel_config,
            clock: Arc::new(neha_net::clock::SystemClock),
            #[cfg(any(test, feature = "test-support"))]
            barriers: Arc::new(DeploymentTestBarriers::default()),
            #[cfg(any(test, feature = "test-support"))]
            fast_sqlite_for_test: timers.fast_sqlite_for_test,
        });
        hosting.install_space_control();
        Box::pin(hosting.serve(listener, addr)).await
    }

    async fn prepare_operator_token(&self) -> Result<Option<String>, HostingError> {
        let single_origin = matches!(
            self.cp.policy.address_mode,
            AddressMode::SingleOrigin { .. }
        );
        let kind = if single_origin {
            neha_host::SetupTokenKind::SingleOrigin
        } else {
            neha_host::SetupTokenKind::MultiSpace
        };
        let explicit = std::env::var("NEHA_OPERATOR_TOKEN").ok();
        let state = self
            .cp
            .accounts()
            .ensure_setup_token(kind, explicit.as_deref(), false, true)
            .await?;
        let neha_host::SetupTokenState::Active { token, .. } = state else {
            return Ok(None);
        };
        if single_origin {
            return Ok(Some(format!("{}/setup#{token}", self.cp.config.origin)));
        }
        let path = self.cp.config.root.join("host").join(OPERATOR_TOKEN_FILE);
        println!(
            "Operator setup: open {}/setup and use the one-time token in {}",
            self.cp.public_origin(),
            path.display()
        );

        Ok(None)
    }

    /// Refuses a SingleOrigin Host directory that does not describe its one
    /// default Space, while allowing the empty and reserved bootstrap states.
    async fn validate_single_origin_layout(&self, initialized: bool) -> Result<(), HostingError> {
        if !self.cp.single_origin() {
            return Ok(());
        }
        let rows = self.cp.spaces().all_space_rows().await?;
        if rows.is_empty() && !initialized {
            return Ok(());
        }
        let valid = rows.len() == 1
            && rows[0].address == neha_space::config::DEFAULT_SPACE_ADDRESS
            && rows[0].deleted_at.is_none()
            && (rows[0].status == SpaceStatus::Active
                || (!initialized && rows[0].status == SpaceStatus::Creating));
        if valid {
            return Ok(());
        }
        let found = rows
            .iter()
            .map(|space| format!("{} ({})", space.address, space.status))
            .collect::<Vec<_>>()
            .join(", ");
        Err(HostingError::Message(format!(
            "invalid single-Space layout: expected exactly one active default Space; found {found}"
        )))
    }

    /// Fails closed at startup when `NEHA_ALLOW_CUSTOM_SPACE_DOMAINS` is
    /// disabled on a multi-Space deployment whose directory still has active
    /// Spaces bound to custom domains.
    async fn validate_custom_space_domains_policy(&self) -> Result<(), HostingError> {
        if self.cp.single_origin() || self.cp.policy.allow_custom_space_domains {
            return Ok(());
        }
        let count = self.cp.spaces().count_custom_host_spaces().await?;
        if count == 0 {
            return Ok(());
        }
        Err(HostingError::Message(format!(
            "{count} active Space(s) use a custom domain, but NEHA_ALLOW_CUSTOM_SPACE_DOMAINS is disabled; \
             set NEHA_ALLOW_CUSTOM_SPACE_DOMAINS=1 or clear their custom domains first"
        )))
    }
}

/// Writes the Host-published direct-invitation capability to shared auth state.
///
/// Split from [`DeploymentRuntime`] so a test can inject a failing
/// [`auth_state::AuthStateBackend`] and prove a failed publish surfaces as an
/// error rather than leaving a stale capability behind.
pub(crate) async fn publish_direct_space_invitations_capability(
    backend: &dyn auth_state::AuthStateBackend,
    enabled: bool,
) -> Result<(), auth_state::AuthStateError> {
    backend
        .put(
            "deployment_capability",
            "direct_space_invitations",
            if enabled {
                b"1".to_vec()
            } else {
                b"0".to_vec()
            },
            i64::MAX,
        )
        .await
}

#[cfg(test)]
mod pool_tests;
#[cfg(test)]
mod tests;

/// Whether the local `config.toml` supplied no Deployment plugin seed.
fn plugin_seed_is_empty(seed: &neha_space::config::DeploymentPluginSeed) -> bool {
    seed.plugins == neha::config::PluginsConfig::default()
        && seed.oauth_clients.is_empty()
        && seed.allowed_mcp_domains.is_empty()
}

#[cfg(test)]
mod plugin_seed_tests {
    use super::*;
    use neha::record::OAuthTokenAuthMethod;
    use neha_space::config::{DeploymentPluginSeed, OAuthClientConfig};

    #[test]
    fn a_config_seed_is_empty_only_when_it_names_nothing() {
        assert!(plugin_seed_is_empty(&DeploymentPluginSeed::default()));

        let mut with_source = DeploymentPluginSeed::default();
        with_source
            .plugins
            .sources
            .push("https://github.com/acme/".to_owned());
        assert!(!plugin_seed_is_empty(&with_source));

        let mut with_client = DeploymentPluginSeed::default();
        with_client.oauth_clients.push(OAuthClientConfig {
            url: "https://mcp.example.com/mcp".to_owned(),
            client_id: "client-123".to_owned(),
            client_secret: Some("seed-secret".to_owned()),
            auth_method: OAuthTokenAuthMethod::ClientSecretBasic,
            scopes: None,
            send_resource: true,
        });
        assert!(!plugin_seed_is_empty(&with_client));
    }
}

#[cfg(test)]
mod relay_visitor_tests {
    use super::relay_visitor;
    use std::net::SocketAddr;

    #[test]
    fn a_relayed_stream_never_claims_a_loopback_visitor() {
        let public: SocketAddr = "203.0.113.5:41000".parse().unwrap();
        assert_eq!(relay_visitor(Some(public)), public);
        let loopback: SocketAddr = "127.0.0.1:7337".parse().unwrap();
        let mapped: SocketAddr = "[::ffff:127.0.0.1]:7337".parse().unwrap();
        let zero: SocketAddr = "0.0.0.0:0".parse().unwrap();
        assert_eq!(relay_visitor(Some(loopback)), zero);
        assert_eq!(relay_visitor(Some(mapped)), zero);
        assert_eq!(relay_visitor(None), zero);
    }
}

#[cfg(test)]
mod desktop_local_auth_tests {
    use super::desktop_local_auth_from_value;

    #[test]
    fn only_one_enables_desktop_local_auth() {
        assert!(desktop_local_auth_from_value(Some("1")));
        for value in [Some("true"), Some("0"), Some(""), Some(" 1"), None] {
            assert!(
                !desktop_local_auth_from_value(value),
                "only the exact value 1 enables Desktop routes: {value:?}"
            );
        }
    }
}
