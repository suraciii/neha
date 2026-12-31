//! Worker lifecycle on top of the Docker Engine API.
//!
//! Every mutating operation takes a per-Computer lock and, when the Worker
//! belongs to a hosted Space, a shared Space lock; a Space-wide cleanup takes
//! the Space lock exclusively. A second operation that cannot take its lock is
//! a `409`, never a wait: the Space retries its own requests and a queued
//! operation would outlive the caller's deadline.

mod transfer;

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use neha::cluster::admission::{
    AdmissionConfig, AdmitDecision, MAX_QUEUED_SINCE_AGE, WorkerAdmissionQueue, WorkerKey,
};
use neha::cluster::{
    CapacityPressure, CapacitySnapshot, ResetState, StartWorkerRequest, WorkerImageAllowlist,
    WorkerImageError, valid_identifier,
};
use serde_json::Value;
use tokio::sync::{
    Mutex as AsyncMutex, OwnedMutexGuard, OwnedRwLockReadGuard, OwnedRwLockWriteGuard,
    RwLock as AsyncRwLock, watch,
};

use crate::bridge::LocalSpace;
use crate::config::{EgressMode, Resources, RuntimeMode, StorageBackend};
use crate::docker::{
    Docker, DockerError, DockerRequest, ImageReference, encode_component, encode_query,
    inspect_image, pull_image,
};
use crate::error::Error;
use crate::worker::{
    CreateWorker, LOCAL_OWNER_LABEL, LOCAL_OWNER_VALUE, WORKER_EGRESS_GUARD_ENV,
    WORKER_EGRESS_GUARD_LABEL, WORKER_EGRESS_GUARD_LABEL_VALUE, WORKER_IMAGE_LABEL, WORKER_RUN_ARG,
    WorkerTarget, cleanup_container_config, container_name, local_worker_filters, owner_labels,
    owns_volume, plan_worker, reset_container_config, reset_helper_filters, space_volume_filters,
    space_worker_filters, volume_name, worker_filters,
};
use crate::worker_bin::{self, WORKER_BIN_BINARY, WORKER_BIN_MOUNT, WorkerBin};
use crate::workspace;
use transfer::TransferTable;

/// How long a failed Worker image pull is reported instead of retried.
///
/// The Space retries a create on its own interval, so a pull that just failed
/// must not start again on every pass. Thirty seconds keeps the readable
/// failure in front of a waiting viewer while a transient registry failure can
/// heal.
const IMAGE_PULL_FAILURE_COOLDOWN: Duration = Duration::from_secs(30);

/// How long a guarded Worker has to finish its startup guard.
///
/// The guard resolves the Space and applies one nftables table before the
/// daemon starts. A single 300ms sample missed a guard that stalls in DNS or
/// `nft` and exits later, leaving a container the Supervisor had already
/// reported as started. The window now lasts a second and polls the container
/// throughout, so an exit during it is seen at once and the container is
/// removed instead of becoming an orphan.
pub const DEFAULT_EGRESS_GUARD_GRACE: Duration = Duration::from_secs(1);

/// How often `Supervisor::verify_egress_guard` samples the starting Worker.
pub const DEFAULT_EGRESS_GUARD_POLL: Duration = Duration::from_millis(100);

/// How often the Supervisor reconciles its active Worker set with Docker.
pub(crate) const ACTIVE_RECONCILE_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug)]
struct ResetEntry {
    state: ResetState,
    generation: u64,
}

impl Default for ResetEntry {
    fn default() -> Self {
        Self {
            state: ResetState::None,
            generation: 0,
        }
    }
}

/// What this process knows about one Worker image's background pull.
#[derive(Clone, Debug)]
enum ImagePull {
    /// One background task is pulling the image.
    Pulling {
        /// When the pull started, for the operator's log.
        started: Instant,
    },
    /// The pull finished and the engine answered with the image it holds.
    ///
    /// No id is kept: the next request inspects the image anyway, and that
    /// inspect is what the create names. The record only distinguishes "a pull
    /// just completed" from an absent image that was never pulled.
    Ready,
    /// The pull failed; a create reports this until the cooldown ends.
    Failed {
        /// The readable failure Docker or the image inspect gave.
        message: String,
        /// When the pull failed, for the retry cooldown.
        at: Instant,
    },
}

/// What a Local create learned about the Worker image before deciding.
#[derive(Debug)]
enum LocalImage {
    /// The engine holds the image; the create names this id.
    Present(String),
    /// The engine could not be inspected for another reason. A stopped Worker
    /// whose drift check still matches is reused as before; a create that
    /// needs the image reports this.
    Unreadable(Error),
}

/// The engine's image answer for one create's drift comparison.
#[derive(Clone, Copy, Debug)]
enum ImageObservation<'a> {
    /// A Local create resolved the image once; compare against this id.
    Present(&'a str),
    /// The inspect was attempted and failed; the image axis is not actionable
    /// drift, exactly as before.
    Unreadable,
    /// Nothing was observed yet; the drift check inspects the tag itself.
    Unresolved,
}

/// The Supervisor settings that do not depend on one request.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Whether this Supervisor runs in Local or Standalone mode.
    pub mode: RuntimeMode,
    /// The image used when the Space names none.
    pub image: String,
    /// The resolved Worker binary image and its read-only volume, when binary
    /// injection is enabled.
    pub worker_bin: Option<WorkerBin>,
    /// Operator-approved prefixes for Worker image overrides.
    pub image_allowlist: WorkerImageAllowlist,
    /// Whether `ensure_worker` pulls a missing Worker image automatically.
    pub pull_missing: bool,
    /// How Workspaces are stored, cleared, and mounted into Workers.
    pub storage: StorageBackend,
    /// The Docker network every Worker joins.
    pub network: String,
    /// The Standalone Worker egress policy (`None` for Local mode).
    ///
    /// `auto` starts the Worker with the netns guard; `open` keeps the
    /// unfiltered route and says so at startup; `restricted` joins only the
    /// internal network.
    pub egress: Option<EgressMode>,
    /// Entries for `host.docker.internal` inside a Local Worker.
    pub extra_hosts: Vec<String>,
    /// The port the Local bridge listens on (unused in Standalone mode).
    pub bridge_port: u16,
    /// The Space URL Standalone Workers dial (`NEHA_SPACE_URL`).
    pub space_url: Option<String>,
    /// The default deployment host in Standalone mode (`NEHA_PUBLIC_HOST`).
    pub public_host: Option<String>,
    /// The resources every Worker receives.
    pub resources: Resources,
    /// The maximum active Hosted Workers (`NEHA_MAX_ACTIVE_WORKERS`), or
    /// `None` for no hard limit.
    pub max_active: Option<usize>,
    /// The maximum Hosted Workers waiting for a slot
    /// (`NEHA_MAX_QUEUE_SIZE`); `None` derives the default from `max_active`.
    pub max_queue: Option<usize>,
}

type ComputerKey = (Option<String>, String);

/// What one accepted `start_worker` request decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartWorkerOutcome {
    /// A capacity slot was granted and the Worker is running.
    Started,
    /// No capacity slot is free; the Space should ask again after `retry_after`.
    Queued {
        /// How long the Space should wait before asking again.
        retry_after: Duration,
        /// Why the Worker waits: `capacity_limit` for this Supervisor.
        reason: String,
        /// The capacity pressure at the time of the answer.
        pressure: CapacityPressure,
    },
}

/// Releases an admitted start's in-flight slot on every exit path.
///
/// A successful start inserts its Worker into the active set before releasing
/// the in-flight slot, so the next capacity snapshot counts it. Any error,
/// panic, or cancelled request drops the guard without inserting the Worker and
/// still releases the slot.
struct StartGuard<'a> {
    supervisor: &'a Supervisor,
    key: WorkerKey,
    succeeded: bool,
}

impl<'a> StartGuard<'a> {
    fn new(supervisor: &'a Supervisor, key: WorkerKey) -> Self {
        Self {
            supervisor,
            key,
            succeeded: false,
        }
    }

    fn mark_started(&mut self) {
        self.succeeded = true;
    }
}

impl Drop for StartGuard<'_> {
    fn drop(&mut self) {
        self.supervisor
            .finish_start_attempt(&self.key, self.succeeded);
    }
}

/// The per-Space and per-Computer lifecycle lock tables.
///
/// Entries hold only a weak reference, so a Space or Computer that is not
/// currently being operated on leaves nothing behind; the next acquisition
/// prunes the entries whose guard was released. The Supervisor's `epochs`
/// high-water marks stay strongly held and are never pruned this way.
#[derive(Default)]
struct Locks {
    spaces: Mutex<HashMap<String, Weak<AsyncRwLock<()>>>>,
    computers: Mutex<HashMap<ComputerKey, Weak<AsyncMutex<()>>>>,
}

/// The locks one lifecycle operation holds until it answers.
struct Operation {
    _space: Option<OwnedRwLockReadGuard<()>>,
    _computer: OwnedMutexGuard<()>,
}

/// A reset generation whose clear runs on a background task.
///
/// The checks and the generation bump already happened; `completion` carries
/// the task's answer. Dropping the handle detaches the task instead of aborting
/// it, which is what keeps an HTTP disconnect from cancelling the clear.
pub(crate) struct StartedReset {
    pub(crate) generation: u64,
    pub(crate) completion: tokio::task::JoinHandle<Result<(), Error>>,
}

/// The reset gate a test arms, or nothing outside test builds.
#[cfg(all(test, unix))]
type ResetGate = Option<Arc<TestResetGate>>;
#[cfg(not(all(test, unix)))]
type ResetGate = ();

/// Pauses a reset after its generation is recorded, when a test armed a gate.
#[cfg(all(test, unix))]
async fn wait_for_reset_gate(gate: ResetGate) {
    if let Some(gate) = gate {
        gate.reached.notify_one();
        gate.release.notified().await;
    }
}

/// Pauses a reset after its generation is recorded, when a test armed a gate.
#[cfg(not(all(test, unix)))]
async fn wait_for_reset_gate(_gate: ResetGate) {}

/// Ends a reset generation when the background task leaves without finishing.
///
/// Every early return, panic, or task abort drops the guard, which records
/// `Failed`; only [`Self::finish`] records the outcome the body produced. The
/// guard owns its `Arc` and key so it exists before the task is spawned and
/// moves into the task future: an abort before the task's first poll drops the
/// future, and with it this guard, instead of leaving the generation
/// `Running` with no owner.
struct ResetFinishGuard {
    supervisor: Arc<Supervisor>,
    key: ComputerKey,
    generation: u64,
    finished: bool,
    // Held inside the guard so `ResetFinishGuard::drop` settles the generation
    // before Rust drops this field and releases the per-Computer lock, even if
    // the spawned task is aborted before its first poll.
    _operation: Operation,
}

impl ResetFinishGuard {
    fn new(
        supervisor: &Arc<Supervisor>,
        operation: Operation,
        computer: &str,
        space_id: Option<&str>,
        generation: u64,
    ) -> Self {
        Self {
            supervisor: Arc::clone(supervisor),
            key: (space_id.map(str::to_owned), computer.to_owned()),
            generation,
            finished: false,
            _operation: operation,
        }
    }

    fn finish(mut self, complete: bool) -> Result<(), Error> {
        self.finished = true;
        self.supervisor.finish_reset(
            &self.key.1,
            self.key.0.as_deref(),
            self.generation,
            complete,
        )
    }
}

impl Drop for ResetFinishGuard {
    fn drop(&mut self) {
        if !self.finished
            && let Err(error) = self.supervisor.finish_reset(
                &self.key.1,
                self.key.0.as_deref(),
                self.generation,
                false,
            )
        {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.worker.reset_finish_failed",
                computer_id = self.key.1,
                generation = self.generation,
                error_message = %error,
                "a background reset could not record its failure"
            );
        }
    }
}

/// What the engine holds under one Workspace volume's name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VolumeState {
    /// No volume with that name exists.
    Absent,
    /// A volume this Supervisor created for this Computer (and Space).
    Owned,
    /// A volume that belongs to anything else.
    Foreign,
}

impl Locks {
    fn computer(&self, space_id: Option<&str>, computer: &str) -> Result<Operation, Error> {
        let space = match space_id {
            Some(space_id) => {
                let gate = {
                    let mut spaces = self.spaces.lock().map_err(|_| {
                        Error::Internal("the Space lock table is poisoned".to_owned())
                    })?;
                    spaces.retain(|_, lock| lock.strong_count() > 0);
                    match spaces.get(space_id).and_then(Weak::upgrade) {
                        Some(lock) => lock,
                        None => {
                            let lock = Arc::new(AsyncRwLock::new(()));
                            spaces.insert(space_id.to_owned(), Arc::downgrade(&lock));
                            lock
                        }
                    }
                };
                Some(gate.try_read_owned().map_err(|_| {
                    Error::Conflict("a Space lifecycle cleanup is in progress".to_owned())
                })?)
            }
            None => None,
        };
        let key = (space_id.map(str::to_owned), computer.to_owned());
        let lock = {
            let mut computers = self
                .computers
                .lock()
                .map_err(|_| Error::Internal("the Computer lock table is poisoned".to_owned()))?;
            computers.retain(|_, lock| lock.strong_count() > 0);
            match computers.get(&key).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = Arc::new(AsyncMutex::new(()));
                    computers.insert(key, Arc::downgrade(&lock));
                    lock
                }
            }
        };
        let computer = lock.try_lock_owned().map_err(|_| {
            Error::Conflict("another Worker lifecycle operation is in progress".to_owned())
        })?;
        Ok(Operation {
            _space: space,
            _computer: computer,
        })
    }

    fn space_exclusive(&self, space_id: &str) -> Result<OwnedRwLockWriteGuard<()>, Error> {
        let gate = {
            let mut spaces = self
                .spaces
                .lock()
                .map_err(|_| Error::Internal("the Space lock table is poisoned".to_owned()))?;
            spaces.retain(|_, lock| lock.strong_count() > 0);
            match spaces.get(space_id).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = Arc::new(AsyncRwLock::new(()));
                    spaces.insert(space_id.to_owned(), Arc::downgrade(&lock));
                    lock
                }
            }
        };
        gate.try_write_owned().map_err(|_| {
            Error::Conflict("another Space lifecycle operation is in progress".to_owned())
        })
    }
}

/// The Docker-backed Worker lifecycle.
pub struct Supervisor {
    docker: Arc<dyn Docker>,
    settings: Settings,
    egress_guard_grace: Duration,
    egress_guard_poll: Duration,
    locks: Locks,
    resets: Mutex<HashMap<ComputerKey, ResetEntry>>,
    /// Archive and restore generations observed by this process.
    transfers: Mutex<TransferTable>,
    /// Distinguishes the background task of one accepted transfer from its
    /// replacement, cancellation, or deletion.
    transfer_tokens: AtomicU64,
    /// One background pull per Worker image, shared by every Computer.
    image_pulls: Arc<AsyncMutex<HashMap<String, ImagePull>>>,
    /// One serialization gate per image reference: an inspect and the registry
    /// decision it drives are one step, so a create can never read a stale
    /// absence after the pull published Ready, and the pull task publishes
    /// under the same gate. Entries are weak: an image no operation or pull
    /// currently holds leaves nothing behind.
    image_locks: Mutex<HashMap<String, Weak<AsyncMutex<()>>>>,
    /// The pull tasks a graceful shutdown cancels.
    image_pull_tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// Tells in-flight pulls to stop before the process exits.
    image_pull_shutdown: watch::Sender<bool>,
    /// The Hosted Workers this process observed active, keyed by Space and Computer.
    active_workers: Mutex<HashSet<WorkerKey>>,
    /// Bumped whenever `active_workers` actually changes.
    ///
    /// A reconcile records this before it lists Docker and skips its snapshot
    /// if a start or stop changed the set while the listing was in flight.
    active_generation: AtomicU64,
    /// The admission queue shared by every start request.
    admission: Mutex<WorkerAdmissionQueue>,
    registration: Arc<RwLock<Option<LocalSpace>>>,
    /// Per-Space monotonic epoch high-water marks (`None` is the unscoped Local / single-Space key).
    ///
    /// Strongly held for the Supervisor's lifetime: dropping a mark would
    /// re-admit an older zombie leader at a stale epoch.
    epochs: Mutex<HashMap<Option<String>, u64>>,
    last_epoch: AtomicU64,
    #[cfg(all(test, unix))]
    reset_gate: Mutex<Option<Arc<TestResetGate>>>,
    #[cfg(all(test, unix))]
    finish_gate: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
}

#[cfg(all(test, unix))]
pub(crate) struct TestResetGate {
    pub(crate) reached: tokio::sync::Notify,
    pub(crate) release: tokio::sync::Notify,
}

/// Pauses a reset's generation settlement until a test lets it continue.
#[cfg(all(test, unix))]
pub(crate) struct TestFinishGate {
    pub(crate) entered: std::sync::mpsc::Receiver<()>,
    pub(crate) release: std::sync::mpsc::Sender<()>,
}

impl Supervisor {
    /// Builds a Supervisor around one Docker client and one registration slot.
    ///
    /// In Local mode, the slot is shared with the bridge proxy: registering a
    /// Space makes its origin available to both the create path and the proxy
    /// at once. In Standalone mode, registration is unused.
    #[must_use]
    pub fn new(
        docker: Arc<dyn Docker>,
        settings: Settings,
        registration: Arc<RwLock<Option<LocalSpace>>>,
    ) -> Self {
        let mut admission_config = AdmissionConfig::new(settings.max_active);
        if let Some(max_queue) = settings.max_queue {
            admission_config.max_queue = max_queue;
        }
        Self {
            docker,
            settings,
            egress_guard_grace: DEFAULT_EGRESS_GUARD_GRACE,
            egress_guard_poll: DEFAULT_EGRESS_GUARD_POLL,
            locks: Locks::default(),
            resets: Mutex::new(HashMap::new()),
            transfers: Mutex::new(TransferTable::default()),
            transfer_tokens: AtomicU64::new(0),
            image_pulls: Arc::new(AsyncMutex::new(HashMap::new())),
            image_locks: Mutex::new(HashMap::new()),
            image_pull_tasks: Mutex::new(Vec::new()),
            image_pull_shutdown: watch::channel(false).0,
            active_workers: Mutex::new(HashSet::new()),
            active_generation: AtomicU64::new(0),
            admission: Mutex::new(WorkerAdmissionQueue::new(admission_config)),
            registration,
            epochs: Mutex::new(HashMap::new()),
            last_epoch: AtomicU64::new(0),
            #[cfg(all(test, unix))]
            reset_gate: Mutex::new(None),
            #[cfg(all(test, unix))]
            finish_gate: Mutex::new(None),
        }
    }

    /// Overrides the startup egress-guard grace window and poll interval.
    #[must_use]
    pub fn with_egress_guard_timings(mut self, grace: Duration, poll: Duration) -> Self {
        self.egress_guard_grace = grace;
        self.egress_guard_poll = poll;
        self
    }

    #[cfg(all(test, unix))]
    pub(crate) fn arm_reset_gate(&self) -> Arc<TestResetGate> {
        let gate = Arc::new(TestResetGate {
            reached: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
        });
        *self.reset_gate.lock().unwrap() = Some(Arc::clone(&gate));
        gate
    }

    /// Arms a pause inside the next reset generation settlement; returns the
    /// entry receiver and the release sender.
    #[cfg(all(test, unix))]
    pub(crate) fn arm_finish_gate(&self) -> TestFinishGate {
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel();
        *self.finish_gate.lock().unwrap() = Some((entered_tx, release_rx));
        TestFinishGate { entered, release }
    }

    /// Returns the runtime mode this Supervisor serves.
    #[must_use]
    pub fn mode(&self) -> RuntimeMode {
        self.settings.mode
    }

    /// Probes the Docker daemon using the negotiated API version.
    pub async fn ping_docker(&self) -> Result<(), DockerError> {
        self.docker.ping().await
    }

    /// Returns the current Space registration, when there is one.
    #[must_use]
    pub fn registration(&self) -> Arc<RwLock<Option<LocalSpace>>> {
        Arc::clone(&self.registration)
    }

    /// Records and returns where the Local bridge sends requests.
    pub fn register_space(&self, url: &str, host: &str) -> Result<(), Error> {
        if self.settings.mode != RuntimeMode::Local {
            return Err(Error::NotFound);
        }
        let space =
            LocalSpace::parse(url, host, self.settings.bridge_port).map_err(Error::BadRequest)?;
        let mut slot = self
            .registration
            .write()
            .map_err(|_| Error::Internal("the registration lock is poisoned".to_owned()))?;
        *slot = Some(space);
        drop(slot);
        tracing::info!(
            target: "neha::supervisor",
            event = "supervisor.space.registered",
            "the local Space origin is registered"
        );
        Ok(())
    }

    /// Enforces a per-Space monotonic fencing epoch and records its high-water mark.
    ///
    /// Each hosted Space — and the unscoped `None` key for Local / single-Space
    /// deployments — tracks its own high-water mark so an established Space at
    /// a higher epoch never blocks a newly created Space starting at a lower
    /// epoch.
    fn enforce_epoch(&self, space_id: Option<&str>, epoch: u64) -> Result<(), Error> {
        let mut epochs = self
            .epochs
            .lock()
            .map_err(|_| Error::Internal("the epoch table is poisoned".to_owned()))?;
        match epochs.entry(space_id.map(str::to_owned)) {
            Entry::Occupied(mut entry) => {
                let current = *entry.get();
                if epoch < current {
                    return Err(Error::Conflict(format!(
                        "epoch {epoch} is older than the recorded epoch {current}"
                    )));
                }
                *entry.get_mut() = epoch;
            }
            Entry::Vacant(entry) => {
                entry.insert(epoch);
            }
        }
        drop(epochs);
        self.last_epoch.fetch_max(epoch, Ordering::SeqCst);
        tracing::debug!(
            target: "neha::supervisor",
            event = "supervisor.epoch",
            space_id = space_id.unwrap_or(""),
            epoch,
            "the Space sent an epoch"
        );
        Ok(())
    }

    /// Returns the highest epoch this process has seen.
    #[must_use]
    pub fn last_epoch(&self) -> u64 {
        self.last_epoch.load(Ordering::SeqCst)
    }

    fn lock_active_workers(&self) -> std::sync::MutexGuard<'_, HashSet<WorkerKey>> {
        self.active_workers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_admission(&self) -> std::sync::MutexGuard<'_, WorkerAdmissionQueue> {
        self.admission
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Returns how many Hosted Workers this Supervisor currently counts active.
    #[must_use]
    pub fn observed_active(&self) -> usize {
        self.lock_active_workers().len()
    }

    /// Returns this Supervisor's live Hosted Worker capacity.
    ///
    /// Docker has no cluster-unschedulable state, so pressure follows the
    /// active count, limit, and queue only.
    #[must_use]
    pub fn capacity_snapshot(&self) -> CapacitySnapshot {
        let now = Instant::now();
        // Both locks are taken in the active-set -> admission order so the
        // count handed to the state machine matches the set it describes.
        let active = self.lock_active_workers();
        let observed = active.len();
        let snapshot;
        let (interactive, unattended);
        {
            let mut admission = self.lock_admission();
            snapshot = admission.snapshot(observed, false, now);
            (interactive, unattended) = admission.queue_depths(now);
        }
        drop(active);
        neha_telemetry::metrics::install().supervisor_capacity(
            snapshot.active,
            snapshot.limit,
            interactive,
            unattended,
        );
        snapshot
    }

    /// Ends one admitted start: records the active Worker on success and
    /// releases the in-flight slot on every exit path.
    ///
    /// The active set and the admission queue change under one `active ->
    /// admission` lock order, so an observer never sees the same Worker as
    /// both active and in flight.
    fn finish_start_attempt(&self, key: &WorkerKey, succeeded: bool) {
        let mut active = self.lock_active_workers();
        if succeeded && active.insert(key.clone()) {
            self.active_generation.fetch_add(1, Ordering::AcqRel);
        }
        let observed = active.len();
        self.lock_admission()
            .finish_in_flight(key, observed, Instant::now());
    }

    /// Forgets a stopped Worker and releases any admission state it held.
    fn worker_stopped(&self, key: &WorkerKey) {
        let mut active = self.lock_active_workers();
        if active.remove(key) {
            self.active_generation.fetch_add(1, Ordering::AcqRel);
        }
        let observed = active.len();
        self.lock_admission()
            .on_worker_stopped(key, observed, Instant::now());
    }

    /// Drops a stale active entry for a Worker Docker reports not running.
    ///
    /// The inspect is authoritative for this Worker: a dead entry from a
    /// crashed container must neither make a fresh start look like an
    /// idempotent "already active" success nor keep holding a slot until the
    /// next reconcile. Only an active-set change touches admission state, so a
    /// queued Worker that was never active keeps its fair place.
    fn forget_stale_active(&self, key: &WorkerKey) {
        let mut active = self.lock_active_workers();
        if active.remove(key) {
            self.active_generation.fetch_add(1, Ordering::AcqRel);
            let observed = active.len();
            self.lock_admission()
                .on_worker_stopped(key, observed, Instant::now());
        }
    }

    /// Lists the Workers of this Supervisor's mode that Docker reports active.
    ///
    /// `running` and `restarting` Workers occupy a slot. A `created` container
    /// has not started and consumes no Worker resources: a queued start that
    /// the Space cancels before admission must not strand a slot, and the
    /// in-flight guard covers the start window itself. The filter is scoped to
    /// this deployment's ownership
    /// marker, so a Local Supervisor and a containerized deployment that share
    /// one engine never count each other's Workers.
    async fn list_active_workers(&self) -> Result<HashSet<WorkerKey>, Error> {
        let filters = worker_filters(self.settings.mode);
        let query = serde_json::to_string(&filters)
            .map_err(|error| Error::Internal(format!("the label filter is not JSON: {error}")))?;
        let path = format!("/containers/json?all=1&filters={}", encode_query(&query));
        let list = self.docker.call(DockerRequest::get(path)).await?;
        let Some(containers) = list.as_array() else {
            return Err(Error::Docker(
                "Docker returned no container list".to_owned(),
            ));
        };
        let mut active = HashSet::new();
        for container in containers {
            let state = container
                .get("State")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !matches!(state, "running" | "restarting") {
                continue;
            }
            if let Some(key) = worker_key_from_labels(container.get("Labels"), self.settings.mode) {
                active.insert(key);
            }
        }
        Ok(active)
    }

    /// Reconciles the active Worker set with Docker.
    ///
    /// A failed listing keeps the previous set, so a transient daemon error
    /// cannot make the Supervisor under-count active Workers and over-admit. A
    /// successful listing replaces the set: a vanished container releases its
    /// slot and promotes the next queued Worker, and a newly observed active
    /// container enters the set (clearing any stale queued state for it).
    ///
    /// A listing is only applied when no start or stop changed the active set
    /// while Docker was being listed; otherwise the previous set is kept so
    /// the reconcile cannot erase a Worker that started during the listing.
    /// Keys with an in-flight start are left to admission: the in-flight slot
    /// already counts the Worker, so observing its running container must not
    /// add a second slot. The locks are always taken in the `active ->
    /// admission` order and never held across an `.await`.
    pub async fn sync_active_workers(&self) {
        let generation_before = self.active_generation.load(Ordering::Acquire);
        let observed = match self.list_active_workers().await {
            Ok(observed) => observed,
            Err(error) => {
                tracing::warn!(
                    target: "neha::supervisor",
                    event = "supervisor.workers.reconcile_failed",
                    error_message = %error,
                    "the active Worker set could not be reconciled with Docker; keeping the previous set"
                );
                return;
            }
        };
        let now = Instant::now();
        let mut current = self.lock_active_workers();
        if self.active_generation.load(Ordering::Acquire) != generation_before {
            tracing::debug!(
                target: "neha::supervisor",
                event = "supervisor.workers.reconcile_skipped",
                "the active Worker set changed while Docker was listed; keeping the current set"
            );
            return;
        }
        let mut admission = self.lock_admission();
        let observed: HashSet<WorkerKey> = observed
            .into_iter()
            .filter(|key| !admission.is_in_flight(key))
            .collect();
        let changed: Vec<WorkerKey> = current.symmetric_difference(&observed).cloned().collect();
        if changed.is_empty() {
            return;
        }
        *current = observed;
        self.active_generation.fetch_add(1, Ordering::AcqRel);
        let active = current.len();
        for key in &changed {
            admission.on_worker_stopped(key, active, now);
        }
    }

    /// Reconciles active Workers every `interval` until shutdown is requested.
    pub(crate) async fn reconcile_active_workers(
        self: Arc<Self>,
        mut shutdown: watch::Receiver<bool>,
        interval: Duration,
    ) {
        let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                () = wait_for_shutdown(&mut shutdown) => break,
                _ = ticker.tick() => self.sync_active_workers().await,
            }
        }
    }

    /// Cancels every in-flight Worker image pull.
    ///
    /// A first pull of the Worker image can take minutes and holds no
    /// per-Computer lock, so nothing else would stop it when the Supervisor
    /// shuts down. Startup calls this after both listeners drain and before it
    /// stops Local Workers; the tasks are aborted so a pull hung on Docker's
    /// stream cannot outlive the process.
    pub async fn shutdown(&self) {
        self.image_pull_shutdown.send_replace(true);
        let tasks: Vec<tokio::task::JoinHandle<()>> = {
            let mut tasks = self
                .image_pull_tasks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *tasks)
        };
        for task in &tasks {
            task.abort();
        }
        for task in tasks {
            let _ = task.await;
        }
        self.image_pulls.lock().await.clear();
    }

    /// Ensures the Computer's Worker exists and returns its container id.
    pub async fn ensure_worker(
        &self,
        request: CreateWorker<'_>,
        epoch: u64,
    ) -> Result<String, Error> {
        let _operation = self.locks.computer(request.space_id, request.computer)?;
        let mut plan = match self.settings.mode {
            RuntimeMode::Local => {
                // Validate the request before reporting the unregistered state:
                // a malformed create stays a 400 even while the Space is still
                // starting, matching the Standalone contract.
                let registration = self
                    .registration
                    .read()
                    .map_err(|_| Error::Internal("the registration lock is poisoned".to_owned()))?
                    .clone();
                let target = match &registration {
                    Some(space) => self.local_target(space),
                    None => self.unregistered_target(),
                };
                let plan = plan_worker(&request, &target)?;
                if registration.is_none() {
                    return Err(Error::Unregistered);
                }
                plan
            }
            RuntimeMode::Standalone => {
                let target = self.standalone_target();
                plan_worker(&request, &target)?
            }
        };
        self.enforce_epoch(request.space_id, epoch)?;
        let key = WorkerKey::new(request.space_id, request.computer);
        let mut existing = self
            .find_worker_info(request.computer, request.space_id)
            .await?;
        // A running Worker is never replaced, so it needs no local image: it
        // keeps serving whatever image it was created from. Resolving the
        // image first would fail a create for a Worker that needs nothing and
        // could start a pull no container is waiting for.
        if existing.as_ref().is_some_and(worker_running) {
            // An already-running Worker from an image without the guard would
            // already be serving unguarded; refuse to keep handing it work
            // instead of silently retrying an unsafe lifecycle.
            let info = existing
                .as_ref()
                .expect("a worker that reports running exists");
            let mut recreate = false;
            if self.egress_guard() {
                if !self.injects_worker_bin() {
                    self.ensure_egress_guard_image(container_image(info)?)
                        .await?;
                }
                // `open -> auto` keeps the running container created under the
                // old mode. Its image may now carry the guard label, but the
                // container's own environment decides whether the image's
                // entry point installs the guard: a container without
                // `NEHA_WORKER_EGRESS_GUARD=1` never ran it. Reusing it would
                // silently serve the Space's traffic unguarded.
                recreate = !worker_has_egress_guard(info);
            }
            if let Some(worker_bin) = &self.settings.worker_bin {
                recreate |= !worker_has_injected_binary(info, &worker_bin.volume);
            }
            if recreate {
                let id = container_id(
                    existing
                        .as_ref()
                        .expect("a worker that reports running exists"),
                )?;
                self.remove_container(&id).await?;
                // The running Worker occupied a slot; releasing it promotes
                // whoever waited behind it and keeps the pressure current.
                self.worker_stopped(&key);
                tracing::warn!(
                    target: "neha::supervisor",
                    event = "supervisor.worker.running_recreated",
                    computer_id = request.computer,
                    space_id = request.space_id.unwrap_or(""),
                    "a running Worker without the required egress guard or injected Worker binary was stopped and is being recreated"
                );
                existing = None;
            }
            if let Some(running) = &existing {
                if self.settings.mode == RuntimeMode::Standalone {
                    self.prepare_standalone_workspace(
                        request.workspace,
                        request.space_id,
                        request.computer,
                    )
                    .await?;
                }
                return container_id(running);
            }
        }
        // A missing Worker image is pulled by a background task whenever
        // `pull_missing` is enabled (Local or Standalone). A pull of the
        // 1.83 GB image takes far longer than the Space's HTTP timeout, so the
        // create answers `503 image_pulling` and never creates, removes, or
        // replaces anything while the pull runs.
        // An unreadable inspect cannot prove the image is missing. A stopped
        // Worker whose drift check still matches is reused exactly as before;
        // a create that needs the image reports the failure. The plan keeps
        // the reference until the create, so the drift check compares the same
        // tag it always did and only the create names the id.
        let mut unreadable_image = None;
        let pulled_image_id = if self.settings.pull_missing {
            match self.resolve_image_id(&plan.config.image).await {
                Ok(LocalImage::Present(image_id)) => Some(image_id),
                Ok(LocalImage::Unreadable(error)) => {
                    if existing.is_none() {
                        return Err(error);
                    }
                    unreadable_image = Some(error);
                    None
                }
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        // The Worker the plan replaces, once a stopped Worker with drift was
        // found. A running Worker was already answered above.
        let mut replaced = None;
        if let Some(existing) = &existing {
            let id = container_id(existing)?;
            let observation = match (&pulled_image_id, unreadable_image.is_some()) {
                (Some(image_id), _) => ImageObservation::Present(image_id),
                (None, true) => ImageObservation::Unreadable,
                (None, false) => ImageObservation::Unresolved,
            };
            if !self.worker_drift(existing, &plan, observation).await {
                if self.settings.mode == RuntimeMode::Standalone {
                    self.prepare_standalone_workspace(
                        request.workspace,
                        request.space_id,
                        request.computer,
                    )
                    .await?;
                }
                return Ok(id);
            }
            if let Some(error) = unreadable_image {
                // The Worker needs replacing, and an unreadable image means
                // the replacement cannot be verified.
                return Err(error);
            }
            replaced = Some(id);
        }
        match pulled_image_id {
            Some(image_id) => plan.config.image = image_id,
            // Injection inspects the image before creating the Worker. Name
            // the resolved immutable id in the create too, so a tag that
            // moves after the inspect cannot bypass that check.
            None if self.injects_worker_bin() => {
                let reference = plan.config.image.clone();
                match self.worker_image_id(&reference).await? {
                    Some(image_id) => plan.config.image = image_id,
                    None => {
                        return Err(Error::Docker(format!(
                            "the Worker image {reference:?} is not available; pull it before \
                             creating the Worker"
                        )));
                    }
                }
            }
            None => {}
        }
        // A business image may declare volumes that Docker would create as
        // anonymous mounts, including below /opt/neha/bin, or labels that
        // collide with Supervisor ownership. Refuse that image before
        // creating or replacing anything.
        if self.injects_worker_bin() {
            self.ensure_injected_image(&plan.config.image).await?;
        }
        // The guard is the Worker image's entry point. Refuse an image that
        // predates it before creating anything (and before removing a drifted
        // Worker): such a container would run unguarded.
        if self.egress_guard() && !self.injects_worker_bin() {
            self.ensure_egress_guard_image(&plan.config.image).await?;
        }
        // Prepare the Workspace BEFORE removing a stopped drifted container so
        // a foreign volume or symlinked Workspace refuses without deleting the
        // existing Worker.
        match &self.settings.storage {
            StorageBackend::PerComputerVolume { .. } => {
                let volume = plan.volume.as_deref().ok_or_else(|| {
                    Error::Internal("Local Worker plan carried no Workspace volume".to_owned())
                })?;
                self.ensure_volume(volume, request.computer, request.space_id)
                    .await?;
            }
            StorageBackend::HostBind { .. } | StorageBackend::SharedVolumeSubpath { .. } => {
                self.prepare_standalone_workspace(
                    request.workspace,
                    request.space_id,
                    request.computer,
                )
                .await?;
            }
        }
        if let Some(id) = replaced {
            self.remove_container(&id).await?;
            // A stale active entry for the stopped Worker must not keep a slot
            // after its container is replaced.
            self.forget_stale_active(&key);
            tracing::info!(
                target: "neha::supervisor",
                event = "supervisor.worker.recreated",
                computer_id = request.computer,
                space_id = request.space_id.unwrap_or(""),
                "a stopped Worker whose configuration changed was replaced"
            );
        }
        let path = format!(
            "/containers/create?name={}",
            encode_component(&plan.container)
        );
        let body = serde_json::to_value(&plan.config)
            .map_err(|error| Error::Internal(format!("the Worker config is not JSON: {error}")))?;
        let created = self
            .docker
            .call(DockerRequest::post(path).json(body))
            .await?;
        created
            .get("Id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| Error::Docker("Docker did not return a container id".to_owned()))
    }

    /// Starts a Computer's existing Worker.
    ///
    /// In Standalone `auto` mode the Worker runs a startup network guard
    /// before its daemon. A Worker that exits during the guard's grace failed
    /// closed: the Supervisor removes it and reports the failure, so the Space
    /// retries a fresh create instead of an unguarded Worker.
    pub async fn start_worker(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<StartWorkerOutcome, Error> {
        self.start_worker_with_request(computer, space_id, epoch, &StartWorkerRequest::default())
            .await
    }

    /// Starts a Computer's existing Worker under Hosted Worker admission.
    ///
    /// Admission runs after the Worker and reset state are confirmed and
    /// before Docker is asked to start anything. An admitted start holds an
    /// in-flight slot until it returns; a queued start records the demand and
    /// reports `retry_after` without touching Docker.
    pub async fn start_worker_with_request(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        request: &StartWorkerRequest,
    ) -> Result<StartWorkerOutcome, Error> {
        let _operation = self.locks.computer(space_id, computer)?;
        self.enforce_epoch(space_id, epoch)?;
        let (state, _) = self.reset_snapshot(computer, space_id)?;
        if matches!(state, ResetState::Running | ResetState::Failed) {
            return Err(Error::Conflict(
                "a reset is running or failed; retry the reset before start".to_owned(),
            ));
        }
        self.ensure_transfer_allows_lifecycle(computer, space_id)
            .await?;
        let Some(info) = self.find_worker_info(computer, space_id).await? else {
            return Err(Error::Docker("no such worker".to_owned()));
        };
        self.ensure_allowed_worker_image(&info).await?;
        let id = container_id(&info)?;
        let key = WorkerKey::new(space_id, computer);
        let running = info.pointer("/State/Running").and_then(Value::as_bool) == Some(true);
        if !running {
            // Docker's inspect is authoritative: a crashed container's stale
            // active entry must not make this fresh start look like an
            // idempotent "already active" success or keep holding a slot.
            self.forget_stale_active(&key);
        }
        let now = Instant::now();
        let queued_since = queued_since_instant(request.queued_since_ms, unix_now_ms(), now);
        // Lock the active set before admission so the observed count and the
        // slot decision cannot interleave with another start finishing.
        let decision = {
            let active = self.lock_active_workers();
            let already_active = running || active.contains(&key);
            let observed_active = active.len();
            self.lock_admission().try_admit(
                key.clone(),
                already_active,
                request.priority,
                request.fair_key.as_deref(),
                queued_since,
                observed_active,
                now,
            )
        };
        let mut guard = match decision {
            AdmitDecision::Allow => StartGuard::new(self, key.clone()),
            AdmitDecision::Queued {
                retry_after,
                pressure,
            } => {
                return Ok(StartWorkerOutcome::Queued {
                    retry_after,
                    reason: "capacity_limit".to_owned(),
                    pressure,
                });
            }
            AdmitDecision::QueueFull { .. } => {
                neha_telemetry::metrics::install().supervisor_queue_rejection();
                return Err(Error::CapacityExhausted);
            }
        };
        if let Some(since) = queued_since {
            neha_telemetry::metrics::install()
                .supervisor_queue_wait(now.saturating_duration_since(since).as_secs_f64());
        }
        // A running Worker installed its guard when it started; starting it
        // again is a Docker no-op, and there is nothing to verify.
        if running {
            if self.egress_guard() {
                if !self.injects_worker_bin() {
                    self.ensure_egress_guard_image(container_image(&info)?)
                        .await?;
                }
                if !worker_has_egress_guard(&info) {
                    // `open -> auto`: the running container was created
                    // without the guard variable, so its entry point never
                    // installed the policy. Remove it; the Space's retry
                    // creates a guarded Worker instead of reusing this one.
                    self.remove_container(&id).await?;
                    self.worker_stopped(&key);
                    return Err(Error::Docker(
                        "the running Worker was created without the egress guard; it was removed \
                         so the next create starts a guarded Worker"
                            .to_owned(),
                    ));
                }
            }
            if let Some(worker_bin) = &self.settings.worker_bin
                && !worker_has_injected_binary(&info, &worker_bin.volume)
            {
                self.remove_container(&id).await?;
                self.worker_stopped(&key);
                return Err(Error::Docker(
                    "the running Worker was not created with the injected Worker binary; it was \
                     removed so the next create uses it"
                        .to_owned(),
                ));
            }
            guard.mark_started();
            return Ok(StartWorkerOutcome::Started);
        }
        if self.egress_guard() {
            if !self.injects_worker_bin() {
                self.ensure_egress_guard_image(container_image(&info)?)
                    .await?;
            }
            if !worker_has_egress_guard(&info) {
                // A stopped Worker created under `open` never installed the
                // guard, so starting it now would serve unguarded. Remove it;
                // the Space's retry creates a guarded Worker instead.
                self.remove_container(&id).await?;
                self.worker_stopped(&key);
                return Err(Error::Docker(
                    "the stopped Worker was created without the egress guard; it was removed so \
                     the next create starts a guarded Worker"
                        .to_owned(),
                ));
            }
        }
        if let Some(worker_bin) = &self.settings.worker_bin
            && !worker_has_injected_binary(&info, &worker_bin.volume)
        {
            self.remove_container(&id).await?;
            self.worker_stopped(&key);
            return Err(Error::Docker(
                "the stopped Worker was not created with the injected Worker binary; it was \
                 removed so the next create uses it"
                    .to_owned(),
            ));
        }
        self.container_action(&id, "start").await?;
        if self.egress_guard()
            && let Err(error) = self.verify_egress_guard(computer, space_id, &id).await
        {
            // A failed guard removes the container, so it occupies no slot.
            self.worker_stopped(&key);
            return Err(error);
        }
        guard.mark_started();
        Ok(StartWorkerOutcome::Started)
    }

    /// Whether Workers start through the `auto` egress guard.
    fn egress_guard(&self) -> bool {
        self.settings.mode == RuntimeMode::Standalone
            && self.settings.egress == Some(EgressMode::Auto)
    }

    /// Whether Workers run the binary injected from `NEHA_WORKER_BIN_IMAGE`.
    fn injects_worker_bin(&self) -> bool {
        self.settings.worker_bin.is_some()
    }

    /// Re-enforces the Worker image allowlist before a Worker starts.
    ///
    /// Containers created by this Supervisor record the validated reference in
    /// [`WORKER_IMAGE_LABEL`], even when `Config.Image` holds a resolved
    /// `sha256:` ID. Legacy containers without that label fall back to
    /// `Config.Image` and, when `Config.Image` is absent or a resolved ID,
    /// allow only containers whose immutable image ID still matches the
    /// Supervisor's default image.
    async fn ensure_allowed_worker_image(&self, info: &Value) -> Result<(), Error> {
        if let Some(recorded) = info
            .pointer("/Config/Labels")
            .and_then(|labels| labels.get(WORKER_IMAGE_LABEL))
            .and_then(Value::as_str)
        {
            return self
                .settings
                .image_allowlist
                .check(&self.settings.image, Some(recorded))
                .map_err(|error| Error::BadRequest(error.to_string()));
        }
        let config_image = info
            .pointer("/Config/Image")
            .and_then(Value::as_str)
            .filter(|image| !image.is_empty());
        if let Some(image) = config_image
            && self
                .settings
                .image_allowlist
                .check(&self.settings.image, Some(image))
                .is_ok()
        {
            return Ok(());
        }
        let resolved_id_config = config_image.is_none()
            || config_image == info.get("Image").and_then(Value::as_str)
            || config_image.is_some_and(|image| image.starts_with("sha256:"));
        if resolved_id_config
            && let Ok(image_id) = container_image(info)
            && self
                .worker_image_id(&self.settings.image)
                .await
                .ok()
                .flatten()
                .as_deref()
                == Some(image_id)
        {
            return Ok(());
        }
        Err(Error::BadRequest(WorkerImageError::NotAllowed.to_string()))
    }

    /// Refuses an image that cannot run the `auto` egress guard.
    ///
    /// The guard lives in the Worker image's entry point. An image built
    /// before the guard — or a mismatched tag — ignores
    /// `NEHA_WORKER_EGRESS_GUARD` and would serve unguarded even though the
    /// container was created as root with the guard capabilities. The image
    /// label is the enforced part of "Supervisor and Worker images ship as one
    /// version": without it the Supervisor fails the create or start with a
    /// clear `502` instead of starting an unguarded Worker.
    async fn ensure_egress_guard_image(&self, image: &str) -> Result<(), Error> {
        if image.is_empty() {
            return Err(Error::Docker(
                "the Worker has no image to run the egress guard; Supervisor and Worker images \
                 must ship the same version"
                    .to_owned(),
            ));
        }
        let inspected = self
            .docker
            .call(DockerRequest::get(format!(
                "/images/{}/json",
                encode_component(image)
            )))
            .await;
        let info = inspected.map_err(|error| {
            Error::Docker(format!(
                "the auto Worker image {image:?} is not available ({error}); the Supervisor and \
                 Worker images must ship the same version"
            ))
        })?;
        let labelled = info
            .pointer("/Config/Labels")
            .and_then(|labels| labels.get(WORKER_EGRESS_GUARD_LABEL))
            .and_then(Value::as_str)
            == Some(WORKER_EGRESS_GUARD_LABEL_VALUE);
        if !labelled {
            return Err(Error::Docker(format!(
                "the auto Worker image {image:?} does not carry the \
                 {WORKER_EGRESS_GUARD_LABEL}={WORKER_EGRESS_GUARD_LABEL_VALUE} egress-guard label; \
                 the Supervisor and Worker images must ship the same version"
            )));
        }
        Ok(())
    }

    /// Refuses a Worker image whose declared volumes or labels would hide an
    /// injected mount or confuse Supervisor ownership.
    async fn ensure_injected_image(&self, image: &str) -> Result<(), Error> {
        let info = self
            .docker
            .call(DockerRequest::get(format!(
                "/images/{}/json",
                encode_component(image)
            )))
            .await
            .map_err(|error| {
                Error::Docker(format!(
                    "the Worker image {image:?} could not be inspected for volume declarations: {error}"
                ))
            })?;
        if let Some(path) = worker_bin::conflicting_image_volume(&info) {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.worker_bin.image_volume_refused",
                image = %image,
                path = %path,
                "the Worker image declares a volume that conflicts with an injected mount"
            );
            return Err(Error::Docker(format!(
                "the Worker image {image:?} declares a volume at {path:?} that would shadow the \
                 injected Worker binary or Workspace mount"
            )));
        }
        if let Some(label) = worker_bin::conflicting_image_label(&info) {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.worker_bin.image_label_refused",
                image = %image,
                label = %label,
                "the Worker image declares a Supervisor-owned label"
            );
            return Err(Error::Docker(format!(
                "the Worker image {image:?} declares the Supervisor-owned label {label:?}"
            )));
        }
        Ok(())
    }

    /// Waits out the guard's grace and refuses a Worker that failed it.
    ///
    /// The guard is the image's entry point: an nft, resolution, or
    /// privilege-drop failure exits the container before the daemon starts.
    /// The Supervisor removes that container, so the Space's retry starts from
    /// a fresh create rather than an unguarded Worker.
    async fn verify_egress_guard(
        &self,
        computer: &str,
        space_id: Option<&str>,
        id: &str,
    ) -> Result<(), Error> {
        // Sample the starting container throughout the grace instead of once
        // at its end. A guard that is slow to resolve or to install its rules
        // exits later than one sample would notice; polling sees that exit
        // while the Supervisor still owns the start, and the failure path
        // removes the container. A Worker still running at the deadline passed.
        let deadline = tokio::time::Instant::now() + self.egress_guard_grace;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Ok(());
            }
            tokio::time::sleep(self.egress_guard_poll.min(remaining)).await;
            let Some(info) = self.find_worker_info(computer, space_id).await? else {
                return Err(Error::Docker(
                    "the Worker egress guard removed the container".to_owned(),
                ));
            };
            if info.pointer("/State/Running").and_then(Value::as_bool) == Some(true) {
                if tokio::time::Instant::now() >= deadline {
                    return Ok(());
                }
                continue;
            }
            return self.fail_egress_guard(computer, space_id, id, &info).await;
        }
    }

    /// Removes a Worker whose startup guard failed and reports the failure.
    async fn fail_egress_guard(
        &self,
        computer: &str,
        space_id: Option<&str>,
        id: &str,
        info: &Value,
    ) -> Result<(), Error> {
        let exit = info
            .pointer("/State/ExitCode")
            .and_then(Value::as_i64)
            .unwrap_or_default();
        self.remove_container(id).await?;
        tracing::warn!(
            target: "neha::supervisor",
            event = "supervisor.worker.egress_guard_failed",
            computer_id = computer,
            space_id = space_id.unwrap_or(""),
            exit_code = exit,
            "the Worker egress guard failed; the unguarded Worker was removed"
        );
        Err(Error::Docker(format!(
            "the Worker egress guard failed (container exit status {exit}); the unguarded Worker was removed"
        )))
    }

    /// Stops a Computer's Worker.
    pub async fn stop_worker(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<(), Error> {
        let _operation = self.locks.computer(space_id, computer)?;
        self.enforce_epoch(space_id, epoch)?;
        let id = self.worker_id(computer, space_id).await?;
        self.stop_container(&id).await.map_err(Error::from)?;
        self.worker_stopped(&WorkerKey::new(space_id, computer));
        Ok(())
    }

    /// Starts a reset and returns its generation.
    ///
    /// The checks that decide whether a reset may start — the per-Computer
    /// lock, the epoch, the Worker's running state, and the generation — run
    /// synchronously with the caller. The clear itself runs on a background
    /// task that keeps the lock until it finishes, so a cancelled HTTP request
    /// or a caller that stops waiting cannot abandon a half-cleared Workspace
    /// or leave the generation `Running` forever.
    pub(crate) async fn start_reset_worker(
        self: &Arc<Self>,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<StartedReset, Error> {
        let operation = self.locks.computer(space_id, computer)?;
        self.enforce_epoch(space_id, epoch)?;
        let existing = self.find_worker_info(computer, space_id).await?;
        if let Some(info) = &existing
            && info.pointer("/State/Running").and_then(Value::as_bool) == Some(true)
        {
            return Err(Error::Conflict("stop the Worker before reset".to_owned()));
        }
        self.ensure_transfer_allows_lifecycle(computer, space_id)
            .await?;
        let generation = self.begin_reset(computer, space_id)?;
        // The guard owns the per-Computer lock before the task is spawned and
        // moves into the task future, so even a task aborted before its first
        // poll settles the generation before releasing the lock.
        let finish = ResetFinishGuard::new(self, operation, computer, space_id, generation);
        #[cfg(all(test, unix))]
        let gate = self.reset_gate.lock().unwrap().take();
        #[cfg(not(all(test, unix)))]
        let gate = ();
        let supervisor = Arc::clone(self);
        let computer = computer.to_owned();
        let space_id = space_id.map(str::to_owned);
        let completion = tokio::spawn(async move {
            supervisor
                .run_worker_reset(&computer, space_id.as_deref(), existing, gate, finish)
                .await
        });
        Ok(StartedReset {
            generation,
            completion,
        })
    }

    /// Clears one reset generation on the background task.
    ///
    /// [`ResetFinishGuard`] holds the per-Computer lock and records `Failed`
    /// on any exit that does not reach the end — an error, a panic, or an
    /// abort — and `Complete` only after the body succeeded.
    async fn run_worker_reset(
        &self,
        computer: &str,
        space_id: Option<&str>,
        existing: Option<Value>,
        gate: ResetGate,
        finish: ResetFinishGuard,
    ) -> Result<(), Error> {
        let generation = finish.generation;
        wait_for_reset_gate(gate).await;
        let result = match &self.settings.storage {
            StorageBackend::PerComputerVolume { volume_prefix } => {
                let volume = volume_name(volume_prefix, space_id, computer);
                match &existing {
                    Some(info) => {
                        let image = info
                            .pointer("/Config/Image")
                            .and_then(Value::as_str)
                            .unwrap_or(&self.settings.image);
                        // The helper mounts the volume to clear it, so it must
                        // be this Computer's own Workspace. A same-named
                        // foreign volume is left untouched and the reset fails
                        // instead of clearing its data.
                        match self.volume_state(&volume, computer, space_id).await {
                            Ok(VolumeState::Foreign) => Err(foreign_volume(&volume)),
                            Ok(VolumeState::Owned) => {
                                self.clear_workspace(computer, space_id, &volume, image)
                                    .await
                            }
                            Ok(VolumeState::Absent) => {
                                self.recreate_volume(&volume, computer, space_id).await
                            }
                            Err(error) => Err(error),
                        }
                    }
                    // A reset for a Computer that was never provisioned has
                    // no container and no volume. Creating the volume here
                    // would provision an empty machine the Space never asked
                    // for, so the reset completes cleanly without side
                    // effects.
                    None => match self.volume_state(&volume, computer, space_id).await {
                        Ok(VolumeState::Foreign) => Err(foreign_volume(&volume)),
                        Ok(VolumeState::Owned) => {
                            self.recreate_volume(&volume, computer, space_id).await
                        }
                        Ok(VolumeState::Absent) => Ok(()),
                        // A failed query is this reset's failure: the state
                        // below records it as Failed so a Space polling the
                        // generation sees the end instead of waiting forever.
                        Err(error) => Err(error),
                    },
                }
            }
            StorageBackend::HostBind {
                workspaces_dir,
                spaces_dir,
                ..
            }
            | StorageBackend::SharedVolumeSubpath {
                workspaces_dir,
                spaces_dir,
                ..
            } => {
                self.reset_standalone_workspace(
                    workspaces_dir.clone(),
                    spaces_dir.clone(),
                    computer,
                    space_id,
                )
                .await
            }
        };
        finish.finish(result.is_ok())?;
        result?;
        tracing::info!(
            target: "neha::supervisor",
            event = "supervisor.worker.reset",
            computer_id = computer,
            generation,
            "a Worker Workspace was reset"
        );
        Ok(())
    }

    /// Clears a stopped Computer's Workspace and returns the generation.
    ///
    /// The clear runs on a background task; this awaits that task's answer so
    /// callers that can wait keep the synchronous contract. Dropping this
    /// future detaches the task instead of cancelling it.
    pub async fn reset_worker(
        self: &Arc<Self>,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<u64, Error> {
        let started = self.start_reset_worker(computer, space_id, epoch).await?;
        let generation = started.generation;
        match started.completion.await {
            Ok(result) => result?,
            Err(error) => {
                return Err(Error::Internal(format!(
                    "the reset task did not finish: {error}"
                )));
            }
        }
        Ok(generation)
    }

    /// Returns the last reset state and generation for one Computer.
    pub fn reset_status(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(ResetState, u64), Error> {
        self.reset_snapshot(computer, space_id)
    }

    /// Removes a Computer's Worker and Workspace.
    ///
    /// Returns whether a container existed; the Space treats `404` as success.
    pub async fn delete_worker(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<bool, Error> {
        let _operation = self.locks.computer(space_id, computer)?;
        self.enforce_epoch(space_id, epoch)?;
        self.remove_transfers_for_computer(computer, space_id)
            .await?;
        let key = WorkerKey::new(space_id, computer);
        let existing = self.find_worker_info(computer, space_id).await?;
        if let Some(info) = &existing {
            let id = container_id(info)?;
            self.remove_container(&id).await?;
            self.worker_stopped(&key);
        }
        match &self.settings.storage {
            StorageBackend::PerComputerVolume { volume_prefix } => {
                let volume = volume_name(volume_prefix, space_id, computer);
                // A same-named volume this Supervisor did not create belongs to
                // another deployment (or to the user) and survives deletion.
                if self.volume_state(&volume, computer, space_id).await? == VolumeState::Owned {
                    // A reset helper left by a crashed or interrupted reset
                    // still holds the volume; Docker would refuse the delete
                    // with `409 volume is in use` forever.
                    self.remove_orphan_reset_containers(Some(computer), space_id)
                        .await?;
                    self.remove_volume(&volume).await?;
                }
            }
            StorageBackend::HostBind {
                workspaces_dir,
                spaces_dir,
                ..
            }
            | StorageBackend::SharedVolumeSubpath {
                workspaces_dir,
                spaces_dir,
                ..
            } => {
                self.remove_standalone_workspace(
                    workspaces_dir.clone(),
                    spaces_dir.clone(),
                    computer,
                    space_id,
                )
                .await?;
            }
        }
        self.forget_reset(computer, space_id)?;
        if existing.is_none() {
            self.worker_stopped(&key);
        }
        Ok(existing.is_some())
    }

    /// Removes every Worker of one Space, keeping or clearing their Workspaces.
    pub async fn delete_space_workers(
        &self,
        space_id: &str,
        keep_data: bool,
        epoch: u64,
    ) -> Result<(), Error> {
        if !valid_identifier(space_id) {
            return Err(Error::BadRequest("space is not an identifier".to_owned()));
        }
        let _space = self.locks.space_exclusive(space_id)?;
        self.enforce_epoch(Some(space_id), epoch)?;
        self.remove_transfers_for_space(space_id).await?;
        let filters = space_worker_filters(self.settings.mode, space_id);
        let query = serde_json::to_string(&filters)
            .map_err(|error| Error::Internal(format!("the label filter is not JSON: {error}")))?;
        let path = format!("/containers/json?all=1&filters={}", encode_query(&query));
        let list = self.docker.call(DockerRequest::get(path)).await?;
        let Some(containers) = list.as_array() else {
            return Err(Error::Docker(
                "Docker returned no container list".to_owned(),
            ));
        };
        let mut listed_keys = HashSet::new();
        for container in containers {
            // Standalone mode must never stop or delete a Local Supervisor's
            // container sharing the same Docker engine.
            if self.settings.mode == RuntimeMode::Standalone
                && container
                    .get("Labels")
                    .and_then(|labels| labels.get(LOCAL_OWNER_LABEL))
                    .is_some()
            {
                continue;
            }
            if let Some(key) = worker_key_from_labels(container.get("Labels"), self.settings.mode) {
                listed_keys.insert(key);
            }
            let id = container
                .get("Id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| Error::Docker("Docker returned no container id".to_owned()))?;
            // A Worker that already stopped answers 304, which is not a failure;
            // one that disappeared between the list and the stop is gone.
            if let Err(error) = self.stop_container(id).await
                && !error.is_not_found()
            {
                return Err(error.into());
            }
            self.remove_container(id).await?;
        }
        if !keep_data {
            match &self.settings.storage {
                StorageBackend::PerComputerVolume { .. } => {
                    // Remove every helper of the Space before its volumes are
                    // deleted: a helper holding one of them makes Docker
                    // answer `409 volume is in use` and locks the Space out.
                    self.remove_orphan_reset_containers(None, Some(space_id))
                        .await?;
                    for volume in self.space_volumes(space_id).await? {
                        self.remove_volume(&volume).await?;
                    }
                }
                StorageBackend::HostBind { spaces_dir, .. }
                | StorageBackend::SharedVolumeSubpath { spaces_dir, .. } => {
                    self.remove_standalone_space_workspaces(spaces_dir.clone(), space_id)
                        .await?;
                }
            }
            self.forget_space_resets(space_id)?;
        }
        // The Space's Workers are gone: release every active key and every
        // queued request the listing named, then promote whatever ordered
        // behind them.
        {
            let mut active = self.lock_active_workers();
            let mut keys = HashSet::new();
            let before = active.len();
            active.retain(|key| {
                if key.space_id() == Some(space_id) {
                    keys.insert(key.clone());
                    false
                } else {
                    true
                }
            });
            if active.len() != before {
                self.active_generation.fetch_add(1, Ordering::AcqRel);
            }
            keys.extend(listed_keys);
            if !keys.is_empty() {
                let observed = active.len();
                let now = Instant::now();
                let mut admission = self.lock_admission();
                for key in &keys {
                    admission.on_worker_stopped(key, observed, now);
                }
            }
        }
        tracing::info!(
            target: "neha::supervisor",
            event = "supervisor.space.workers.deleted",
            space_id,
            keep_data,
            "a Space's Workers were deleted"
        );
        Ok(())
    }

    /// Stops every Worker this Supervisor started, keeping volumes.
    ///
    /// The Space and this Supervisor exit together. A Worker left running
    /// would keep retrying a bridge that is gone after the desktop has reported
    /// its local service stopped. The list is filtered on this Supervisor's
    /// ownership marker, so Workers of a containerized deployment that shares
    /// the machine and the engine — with or without `neha.space_id` — are left
    /// alone.
    pub async fn stop_local_workers(&self) -> Result<usize, Error> {
        let filters = local_worker_filters();
        let query = serde_json::to_string(&filters)
            .map_err(|error| Error::Internal(format!("the label filter is not JSON: {error}")))?;
        let path = format!("/containers/json?all=1&filters={}", encode_query(&query));
        let list = self.docker.call(DockerRequest::get(path)).await?;
        let Some(containers) = list.as_array() else {
            return Err(Error::Docker(
                "Docker returned no container list".to_owned(),
            ));
        };
        let mut stopped = 0;
        for container in containers {
            if container.get("State").and_then(Value::as_str) != Some("running") {
                continue;
            }
            let id = container
                .get("Id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| Error::Docker("Docker returned no container id".to_owned()))?;
            match self.stop_container(id).await {
                Ok(_) => stopped += 1,
                Err(error) if error.is_not_found() => {}
                Err(error) => tracing::warn!(
                    target: "neha::supervisor",
                    event = "supervisor.worker.stop_failed",
                    container_id = id,
                    error_message = %error,
                    "a local Worker could not be stopped on shutdown"
                ),
            }
        }
        Ok(stopped)
    }

    fn local_target(&self, registration: &LocalSpace) -> WorkerTarget {
        WorkerTarget {
            mode: RuntimeMode::Local,
            image: self.settings.image.clone(),
            image_allowlist: self.settings.image_allowlist.clone(),
            worker_bin_volume: self
                .settings
                .worker_bin
                .as_ref()
                .map(|worker_bin| worker_bin.volume.clone()),
            storage: self.settings.storage.clone(),
            network: self.settings.network.clone(),
            extra_hosts: self.settings.extra_hosts.clone(),
            space_url: registration.url.clone(),
            worker_host: registration.host.clone(),
            public_base: Some("localhost".to_owned()),
            egress_guard: false,
            resources: self.settings.resources,
        }
    }

    fn standalone_target(&self) -> WorkerTarget {
        WorkerTarget {
            mode: RuntimeMode::Standalone,
            image: self.settings.image.clone(),
            image_allowlist: self.settings.image_allowlist.clone(),
            worker_bin_volume: self
                .settings
                .worker_bin
                .as_ref()
                .map(|worker_bin| worker_bin.volume.clone()),
            storage: self.settings.storage.clone(),
            network: self.settings.network.clone(),
            extra_hosts: Vec::new(),
            space_url: self
                .settings
                .space_url
                .clone()
                .unwrap_or_else(|| crate::config::DEFAULT_SPACE_URL.to_owned()),
            worker_host: self.settings.public_host.clone().unwrap_or_default(),
            public_base: self.settings.public_host.clone(),
            egress_guard: matches!(self.settings.egress, Some(EgressMode::Auto)),
            resources: self.settings.resources,
        }
    }

    /// A plan input for validation while no Local Space has registered yet.
    ///
    /// The plan is discarded before any Docker call; only the request's own
    /// validation runs, so a malformed create is a `400`, not a `503`.
    fn unregistered_target(&self) -> WorkerTarget {
        WorkerTarget {
            mode: RuntimeMode::Local,
            image: self.settings.image.clone(),
            image_allowlist: self.settings.image_allowlist.clone(),
            worker_bin_volume: self
                .settings
                .worker_bin
                .as_ref()
                .map(|worker_bin| worker_bin.volume.clone()),
            storage: self.settings.storage.clone(),
            network: self.settings.network.clone(),
            extra_hosts: self.settings.extra_hosts.clone(),
            space_url: String::new(),
            worker_host: String::new(),
            public_base: Some("localhost".to_owned()),
            egress_guard: false,
            resources: self.settings.resources,
        }
    }

    async fn prepare_standalone_workspace(
        &self,
        workspace: &str,
        space_id: Option<&str>,
        computer: &str,
    ) -> Result<(), Error> {
        let (workspaces_dir, spaces_dir) = match &self.settings.storage {
            StorageBackend::HostBind {
                workspaces_dir,
                spaces_dir,
                ..
            }
            | StorageBackend::SharedVolumeSubpath {
                workspaces_dir,
                spaces_dir,
                ..
            } => (workspaces_dir.clone(), spaces_dir.clone()),
            StorageBackend::PerComputerVolume { .. } => return Ok(()),
        };
        let workspace = workspace.to_owned();
        let space_id = space_id.map(str::to_owned);
        let computer = computer.to_owned();
        tokio::task::spawn_blocking(move || {
            workspace::prepare_workspace(
                &workspaces_dir,
                &spaces_dir,
                &workspace,
                space_id.as_deref(),
                &computer,
            )
        })
        .await
        .map_err(|error| Error::Internal(format!("workspace prepare task failed: {error}")))?
    }

    async fn reset_standalone_workspace(
        &self,
        workspaces_dir: PathBuf,
        spaces_dir: PathBuf,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        let computer = computer.to_owned();
        let space_id = space_id.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            workspace::reset_workspace(&workspaces_dir, &spaces_dir, &computer, space_id.as_deref())
        })
        .await
        .map_err(|error| Error::Internal(format!("workspace reset task failed: {error}")))?
    }

    async fn remove_standalone_workspace(
        &self,
        workspaces_dir: PathBuf,
        spaces_dir: PathBuf,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        let computer = computer.to_owned();
        let space_id = space_id.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            workspace::remove_workspace(
                &workspaces_dir,
                &spaces_dir,
                &computer,
                space_id.as_deref(),
            )
        })
        .await
        .map_err(|error| Error::Internal(format!("workspace remove task failed: {error}")))?
    }

    async fn remove_standalone_space_workspaces(
        &self,
        spaces_dir: PathBuf,
        space_id: &str,
    ) -> Result<(), Error> {
        let space_id = space_id.to_owned();
        tokio::task::spawn_blocking(move || {
            workspace::remove_space_workspaces(&spaces_dir, &space_id)
        })
        .await
        .map_err(|error| Error::Internal(format!("space workspace remove task failed: {error}")))?
    }

    async fn find_worker_info(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<Option<Value>, Error> {
        let path = format!(
            "/containers/{}/json",
            encode_component(&container_name(computer))
        );
        let info = match self.docker.call(DockerRequest::get(path)).await {
            Ok(info) => info,
            Err(error) if error.is_not_found() => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if !info.is_object() {
            return Err(Error::Docker(
                "Docker returned no container details".to_owned(),
            ));
        }
        self.check_worker_ownership(&info, computer, space_id)?;
        Ok(Some(info))
    }

    fn check_worker_ownership(
        &self,
        info: &Value,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        let labels = info.pointer("/Config/Labels");
        let label = |name: &str| {
            labels
                .and_then(|labels| labels.get(name))
                .and_then(Value::as_str)
        };
        if label("neha.worker") != Some("1") {
            return Err(Error::BadRequest(
                "container is not a Neha worker".to_owned(),
            ));
        }
        match self.settings.mode {
            RuntimeMode::Local => {
                if label(LOCAL_OWNER_LABEL) != Some(LOCAL_OWNER_VALUE) {
                    return Err(Error::BadRequest(
                        "container was not created by this Supervisor".to_owned(),
                    ));
                }
            }
            RuntimeMode::Standalone => {
                if label(LOCAL_OWNER_LABEL).is_some() {
                    return Err(Error::Conflict(
                        "container belongs to a local Supervisor".to_owned(),
                    ));
                }
            }
        }
        if label("neha.computer") != Some(computer) {
            return Err(Error::BadRequest(
                "worker container belongs to another Computer".to_owned(),
            ));
        }
        match space_id {
            None => {
                if label("neha.space_id").is_some() {
                    return Err(Error::BadRequest(
                        "worker container belongs to a hosted Space".to_owned(),
                    ));
                }
            }
            Some(space_id) => {
                if label("neha.space_id") != Some(space_id) {
                    return Err(Error::BadRequest(
                        "worker container belongs to another Space".to_owned(),
                    ));
                }
            }
        }
        Ok(())
    }

    async fn worker_id(&self, computer: &str, space_id: Option<&str>) -> Result<String, Error> {
        let Some(info) = self.find_worker_info(computer, space_id).await? else {
            return Err(Error::Docker("no such worker".to_owned()));
        };
        container_id(&info)
    }

    /// Starts a Worker container (start-only).
    ///
    /// A start has no graceful window to shorten, so it carries no query. A
    /// stop is not a plain action: it must carry the graceful-stop timeout
    /// through [`Self::stop_container`] so it stays inside the Space's HTTP
    /// budget.
    async fn container_action(&self, id: &str, action: &str) -> Result<(), Error> {
        self.docker
            .call(DockerRequest::post(format!(
                "/containers/{}/{action}",
                encode_component(id)
            )))
            .await?;
        Ok(())
    }

    /// Stops one Worker with an explicit graceful-stop timeout.
    ///
    /// Docker's default stop wait is 10s, the same budget as the Space's HTTP
    /// client, so a stop on a busy engine can time out client-side while the
    /// container keeps stopping. The Space then clears `provisioned` and
    /// creates again before the old container is gone, which answers `409` and
    /// stalls its serial reconcile loop. The Worker exits on `SIGTERM` within
    /// milliseconds and its desktop teardown is bounded at 1s, so `t=3` leaves
    /// room for that teardown and makes Docker's `SIGKILL` the backstop well
    /// inside the client budget. Every stop goes through this helper, so the
    /// timeout cannot drift between call sites.
    async fn stop_container(&self, id: &str) -> Result<(), DockerError> {
        self.docker
            .call(DockerRequest::post(format!(
                "/containers/{}/stop?t=3",
                encode_component(id)
            )))
            .await?;
        Ok(())
    }

    async fn remove_container(&self, id: &str) -> Result<(), Error> {
        crate::docker::remove_container(self.docker.as_ref(), id)
            .await
            .map_err(Error::from)
    }

    /// Creates one Workspace volume and verifies the volume Docker returned.
    ///
    /// `/volumes/create` returns a same-named volume unchanged when another
    /// caller wins the race, so the response is checked with the same
    /// ownership test as an inspect: a volume this Supervisor did not create
    /// for this Computer (and Space) is a name collision, never a Workspace to
    /// mount. The foreign volume is left untouched.
    async fn create_owned_volume(
        &self,
        volume: &str,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        let body = serde_json::json!({
            "Name": volume,
            "Labels": owner_labels(RuntimeMode::Local, computer, space_id),
        });
        let created = self
            .docker
            .call(DockerRequest::post("/volumes/create").json(body))
            .await?;
        if !owns_volume(&created, computer, space_id) {
            return Err(foreign_volume(volume));
        }
        Ok(())
    }

    /// Ensures the Computer's Workspace volume exists and is its own.
    ///
    /// Docker's volume create returns a same-named volume unchanged, so the
    /// existing volume is inspected first. A volume this Supervisor did not
    /// create for this Computer (and Space) is a name collision, never a
    /// Workspace to mount: the create answers `409` and leaves it untouched.
    async fn ensure_volume(
        &self,
        volume: &str,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        match self.volume_state(volume, computer, space_id).await? {
            VolumeState::Owned => Ok(()),
            VolumeState::Foreign => Err(foreign_volume(volume)),
            VolumeState::Absent => self.create_owned_volume(volume, computer, space_id).await,
        }
    }

    /// Resolves one Worker image id, starting one background pull when the
    /// image is absent.
    ///
    /// The Space's Supervisor client gives up after ten seconds; a first pull
    /// of the Worker image takes minutes. A pull therefore never runs under
    /// the per-Computer lock in either Local or Standalone mode: the request
    /// that finds the image missing starts one process-wide pull (shared by
    /// every Computer that needs that image) and answers `503` with
    /// [`Error::ImagePulling`]. Later requests reuse the pull and answer the
    /// same way until the image is present or the pull fails. A present
    /// image's id, not the tag, is what the create names. An inspect that
    /// fails for another reason is neither absence nor presence, so it starts
    /// no pull.
    ///
    /// The inspect and the registry transition it drives run under one
    /// per-image gate. Without that, a slow inspect could observe the image
    /// missing while the pull task published Ready, and then turn a successful
    /// pull into a reported failure; the same gate also keeps a create from
    /// removing a Pulling slot a live task still owns.
    async fn resolve_image_id(&self, image: &str) -> Result<LocalImage, Error> {
        let reference =
            ImageReference::parse(image).map_err(|error| Error::BadRequest(error.to_string()))?;
        let key = reference.inspect_name();
        let decision = self.image_lock(&key);
        let decision_guard = decision.lock().await;
        match inspect_image(self.docker.as_ref(), &reference).await {
            Ok(Some(image_id)) => {
                // A create that sees the image needs only its id. The registry
                // slot belongs to the pull task that started it: rewriting or
                // removing it here could let a later absent inspect start a
                // second task for the same key while the first is still
                // streaming.
                return Ok(LocalImage::Present(image_id));
            }
            Err(error) => {
                // An unreadable inspect is not proof that the image is
                // missing, so it starts no pull. While one is already running
                // the create still waits for it.
                let pulling = matches!(
                    self.image_pulls.lock().await.get(&key),
                    Some(ImagePull::Pulling { .. })
                );
                return if pulling {
                    Err(Error::ImagePulling)
                } else {
                    Ok(LocalImage::Unreadable(error.into()))
                };
            }
            Ok(None) => {}
        }
        let mut pulls = self.image_pulls.lock().await;
        match pulls.get(&key).cloned() {
            Some(ImagePull::Pulling { started }) => {
                tracing::debug!(
                    target: "neha::supervisor",
                    event = "supervisor.image.pulling",
                    image = %key,
                    elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    "the Worker image is already being pulled"
                );
                return Err(Error::ImagePulling);
            }
            Some(ImagePull::Failed { message, at })
                if at.elapsed() < IMAGE_PULL_FAILURE_COOLDOWN =>
            {
                drop(pulls);
                return Err(Error::ImagePullFailed(message));
            }
            // A Ready slot means a pull completed and its task is done. If the
            // engine no longer has the image (a pruned tag), this is a new
            // missing image, not a failed pull: replace the slot with one new
            // pull and report the wait, exactly like a never-pulled image.
            Some(ImagePull::Ready) | Some(ImagePull::Failed { .. }) | None => {}
        }
        pulls.insert(
            key,
            ImagePull::Pulling {
                started: Instant::now(),
            },
        );
        drop(pulls);
        drop(decision_guard);
        self.spawn_image_pull(reference, decision);
        Err(Error::ImagePulling)
    }

    /// Returns the serialization gate for one image reference.
    fn image_lock(&self, key: &str) -> Arc<AsyncMutex<()>> {
        let mut locks = self
            .image_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        locks.retain(|_, lock| lock.strong_count() > 0);
        match locks.get(key).and_then(Weak::upgrade) {
            Some(lock) => lock,
            None => {
                let lock = Arc::new(AsyncMutex::new(()));
                locks.insert(key.to_owned(), Arc::downgrade(&lock));
                lock
            }
        }
    }

    /// Starts one background pull and records its completion in the registry.
    ///
    /// The task holds only `Arc` handles, never `&self`: the per-Computer lock
    /// that found the image missing is released before the request answers,
    /// and the task is cancelled by [`Self::shutdown`] when the Supervisor
    /// stops. It publishes under the per-image gate so a create's inspect and
    /// decision never interleave with the transition.
    fn spawn_image_pull(&self, reference: ImageReference, decision: Arc<AsyncMutex<()>>) {
        let docker = Arc::clone(&self.docker);
        let pulls = Arc::clone(&self.image_pulls);
        let mut shutdown = self.image_pull_shutdown.subscribe();
        let key = reference.inspect_name();
        let task = tokio::spawn(async move {
            tracing::info!(
                target: "neha::supervisor",
                event = "supervisor.image.pull",
                image = %key,
                "the Worker image is not present; pulling it in the background"
            );
            let pulled = tokio::select! {
                result = pull_image(docker.as_ref(), &reference) => result,
                () = wait_for_shutdown(&mut shutdown) => return,
            };
            let _publication = decision.lock().await;
            // A finished pull stream is not proof that the engine holds the
            // reference, so the publication inspects again. An image that is
            // present is Ready even when the stream itself reported an error:
            // another path may have completed the download first. A failure is
            // logged as a bounded classification, because a log line outlives
            // the authenticated create answer while a registry body can carry
            // a signed blob URL; the readable detail stays in `ImagePull::Failed`.
            let state = match inspect_image(docker.as_ref(), &reference).await {
                Ok(Some(image_id)) => {
                    tracing::info!(
                        target: "neha::supervisor",
                        event = "supervisor.image.pulled",
                        image = %key,
                        image_id = %image_id,
                        "the Worker image was pulled in the background"
                    );
                    ImagePull::Ready
                }
                Ok(None) => {
                    let (message, reason) = match &pulled {
                        Ok(()) => (still_missing_image_message(&reference), "still_missing"),
                        Err(error) => (error.to_string(), "stream_failed"),
                    };
                    tracing::warn!(
                        target: "neha::supervisor",
                        event = "supervisor.image.pull_failed",
                        image = %key,
                        reason,
                        "the background Worker image pull failed"
                    );
                    ImagePull::Failed {
                        message,
                        at: Instant::now(),
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        target: "neha::supervisor",
                        event = "supervisor.image.pull_failed",
                        image = %key,
                        reason = "inspect_failed",
                        "the background Worker image pull failed"
                    );
                    ImagePull::Failed {
                        message: error.to_string(),
                        at: Instant::now(),
                    }
                }
            };
            // Only this task's own Pulling slot may be published into. If the
            // slot is gone or belongs to another state, this task lost
            // ownership and must not overwrite a newer pull.
            let mut pulls = pulls.lock().await;
            if matches!(pulls.get(&key), Some(ImagePull::Pulling { .. })) {
                pulls.insert(key, state);
            }
        });
        let mut tasks = self
            .image_pull_tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // One pull per image reference is normally enough for a process; this
        // keeps a restart of a failed pull from accumulating finished tasks.
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
    }

    /// Lists the Workspace volumes one Space owns, by their label.
    async fn space_volumes(&self, space_id: &str) -> Result<Vec<String>, Error> {
        let filters = space_volume_filters(space_id);
        let query = serde_json::to_string(&filters)
            .map_err(|error| Error::Internal(format!("the label filter is not JSON: {error}")))?;
        let path = format!("/volumes?filters={}", encode_query(&query));
        let value = self.docker.call(DockerRequest::get(path)).await?;
        let Some(volumes) = value.get("Volumes").and_then(Value::as_array) else {
            return Err(Error::Docker("Docker returned no volume list".to_owned()));
        };
        volumes
            .iter()
            .map(|volume| {
                volume
                    .get("Name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| Error::Docker("Docker returned no volume name".to_owned()))
            })
            .collect()
    }

    /// The state of the named Workspace volume on the engine.
    ///
    /// Ownership is decided from the volume's labels, the one rule every
    /// single-volume path shares: this Supervisor's marker, the Computer, and
    /// the Space (when the Worker belongs to one).
    async fn volume_state(
        &self,
        volume: &str,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<VolumeState, Error> {
        let path = format!("/volumes/{}", encode_component(volume));
        let info = match self.docker.call(DockerRequest::get(path)).await {
            Ok(info) => info,
            Err(error) if error.is_not_found() => return Ok(VolumeState::Absent),
            Err(error) => return Err(error.into()),
        };
        if !info.is_object() {
            return Err(Error::Docker(
                "Docker returned no volume details".to_owned(),
            ));
        }
        Ok(if owns_volume(&info, computer, space_id) {
            VolumeState::Owned
        } else {
            VolumeState::Foreign
        })
    }

    async fn remove_volume(&self, volume: &str) -> Result<(), Error> {
        match self
            .docker
            .call(DockerRequest::delete(format!(
                "/volumes/{}?force=1",
                encode_component(volume)
            )))
            .await
        {
            Ok(_) => Ok(()),
            Err(error) if error.is_not_found() => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Removes reset helper containers this Supervisor left behind for one
    /// Computer, or for every Computer of one Space when `computer` is `None`.
    ///
    /// A helper mounts the Workspace volume while it clears it. A Supervisor
    /// crash or an aborted helper can leave one behind, after which Docker
    /// refuses to remove the volume with `409 volume is in use` forever. The
    /// list is scoped by the helper's own labels and the deployment mode, so
    /// another Computer's, Space's, or deployment's helper is never removed.
    async fn remove_orphan_reset_containers(
        &self,
        computer: Option<&str>,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        let filters = reset_helper_filters(self.settings.mode, computer, space_id);
        let query = serde_json::to_string(&filters)
            .map_err(|error| Error::Internal(format!("the label filter is not JSON: {error}")))?;
        let path = format!("/containers/json?all=1&filters={}", encode_query(&query));
        let list = self.docker.call(DockerRequest::get(path)).await?;
        let Some(containers) = list.as_array() else {
            return Err(Error::Docker(
                "Docker returned no container list".to_owned(),
            ));
        };
        for container in containers {
            // Standalone mode must never remove a Local Supervisor's helper
            // sharing the same Docker engine, even when it names the same
            // Computer and Space.
            if self.settings.mode == RuntimeMode::Standalone
                && container
                    .get("Labels")
                    .and_then(|labels| labels.get(LOCAL_OWNER_LABEL))
                    .is_some()
            {
                continue;
            }
            // An unscoped Computer (Local, or a hosted Space-less Worker) never
            // owns a hosted Space's helper even when the Computer id matches.
            if space_id.is_none()
                && container
                    .get("Labels")
                    .and_then(|labels| labels.get("neha.space_id"))
                    .is_some()
            {
                continue;
            }
            let id = container
                .get("Id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| Error::Docker("Docker returned no container id".to_owned()))?;
            self.remove_container(id).await?;
        }
        Ok(())
    }

    /// Clears a Workspace by mounting it in a short-lived helper container.
    ///
    /// A stopped Worker still holds the volume, so Docker refuses to remove it;
    /// the helper is the only way to empty the mount without deleting the
    /// container's identity.
    async fn clear_workspace(
        &self,
        computer: &str,
        space_id: Option<&str>,
        volume: &str,
        image: &str,
    ) -> Result<(), Error> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let name = format!("neha-worker-reset-{computer}-{nanos}");
        let path = format!("/containers/create?name={}", encode_component(&name));
        let body = match &self.settings.worker_bin {
            Some(worker_bin) => cleanup_container_config(
                self.settings.mode,
                computer,
                space_id,
                &worker_bin.image,
                volume,
            ),
            None => reset_container_config(self.settings.mode, computer, space_id, image, volume),
        };
        let created = self
            .docker
            .call(DockerRequest::post(path).json(body))
            .await?;
        let id = created
            .get("Id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| Error::Docker("Docker did not return a container id".to_owned()))?
            .to_owned();
        // A cancelled or panicking clear must not leave the helper holding the
        // Workspace volume; the guard removes it on any early exit.
        let mut helper = ResetHelperGuard::new(Arc::clone(&self.docker), &id);
        let result = match self
            .docker
            .call(DockerRequest::post(format!(
                "/containers/{}/start",
                encode_component(&id)
            )))
            .await
        {
            Ok(_) => self.wait_for_container(&id).await,
            Err(error) => Err(error.into()),
        };
        // The Supervisor removes the helper after reading its exit status; one
        // that never started is removed here too, so a retry does not collide
        // with its name.
        if self.remove_container(&id).await.is_ok() {
            helper.defuse();
        }
        result
    }

    async fn wait_for_container(&self, id: &str) -> Result<(), Error> {
        let status = crate::docker::wait_container(self.docker.as_ref(), id).await?;
        if status == 0 {
            Ok(())
        } else {
            Err(Error::Docker(format!(
                "the Workspace reset helper exited with status {status}"
            )))
        }
    }

    /// Recreates a volume that no container holds, which clears its contents.
    ///
    /// A reset before the first Worker exists has no container to mount the
    /// volume in; removing and recreating the volume is the same empty
    /// Workspace without pulling an image. The volume is checked for ownership
    /// first: a same-named foreign volume is never removed, and the reset fails
    /// instead of reporting an empty Workspace it did not clear.
    async fn recreate_volume(
        &self,
        volume: &str,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        match self.volume_state(volume, computer, space_id).await? {
            VolumeState::Foreign => return Err(foreign_volume(volume)),
            VolumeState::Owned => {
                self.remove_orphan_reset_containers(Some(computer), space_id)
                    .await?;
                self.remove_volume(volume).await?;
            }
            VolumeState::Absent => {}
        }
        self.create_owned_volume(volume, computer, space_id).await
    }

    /// Whether a Worker's immutable configuration differs from the plan.
    ///
    /// Docker cannot change a container's image, user, environment, mounts,
    /// binds, hardening flags, resource limits, network, or `/etc/hosts`
    /// entries after create. Every value a Worker needs on its next start is
    /// compared so a changed token, egress network, bind/subpath mount, image,
    /// resource limit, or security setting rebuilds a stopped Worker instead of
    /// reusing a stale container. The image axis uses the one observation the
    /// caller already made; a Local create never re-inspects the tag here.
    async fn worker_drift(
        &self,
        info: &Value,
        plan: &crate::worker::WorkerPlan,
        image: ImageObservation<'_>,
    ) -> bool {
        match image {
            // One Local create already observed the image; compare against
            // that same id. Re-inspecting the tag here could see a pruned or
            // moved tag and delete the old Worker for a replacement that then
            // fails.
            ImageObservation::Present(image_id) => {
                if info.get("Image").and_then(Value::as_str) != Some(image_id) {
                    return true;
                }
            }
            // An unreadable inspect is not actionable drift.
            ImageObservation::Unreadable => {}
            ImageObservation::Unresolved => match self.worker_image_id(&plan.config.image).await {
                // A tag that now names another image cannot be reused.
                Ok(Some(wanted))
                    if info.get("Image").and_then(Value::as_str) != Some(wanted.as_str()) =>
                {
                    return true;
                }
                // When `pull_missing` is enabled, the missing image is pulled
                // and rebuilt; when disabled, keep the existing working
                // container rather than deleting it with no replacement.
                Ok(None) => return self.settings.pull_missing,
                // Without pulling, an unreadable image inspect is not
                // actionable drift.
                Err(_) if !self.settings.pull_missing => return false,
                Ok(Some(_)) | Err(_) => {}
            },
        }
        let config = info.get("Config");
        let wanted = &plan.config;
        if !same_worker_environment(config.and_then(|config| config.get("Env")), &wanted.env) {
            return true;
        }
        if config
            .and_then(|config| config.get("WorkingDir"))
            .and_then(Value::as_str)
            != Some(wanted.working_dir.as_str())
        {
            return true;
        }
        if config
            .and_then(|config| config.get("User"))
            .and_then(Value::as_str)
            != Some(wanted.user.as_str())
        {
            return true;
        }
        if !same_optional_command(
            config.and_then(|config| config.get("Entrypoint")),
            wanted.entrypoint.as_ref(),
        ) || !same_optional_command(
            config.and_then(|config| config.get("Cmd")),
            wanted.cmd.as_ref(),
        ) {
            return true;
        }
        if let Some(healthcheck) = &wanted.healthcheck
            && !same_optional_command(
                config.and_then(|config| config.pointer("/Healthcheck/Test")),
                Some(&healthcheck.test),
            )
        {
            return true;
        }
        let host = info.get("HostConfig");
        match (&wanted.host_config.binds, &wanted.host_config.mounts) {
            (Some(wanted_binds), None) => {
                if !same_string_set(host.and_then(|host| host.get("Binds")), wanted_binds) {
                    return true;
                }
                if !empty_mount_list(host.and_then(|host| host.get("Mounts"))) {
                    return true;
                }
            }
            (None, Some(wanted_mounts)) => {
                if !same_string_set(host.and_then(|host| host.get("Binds")), &[]) {
                    return true;
                }
                if !same_mounts(info, wanted_mounts) {
                    return true;
                }
            }
            (Some(wanted_binds), Some(wanted_mounts)) => {
                if !same_string_set(host.and_then(|host| host.get("Binds")), wanted_binds)
                    || !same_mounts(info, wanted_mounts)
                {
                    return true;
                }
            }
            _ => return true,
        }
        let resources = self.settings.resources;
        if [
            ("Memory", resources.memory_bytes),
            ("NanoCpus", resources.nano_cpus),
            ("PidsLimit", resources.pids_limit),
            ("ShmSize", resources.shm_bytes),
        ]
        .into_iter()
        .any(|(name, expected)| {
            host.and_then(|host| host.get(name)).and_then(Value::as_i64) != Some(expected)
        }) {
            return true;
        }
        if host
            .and_then(|host| host.get("NetworkMode"))
            .and_then(Value::as_str)
            != Some(wanted.host_config.network_mode.as_str())
        {
            return true;
        }
        if !same_string_set(
            host.and_then(|host| host.get("ExtraHosts")),
            &wanted.host_config.extra_hosts,
        ) {
            return true;
        }
        if host
            .and_then(|host| host.get("ReadonlyRootfs"))
            .and_then(Value::as_bool)
            != Some(wanted.host_config.readonly_rootfs)
        {
            return true;
        }
        if host
            .and_then(|host| host.get("Privileged"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            return true;
        }
        if !same_string_set(
            host.and_then(|host| host.get("CapAdd")),
            &wanted.host_config.cap_add,
        ) {
            return true;
        }
        if !same_string_set(
            host.and_then(|host| host.get("CapDrop")),
            &wanted.host_config.cap_drop,
        ) {
            return true;
        }
        if !same_string_set(
            host.and_then(|host| host.get("SecurityOpt")),
            &wanted.host_config.security_opt,
        ) {
            return true;
        }
        if !same_tmpfs_map(
            host.and_then(|host| host.get("Tmpfs")),
            &wanted.host_config.tmpfs,
        ) {
            return true;
        }
        if host
            .and_then(|host| host.get("Init"))
            .and_then(Value::as_bool)
            != Some(wanted.host_config.init)
        {
            return true;
        }
        host.and_then(|host| host.pointer("/RestartPolicy/Name"))
            .and_then(Value::as_str)
            != Some(wanted.host_config.restart_policy.name.as_str())
    }

    /// Resolves an image reference to its local id, or `None` when absent.
    async fn worker_image_id(
        &self,
        image: &str,
    ) -> Result<Option<String>, crate::docker::DockerError> {
        let Ok(reference) = ImageReference::parse(image) else {
            return Ok(None);
        };
        match self.docker.call(reference.inspect_request()).await {
            Ok(info) => Ok(info
                .get("Id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)),
            Err(error) if error.is_not_found() => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn reset_snapshot(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(ResetState, u64), Error> {
        let key = (space_id.map(str::to_owned), computer.to_owned());
        let resets = self
            .resets
            .lock()
            .map_err(|_| Error::Internal("the reset table is poisoned".to_owned()))?;
        let entry = resets.get(&key).copied().unwrap_or_default();
        Ok((entry.state, entry.generation))
    }

    fn begin_reset(&self, computer: &str, space_id: Option<&str>) -> Result<u64, Error> {
        let key = (space_id.map(str::to_owned), computer.to_owned());
        let mut resets = self
            .resets
            .lock()
            .map_err(|_| Error::Internal("the reset table is poisoned".to_owned()))?;
        let entry = resets.entry(key).or_default();
        entry.generation = entry.generation.saturating_add(1);
        entry.state = ResetState::Running;
        Ok(entry.generation)
    }

    fn finish_reset(
        &self,
        computer: &str,
        space_id: Option<&str>,
        generation: u64,
        complete: bool,
    ) -> Result<(), Error> {
        #[cfg(all(test, unix))]
        if let Some((entered, release)) = self.finish_gate.lock().unwrap().take() {
            let _ = entered.send(());
            let _ = release.recv();
        }
        let key = (space_id.map(str::to_owned), computer.to_owned());
        let mut resets = self
            .resets
            .lock()
            .map_err(|_| Error::Internal("the reset table is poisoned".to_owned()))?;
        if let Some(entry) = resets.get_mut(&key)
            && entry.generation == generation
        {
            entry.state = if complete {
                ResetState::Complete
            } else {
                ResetState::Failed
            };
        }
        Ok(())
    }

    fn forget_reset(&self, computer: &str, space_id: Option<&str>) -> Result<(), Error> {
        let key = (space_id.map(str::to_owned), computer.to_owned());
        let mut resets = self
            .resets
            .lock()
            .map_err(|_| Error::Internal("the reset table is poisoned".to_owned()))?;
        resets.remove(&key);
        Ok(())
    }

    fn forget_space_resets(&self, space_id: &str) -> Result<(), Error> {
        let mut resets = self
            .resets
            .lock()
            .map_err(|_| Error::Internal("the reset table is poisoned".to_owned()))?;
        resets.retain(|(space, _), _| space.as_deref() != Some(space_id));
        Ok(())
    }
}

fn container_id(info: &Value) -> Result<String, Error> {
    info.get("Id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| Error::Docker("no such worker".to_owned()))
}

/// Reads one Worker's identity from a container summary's labels.
///
/// The label set must prove this mode owns the Worker, exactly as the other
/// ownership checks do: Local mode requires its marker and Standalone mode
/// refuses a Local-owned container on a shared engine.
fn worker_key_from_labels(labels: Option<&Value>, mode: RuntimeMode) -> Option<WorkerKey> {
    let labels = labels?.as_object()?;
    let label = |name: &str| labels.get(name).and_then(Value::as_str);
    if label("neha.worker") != Some("1") {
        return None;
    }
    match mode {
        RuntimeMode::Local => {
            if label(LOCAL_OWNER_LABEL) != Some(LOCAL_OWNER_VALUE) {
                return None;
            }
        }
        RuntimeMode::Standalone => {
            if label(LOCAL_OWNER_LABEL).is_some() {
                return None;
            }
        }
    }
    let computer = label("neha.computer").filter(|computer| !computer.is_empty())?;
    let space_id = label("neha.space_id").filter(|space_id| !space_id.is_empty());
    Some(WorkerKey::new(space_id, computer))
}

/// The current Unix time in milliseconds.
fn unix_now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0)
}

/// Converts a client-supplied queue timestamp into a monotonic instant.
///
/// The age is clamped to the fifteen-minute protocol window before it is
/// subtracted, and a future timestamp becomes "now". Admission applies the
/// same clamp again, so the state machine remains the single authority.
fn queued_since_instant(
    queued_since_ms: Option<u64>,
    now_unix_ms: u128,
    now: Instant,
) -> Option<Instant> {
    let queued_since_ms = queued_since_ms?;
    let age_ms = now_unix_ms.saturating_sub(u128::from(queued_since_ms));
    let age =
        Duration::from_millis(u64::try_from(age_ms).unwrap_or(u64::MAX)).min(MAX_QUEUED_SINCE_AGE);
    now.checked_sub(age)
}

/// The immutable image id one Worker container was created from.
fn container_image(info: &Value) -> Result<&str, Error> {
    info.get("Image")
        .and_then(Value::as_str)
        .filter(|image| !image.is_empty())
        .ok_or_else(|| Error::Docker("Docker returned no container image".to_owned()))
}

/// The failure a pull answers when the engine still has no image afterwards.
fn still_missing_image_message(reference: &ImageReference) -> String {
    format!(
        "Docker still reports no image {:?} after pulling it; the Worker cannot be created",
        reference.inspect_name()
    )
}

/// Resolves when the Supervisor has asked in-flight pulls to stop.
async fn wait_for_shutdown(receiver: &mut watch::Receiver<bool>) {
    loop {
        if *receiver.borrow_and_update() {
            return;
        }
        if receiver.changed().await.is_err() {
            return;
        }
    }
}

/// Removes a reset helper container if the clearing task leaves early.
///
/// The normal path waits for the helper and removes it while holding its
/// result; a cancelled or panicking task drops this guard instead, which
/// schedules the same forced removal so the helper cannot keep holding the
/// Workspace volume.
struct ResetHelperGuard {
    docker: Arc<dyn Docker>,
    id: String,
    defused: bool,
}

impl ResetHelperGuard {
    fn new(docker: Arc<dyn Docker>, id: &str) -> Self {
        Self {
            docker,
            id: id.to_owned(),
            defused: false,
        }
    }

    fn defuse(&mut self) {
        self.defused = true;
    }
}

impl Drop for ResetHelperGuard {
    fn drop(&mut self) {
        if self.defused {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let docker = Arc::clone(&self.docker);
        let id = std::mem::take(&mut self.id);
        handle.spawn(async move {
            let _ = docker
                .call(DockerRequest::delete(format!(
                    "/containers/{}?force=1",
                    encode_component(&id)
                )))
                .await;
        });
    }
}

/// The refusal for a same-named Workspace volume this Supervisor does not own.
fn foreign_volume(volume: &str) -> Error {
    Error::Conflict(format!(
        "a Docker volume named {volume:?} already exists and was not created by this Supervisor; it is left untouched"
    ))
}

fn worker_running(info: &Value) -> bool {
    info.pointer("/State/Running").and_then(Value::as_bool) != Some(false)
}

/// Whether one Worker container was created with the `auto` egress guard.
///
/// The image label proves the image can guard; this proves the container's
/// entry point was actually asked to. A container created under `open` carries
/// no such variable, so switching the Supervisor to `auto` must not reuse it.
fn worker_has_egress_guard(info: &Value) -> bool {
    let wanted = format!("{WORKER_EGRESS_GUARD_ENV}=1");
    info.pointer("/Config/Env")
        .and_then(Value::as_array)
        .is_some_and(|environment| {
            environment
                .iter()
                .any(|entry| entry.as_str() == Some(wanted.as_str()))
        })
}

/// Whether one Worker container was created to run the injected Worker
/// binary from the expected volume with no business-image health check.
fn worker_has_injected_binary(info: &Value, volume: &str) -> bool {
    let config = info.get("Config");
    let command = |field: &str, wanted: &str| {
        config
            .and_then(|config| config.get(field))
            .and_then(Value::as_array)
            .is_some_and(|items| items.len() == 1 && items[0].as_str() == Some(wanted))
    };
    command("Entrypoint", WORKER_BIN_BINARY)
        && command("Cmd", WORKER_RUN_ARG)
        && config
            .and_then(|config| config.pointer("/Healthcheck/Test"))
            .and_then(Value::as_array)
            .is_some_and(|test| test.len() == 1 && test[0].as_str() == Some("NONE"))
        && info
            .pointer("/HostConfig/Mounts")
            .and_then(Value::as_array)
            .is_some_and(|mounts| {
                mounts.iter().any(|mount| {
                    mount.get("Type").and_then(Value::as_str) == Some("volume")
                        && mount.get("Source").and_then(Value::as_str) == Some(volume)
                        && mount.get("Target").and_then(Value::as_str) == Some(WORKER_BIN_MOUNT)
                        && mount.get("ReadOnly").and_then(Value::as_bool) == Some(true)
                        && mount
                            .pointer("/VolumeOptions/NoCopy")
                            .and_then(Value::as_bool)
                            == Some(true)
                })
            })
}

/// Whether an inspect array is the same set of strings the plan carries.
///
/// Docker reports omitted or empty lists as absent, `null`, or `[]`; when
/// `wanted` is empty, all three match.
fn same_string_set(observed: Option<&Value>, wanted: &[String]) -> bool {
    if wanted.is_empty() {
        return match observed {
            None | Some(Value::Null) => true,
            Some(Value::Array(items)) => items.is_empty(),
            _ => false,
        };
    }
    let Some(observed) = observed.and_then(Value::as_array) else {
        return false;
    };
    let Some(mut observed) = observed
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<&str>>>()
    else {
        return false;
    };
    let mut wanted = wanted.iter().map(String::as_str).collect::<Vec<_>>();
    observed.sort_unstable();
    wanted.sort_unstable();
    observed == wanted
}

fn empty_mount_list(observed: Option<&Value>) -> bool {
    match observed {
        None | Some(Value::Null) => true,
        Some(Value::Array(items)) => items.is_empty(),
        _ => false,
    }
}

/// Compares tmpfs mount maps treating each mount's comma-separated options as
/// an unordered set so Docker and Podman option reordering does not cause
/// false drift.
fn same_tmpfs_map(observed: Option<&Value>, wanted: &BTreeMap<String, String>) -> bool {
    if wanted.is_empty() {
        return match observed {
            None | Some(Value::Null) => true,
            Some(Value::Object(entries)) => entries.is_empty(),
            _ => false,
        };
    }
    let Some(observed) = observed.and_then(Value::as_object) else {
        return false;
    };
    observed.len() == wanted.len()
        && wanted.iter().all(|(key, value)| {
            observed
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|actual| same_csv_options(actual, value))
        })
}

fn same_csv_options(actual: &str, wanted: &str) -> bool {
    let mut actual_opts: Vec<&str> = actual
        .split(',')
        .map(str::trim)
        .filter(|option| !option.is_empty())
        .collect();
    let mut wanted_opts: Vec<&str> = wanted
        .split(',')
        .map(str::trim)
        .filter(|option| !option.is_empty())
        .collect();
    actual_opts.sort_unstable();
    wanted_opts.sort_unstable();
    actual_opts == wanted_opts
}

/// Whether the Worker's own environment matches the plan.
///
/// Docker appends the image's environment (usually `PATH`) to `Config.Env`,
/// so only the Worker-owned `NEHA_WORKER_*` names are compared. A missing,
/// changed, or extra Worker-owned name is drift.
fn same_worker_environment(observed: Option<&Value>, wanted: &[String]) -> bool {
    let Some(observed) = observed.and_then(Value::as_array) else {
        return false;
    };
    let Some(observed) = observed
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<&str>>>()
    else {
        return false;
    };
    let mut observed = observed
        .into_iter()
        .filter(|entry| entry.starts_with("NEHA_WORKER_"))
        .collect::<Vec<_>>();
    let mut wanted = wanted.iter().map(String::as_str).collect::<Vec<_>>();
    observed.sort_unstable();
    wanted.sort_unstable();
    observed == wanted
}

/// Whether an optional ordered command matches. `None` keeps whatever the
/// image supplies, so it is never drift.
fn same_optional_command(observed: Option<&Value>, wanted: Option<&Vec<String>>) -> bool {
    let Some(wanted) = wanted else {
        return true;
    };
    observed.and_then(Value::as_array).is_some_and(|observed| {
        observed.len() == wanted.len()
            && observed
                .iter()
                .zip(wanted)
                .all(|(observed, wanted)| observed.as_str() == Some(wanted.as_str()))
    })
}

/// Whether the container's mounts are exactly the plan's one Workspace mount
/// (including `VolumeOptions.Subpath` when configured).
///
/// `HostConfig.Mounts` is what the container was created with; an engine that
/// omits it reports the live mounts at the top level under different keys.
fn same_mounts(info: &Value, wanted: &[crate::worker::Mount]) -> bool {
    let observed =
        if let Some(mounts) = info.pointer("/HostConfig/Mounts").and_then(Value::as_array) {
            mounts
                .iter()
                .map(|mount| {
                    let subpath = mount
                        .pointer("/VolumeOptions/Subpath")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned);
                    let read_only = mount
                        .get("ReadOnly")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let no_copy = mount
                        .pointer("/VolumeOptions/NoCopy")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    Some((
                        mount.get("Type")?.as_str()?.to_owned(),
                        mount.get("Source")?.as_str()?.to_owned(),
                        mount.get("Target")?.as_str()?.to_owned(),
                        subpath,
                        read_only,
                        no_copy,
                    ))
                })
                .collect::<Option<Vec<_>>>()
        } else {
            info.get("Mounts")
                .and_then(Value::as_array)
                .and_then(|mounts| {
                    mounts
                        .iter()
                        .map(|mount| {
                            let kind = mount.get("Type")?.as_str()?;
                            // Top-level Docker `Mounts` sets `Source` to the
                            // host `_data` path on named volumes and puts the
                            // volume name in `Name`; prefer `Name` for volumes.
                            let source = if kind == "volume" {
                                mount
                                    .get("Name")
                                    .or_else(|| mount.get("Source"))?
                                    .as_str()?
                            } else {
                                mount
                                    .get("Source")
                                    .or_else(|| mount.get("Name"))?
                                    .as_str()?
                            };
                            let subpath = mount
                                .pointer("/VolumeOptions/Subpath")
                                .or_else(|| mount.get("Subpath"))
                                .and_then(Value::as_str)
                                .filter(|value| !value.is_empty())
                                .map(str::to_owned);
                            let read_only = mount
                                .get("ReadOnly")
                                .and_then(Value::as_bool)
                                .or_else(|| mount.get("RW").and_then(Value::as_bool).map(|rw| !rw))
                                .unwrap_or(false);
                            let no_copy = mount
                                .pointer("/VolumeOptions/NoCopy")
                                .or_else(|| mount.get("NoCopy"))
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            Some((
                                kind.to_owned(),
                                source.to_owned(),
                                mount.get("Destination")?.as_str()?.to_owned(),
                                subpath,
                                read_only,
                                no_copy,
                            ))
                        })
                        .collect::<Option<Vec<_>>>()
                })
        };
    let Some(observed) = observed else {
        return false;
    };
    observed.len() == wanted.len()
        && observed.iter().all(|mount| {
            wanted.iter().any(|expected| {
                mount.0 == expected.kind
                    && mount.1 == expected.source
                    && mount.2 == expected.target
                    && mount.3.as_deref()
                        == expected
                            .volume_options
                            .as_ref()
                            .and_then(|options| options.subpath.as_deref())
                    && mount.4 == expected.read_only.unwrap_or(false)
                    && mount.5
                        == expected
                            .volume_options
                            .as_ref()
                            .and_then(|options| options.no_copy)
                            .unwrap_or(false)
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::docker::{DockerError, DockerMethod};
    use futures_util::future::BoxFuture;
    use serde_json::json;
    use tokio::sync::Notify;

    const COMPUTER: &str = "01a22339-d491-72c4-96c4-aa076e308e2e";
    const OTHER: &str = "01a22339-d491-72c4-96c4-aa076e308e2d";
    /// A Computer that belongs to another deployment sharing the engine.
    const FOREIGN: &str = "01a22339-d491-72c4-96c4-aa076e308e2c";
    const SPACE: &str = "01a22339-d491-72c4-96c4-aa076e308e2f";
    const IMAGE: &str = "neha-worker:test";
    /// The id the fake engine reports after a pull, shaped like a real image
    /// id so the create path is visibly using an id and not the tag.
    const PULLED_IMAGE_ID: &str = "sha256:0123456789abcdef";
    const SPACE_URL: &str = "http://host.docker.internal:8790";
    const HOST: &str = "localhost:7337";
    const TOKEN: &str = "computer-token";

    struct Gate {
        reached: Notify,
        release: Notify,
    }

    /// Marks a Fake pull as aborted when its `stream` future is dropped before
    /// the gate opens, which is what a cancelled task does.
    struct AbortedPull<'a> {
        fake: &'a Fake,
        finished: bool,
    }

    impl AbortedPull<'_> {
        fn finished(mut self) {
            self.finished = true;
        }
    }

    impl Drop for AbortedPull<'_> {
        fn drop(&mut self) {
            if !self.finished {
                self.fake.state.lock().unwrap().pull_aborted = true;
            }
        }
    }

    /// The inspect answer for one image id, with the guard label unless the
    /// test seeded an image that predates it.
    fn image_answer(state: &FakeState, id: &str) -> Value {
        let labels = if let Some(labels) = state.image_labels.get(id) {
            labels.clone()
        } else if state.unlabelled_images.contains(id) {
            json!({})
        } else {
            json!({WORKER_EGRESS_GUARD_LABEL: WORKER_EGRESS_GUARD_LABEL_VALUE})
        };
        let mut config = json!({"Labels": labels});
        if let Some(volumes) = state.image_volumes.get(id) {
            config["Volumes"] = Value::Object(
                volumes
                    .iter()
                    .map(|path| (path.clone(), json!({})))
                    .collect(),
            );
        }
        json!({"Id": id, "Config": config})
    }

    #[derive(Default)]
    struct FakeState {
        calls: Vec<DockerRequest>,
        containers: Vec<Value>,
        images: HashMap<String, String>,
        /// Scripted `/images/{name}/json` answers, consumed in order before the
        /// seeded image map. A `None` answers 404 exactly like an absent image.
        image_inspect_answers: std::collections::VecDeque<Option<String>>,
        /// Volume name to its labels, as `GET /volumes` reports them.
        volumes: HashMap<String, Value>,
        next_id: u64,
        helper_status: i64,
        pull_error: Option<String>,
        /// Whether a completed pull actually stores the image, as a real engine
        /// does.
        pull_leaves_image: bool,
        /// Whether a gated pull future was dropped before its gate opened.
        pull_aborted: bool,
        image_error: Option<u16>,
        /// Whether the next started container exits immediately, as a failed
        /// Worker startup guard does.
        start_exits: bool,
        /// Image ids whose inspect answer carries no egress-guard label, as an
        /// image built before the guard does.
        unlabelled_images: std::collections::HashSet<String>,
        /// Image-declared volumes by resolved image id.
        image_volumes: HashMap<String, Vec<String>>,
        /// Image-declared labels by resolved image id.
        image_labels: HashMap<String, Value>,
        /// The answer the next `/volumes/create` returns instead of storing
        /// the requested volume, as when another caller created the name first.
        volume_create_response: Option<Value>,
        /// The answer the next `GET /volumes/{name}` returns, as when the
        /// engine is temporarily unavailable.
        volume_inspect_error: Option<u16>,
        /// Panic when the next reset helper container is created, as a bug in
        /// an earlier step of the Supervisor's clear would.
        panic_on_reset_helper: bool,
        /// When set, `GET /containers/json` fails with this HTTP status, as a
        /// transient daemon error during a reconcile does.
        container_list_error: Option<u16>,
    }

    struct Fake {
        state: Mutex<FakeState>,
        block_create: Mutex<Option<Arc<Gate>>>,
        block_pull: Mutex<Option<Arc<Gate>>>,
        block_image_inspect: Mutex<Option<Arc<Gate>>>,
        block_container_list: Mutex<Option<Arc<Gate>>>,
        block_running_inspect: Mutex<Option<Arc<Gate>>>,
    }

    impl Fake {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new(FakeState {
                    helper_status: 0,
                    pull_leaves_image: true,
                    ..FakeState::default()
                }),
                block_create: Mutex::new(None),
                block_pull: Mutex::new(None),
                block_image_inspect: Mutex::new(None),
                block_container_list: Mutex::new(None),
                block_running_inspect: Mutex::new(None),
            })
        }

        fn calls(&self) -> Vec<DockerRequest> {
            self.state.lock().unwrap().calls.clone()
        }

        fn calls_matching(&self, fragment: &str) -> Vec<DockerRequest> {
            self.calls()
                .into_iter()
                .filter(|call| call.path.contains(fragment))
                .collect()
        }

        fn seed_image(&self, image: &str, id: &str) {
            self.state
                .lock()
                .unwrap()
                .images
                .insert(image.to_owned(), id.to_owned());
        }

        /// Seeds an image built before the egress guard: it exists, but its
        /// inspect answer has no guard label.
        fn seed_image_without_guard(&self, image: &str, id: &str) {
            let mut state = self.state.lock().unwrap();
            state.images.insert(image.to_owned(), id.to_owned());
            state.unlabelled_images.insert(id.to_owned());
        }

        fn seed_image_volumes(&self, image: &str, id: &str, paths: &[&str]) {
            let mut state = self.state.lock().unwrap();
            state.images.insert(image.to_owned(), id.to_owned());
            state.image_volumes.insert(
                id.to_owned(),
                paths.iter().map(|path| (*path).to_owned()).collect(),
            );
        }

        fn seed_image_labels(&self, image: &str, id: &str, labels: Value) {
            let mut state = self.state.lock().unwrap();
            state.images.insert(image.to_owned(), id.to_owned());
            state.image_labels.insert(id.to_owned(), labels);
        }

        fn push_container(&self, info: Value) {
            self.state.lock().unwrap().containers.push(info);
        }

        /// Seeds a Worker whose configuration matches the registered Space.
        fn seed_worker(&self, computer: &str, running: bool, image_id: &str) {
            self.push_container(worker_info(computer, None, running, image_id));
        }

        /// Seeds a Worker in a specific Docker state (`created`, `restarting`, ...).
        fn seed_worker_in_state(&self, computer: &str, state: &str) {
            let mut info = worker_info(computer, None, state == "running", "image-sha");
            info["State"]["Status"] = json!(state);
            self.push_container(info);
        }

        /// Moves a seeded Worker to `exited`, as a crashed container does.
        fn crash_worker(&self, computer: &str) {
            let name = format!("/{}", container_name(computer));
            let mut state = self.state.lock().unwrap();
            let container = state
                .containers
                .iter_mut()
                .find(|info| info.get("Name").and_then(Value::as_str) == Some(name.as_str()))
                .expect("the seeded worker exists");
            container["State"]["Running"] = json!(false);
            container["State"]["Status"] = json!("exited");
        }

        /// Makes `GET /containers/json` fail with the given HTTP status.
        fn fail_container_list(&self, status: u16) {
            self.state.lock().unwrap().container_list_error = Some(status);
        }

        fn seed_space_worker(&self, space_id: &str, computer: &str, running: bool, image_id: &str) {
            self.push_container(worker_info(computer, Some(space_id), running, image_id));
        }

        /// Seeds a reset helper container the way an earlier Supervisor left
        /// one behind: a distinct container name, the reset labels, and the
        /// Workspace mount that would make Docker refuse to remove the volume.
        fn seed_reset_helper(&self, space_id: Option<&str>, computer: &str) {
            let volume = crate::worker::volume_name("neha-local-ws", space_id, computer);
            let mut labels = json!({
                crate::worker::RESET_HELPER_LABEL: crate::worker::RESET_HELPER_LABEL_VALUE,
                crate::worker::RESET_COMPUTER_LABEL: computer,
                LOCAL_OWNER_LABEL: LOCAL_OWNER_VALUE,
            });
            if let Some(space_id) = space_id {
                labels["neha.space_id"] = json!(space_id);
            }
            let mut state = self.state.lock().unwrap();
            state.next_id += 1;
            let id = format!("reset-helper-{}", state.next_id);
            let name = format!("/neha-worker-reset-{computer}-{}", state.next_id);
            state.containers.push(json!({
                "Id": id,
                "Name": name,
                "Config": {"Labels": labels},
                "HostConfig": {
                    "Mounts": [{"Type": "volume", "Source": volume, "Target": "/workspace"}],
                },
                "State": {"Running": false},
            }));
        }

        /// Makes the next reset helper creation panic, like a bug mid-clear.
        fn panic_on_next_reset_helper(&self) {
            self.state.lock().unwrap().panic_on_reset_helper = true;
        }

        fn seed_volume_labels(&self, name: &str, labels: Value) {
            self.state
                .lock()
                .unwrap()
                .volumes
                .insert(name.to_owned(), labels);
        }

        /// Seeds a volume with no ownership labels, like one made by hand or by
        /// another deployment on the same engine.
        fn seed_volume(&self, name: &str) {
            self.seed_volume_labels(name, json!({}));
        }

        /// Seeds this Supervisor's Workspace volume for a Local Space Computer.
        fn seed_owned_volume(&self, computer: &str) {
            let name = volume_name("neha-local-ws", None, computer);
            let labels =
                serde_json::to_value(owner_labels(RuntimeMode::Local, computer, None)).unwrap();
            self.seed_volume_labels(&name, labels);
        }

        fn seed_space_volume(&self, space_id: &str, computer: &str) {
            let name = volume_name("neha-local-ws", Some(space_id), computer);
            let labels =
                serde_json::to_value(owner_labels(RuntimeMode::Local, computer, Some(space_id)))
                    .unwrap();
            self.seed_volume_labels(&name, labels);
        }

        /// Seeds a Worker the way a containerized deployment labels one:
        /// `neha.worker=1` with no ownership marker, sharing this engine.
        fn seed_compose_worker(&self, computer: &str, running: bool) {
            let mut info = worker_info(computer, None, running, "image-sha");
            let labels = info
                .pointer_mut("/Config/Labels")
                .and_then(Value::as_object_mut)
                .expect("worker labels");
            labels.remove(LOCAL_OWNER_LABEL);
            self.push_container(info);
        }

        /// Seeds a Space-labeled Worker without this Supervisor's marker, as a
        /// containerized deployment on the same engine would leave it.
        fn seed_foreign_space_worker(&self, space_id: &str, computer: &str, running: bool) {
            let mut info = worker_info(computer, Some(space_id), running, "image-sha");
            let labels = info
                .pointer_mut("/Config/Labels")
                .and_then(Value::as_object_mut)
                .expect("worker labels");
            labels.remove(LOCAL_OWNER_LABEL);
            self.push_container(info);
        }

        /// Seeds a Space-labeled Workspace volume without this Supervisor's
        /// marker.
        fn seed_foreign_space_volume(&self, space_id: &str, computer: &str) {
            let name = volume_name("neha-local-ws", Some(space_id), computer);
            let labels = json!({
                "neha.worker": "1",
                "neha.computer": computer,
                "neha.space_id": space_id,
            });
            self.state.lock().unwrap().volumes.insert(name, labels);
        }

        fn gate_create(&self) -> Arc<Gate> {
            let gate = Arc::new(Gate {
                reached: Notify::new(),
                release: Notify::new(),
            });
            *self.block_create.lock().unwrap() = Some(Arc::clone(&gate));
            gate
        }

        fn gate_pull(&self) -> Arc<Gate> {
            let gate = Arc::new(Gate {
                reached: Notify::new(),
                release: Notify::new(),
            });
            *self.block_pull.lock().unwrap() = Some(Arc::clone(&gate));
            gate
        }

        fn gate_image_inspect(&self) -> Arc<Gate> {
            let gate = Arc::new(Gate {
                reached: Notify::new(),
                release: Notify::new(),
            });
            *self.block_image_inspect.lock().unwrap() = Some(Arc::clone(&gate));
            gate
        }

        /// Pauses the next container list after it captured its snapshot, so a
        /// test can change the active set while a reconcile awaits Docker.
        fn gate_container_list(&self) -> Arc<Gate> {
            let gate = Arc::new(Gate {
                reached: Notify::new(),
                release: Notify::new(),
            });
            *self.block_container_list.lock().unwrap() = Some(Arc::clone(&gate));
            gate
        }

        /// Pauses the next inspect of a running container after it captured
        /// its answer, as when a start is still inside its egress guard.
        fn gate_running_inspect(&self) -> Arc<Gate> {
            let gate = Arc::new(Gate {
                reached: Notify::new(),
                release: Notify::new(),
            });
            *self.block_running_inspect.lock().unwrap() = Some(Arc::clone(&gate));
            gate
        }

        fn clear_image_inspect_gate(&self) {
            *self.block_image_inspect.lock().unwrap() = None;
        }

        /// Makes the next start leave the container exited, as a failed
        /// startup guard does.
        fn fail_next_start(&self) {
            self.state.lock().unwrap().start_exits = true;
        }

        fn script_image_inspect(&self, answers: impl IntoIterator<Item = Option<String>>) {
            self.state
                .lock()
                .unwrap()
                .image_inspect_answers
                .extend(answers);
        }

        /// Makes the next volume inspect fail, as an engine error does.
        fn fail_next_volume_inspect(&self, status: u16) {
            self.state.lock().unwrap().volume_inspect_error = Some(status);
        }

        fn handle(&self, request: &DockerRequest) -> Result<Value, DockerError> {
            let path = request.path.as_str();
            if let Some(name) = path
                .strip_prefix("/containers/")
                .and_then(|rest| rest.strip_suffix("/json"))
            {
                let name = format!("/{}", decode(name));
                let state = self.state.lock().unwrap();
                return match state
                    .containers
                    .iter()
                    .find(|info| info.get("Name").and_then(Value::as_str) == Some(name.as_str()))
                {
                    Some(info) => Ok(info.clone()),
                    None => Err(DockerError::http(request, 404, "no such container")),
                };
            }
            if path.starts_with("/containers/create") {
                let mut state = self.state.lock().unwrap();
                let name = path
                    .split_once("name=")
                    .map(|(_, name)| decode(name))
                    .unwrap_or_default();
                if state.containers.iter().any(|info| {
                    info.get("Name").and_then(Value::as_str) == Some(&format!("/{name}"))
                }) {
                    return Err(DockerError::http(request, 409, "name in use"));
                }
                let body = request.body.clone().unwrap_or(Value::Null);
                let image = body
                    .get("Image")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let image_id = state
                    .images
                    .get(image)
                    .or_else(|| state.images.values().find(|id| id.as_str() == image))
                    .cloned()
                    .unwrap_or_else(|| format!("unknown-{image}"));
                state.next_id += 1;
                let id = format!("container-{}", state.next_id);
                state.containers.push(json!({
                    "Id": id,
                    "Name": format!("/{name}"),
                    "Image": image_id,
                    "Config": {
                        "Image": image,
                        "User": body.get("User").cloned(),
                        "Labels": body.get("Labels").cloned().unwrap_or(json!({})),
                        "Env": body.get("Env").cloned().unwrap_or(json!([])),
                        "WorkingDir": body.get("WorkingDir").cloned(),
                        "Entrypoint": body.get("Entrypoint").cloned(),
                        "Cmd": body.get("Cmd").cloned(),
                        "Healthcheck": body.get("Healthcheck").cloned(),
                    },
                    "State": {"Running": false},
                    "HostConfig": body.get("HostConfig").cloned().unwrap_or(Value::Null),
                }));
                return Ok(json!({"Id": id}));
            }
            if let Some(id) = path
                .strip_prefix("/containers/")
                .and_then(|rest| rest.strip_suffix("/start"))
            {
                let mut state = self.state.lock().unwrap();
                let exits = state.start_exits;
                let container = state
                    .containers
                    .iter_mut()
                    .find(|info| info.get("Id").and_then(Value::as_str) == Some(id))
                    .ok_or_else(|| DockerError::http(request, 404, "no such container"))?;
                container["State"]["Running"] = json!(!exits);
                if exits {
                    container["State"]["ExitCode"] = json!(1);
                }
                return Ok(Value::Null);
            }
            // Every stop carries the Supervisor's graceful-stop timeout; an
            // untimed stop falls through to the unexpected-request answer so a
            // regression fails the test that relied on Docker's default.
            if let Some(id) = path
                .strip_prefix("/containers/")
                .and_then(|rest| rest.strip_suffix("/stop?t=3"))
            {
                let mut state = self.state.lock().unwrap();
                let container = state
                    .containers
                    .iter_mut()
                    .find(|info| info.get("Id").and_then(Value::as_str) == Some(id))
                    .ok_or_else(|| DockerError::http(request, 404, "no such container"))?;
                container["State"]["Running"] = json!(false);
                return Ok(Value::Null);
            }
            if let Some(id) = path
                .strip_prefix("/containers/")
                .and_then(|rest| rest.strip_suffix("/wait"))
            {
                let status = self.state.lock().unwrap().helper_status;
                let _ = id;
                return Ok(json!({"StatusCode": status}));
            }
            if let Some(id) = path.strip_prefix("/containers/").and_then(|rest| {
                rest.split_once('?')
                    .filter(|(_, query)| *query == "force=1")
                    .map(|(id, _)| id)
            }) {
                let mut state = self.state.lock().unwrap();
                let before = state.containers.len();
                state
                    .containers
                    .retain(|info| info.get("Id").and_then(Value::as_str) != Some(id));
                return if state.containers.len() == before {
                    Err(DockerError::http(request, 404, "no such container"))
                } else {
                    Ok(Value::Null)
                };
            }
            if path.starts_with("/containers/json") {
                let wanted = label_filter(path);
                let state = self.state.lock().unwrap();
                if let Some(status) = state.container_list_error {
                    return Err(DockerError::http(request, status, "container list failed"));
                }
                let list: Vec<Value> = state
                    .containers
                    .iter()
                    .filter(|info| {
                        wanted.iter().all(|wanted| {
                            let Some((key, value)) = wanted.split_once('=') else {
                                return false;
                            };
                            info.pointer("/Config/Labels")
                                .and_then(|labels| labels.get(key))
                                .and_then(Value::as_str)
                                == Some(value)
                        })
                    })
                    .map(|info| {
                        let current = info
                            .pointer("/State/Status")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| {
                                if info.pointer("/State/Running").and_then(Value::as_bool)
                                    == Some(true)
                                {
                                    "running".to_owned()
                                } else {
                                    "exited".to_owned()
                                }
                            });
                        json!({
                            "Id": info.get("Id"),
                            "Labels": info.pointer("/Config/Labels"),
                            "State": current,
                        })
                    })
                    .collect();
                return Ok(Value::Array(list));
            }
            if let Some(image) = path
                .strip_prefix("/images/")
                .and_then(|rest| rest.strip_suffix("/json"))
            {
                let mut state = self.state.lock().unwrap();
                if let Some(answer) = state.image_inspect_answers.pop_front() {
                    return match answer {
                        Some(id) => Ok(image_answer(&state, &id)),
                        None => Err(DockerError::http(request, 404, "no such image")),
                    };
                }
                if let Some(status) = state.image_error {
                    return Err(DockerError::http(request, status, "image inspect failed"));
                }
                let name = decode(image);
                let id = state.images.get(&name).or_else(|| {
                    state
                        .images
                        .iter()
                        .find(|(_, id)| id.as_str() == name.as_str())
                        .map(|(_, id)| id)
                });
                return match id {
                    Some(id) => Ok(image_answer(&state, id)),
                    // Tests seed container image ids directly; a real engine
                    // has an inspect answer for every image id it holds, and
                    // answers those with the guard label unless the test
                    // marked the image as built before the guard.
                    None if name.starts_with("sha256:") => Ok(image_answer(&state, name.as_str())),
                    None => Err(DockerError::http(request, 404, "no such image")),
                };
            }
            if path == "/volumes/create" {
                let mut state = self.state.lock().unwrap();
                if let Some(existing) = state.volume_create_response.take() {
                    // Docker returns a same-named volume unchanged; the answer
                    // names whoever created it.
                    return Ok(existing);
                }
                let body = request.body.clone().unwrap_or(Value::Null);
                let name = body
                    .get("Name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let labels = body.get("Labels").cloned().unwrap_or(json!({}));
                state.volumes.insert(name.clone(), labels.clone());
                return Ok(json!({"Name": name, "Labels": labels}));
            }
            if path.starts_with("/volumes?filters=") {
                let wanted = label_filter(path);
                let state = self.state.lock().unwrap();
                let volumes: Vec<Value> = state
                    .volumes
                    .iter()
                    .filter(|(_, labels)| {
                        wanted.iter().all(|wanted| {
                            let Some((key, value)) = wanted.split_once('=') else {
                                return false;
                            };
                            labels.get(key).and_then(Value::as_str) == Some(value)
                        })
                    })
                    .map(|(name, labels)| json!({"Name": name, "Labels": labels}))
                    .collect();
                return Ok(json!({"Volumes": volumes}));
            }
            if request.method == DockerMethod::Get
                && let Some(name) = path.strip_prefix("/volumes/")
            {
                let name = decode(name);
                let mut state = self.state.lock().unwrap();
                if let Some(status) = state.volume_inspect_error.take() {
                    return Err(DockerError::http(request, status, "scripted volume error"));
                }
                return match state.volumes.get(&name) {
                    Some(labels) => Ok(json!({"Name": name, "Labels": labels})),
                    None => Err(DockerError::http(request, 404, "no such volume")),
                };
            }
            if let Some(name) = path
                .strip_prefix("/volumes/")
                .and_then(|rest| rest.strip_suffix("?force=1"))
            {
                let mut state = self.state.lock().unwrap();
                let name = decode(name);
                if state.containers.iter().any(|info| {
                    info.pointer("/HostConfig/Mounts")
                        .and_then(Value::as_array)
                        .is_some_and(|mounts| {
                            mounts.iter().any(|mount| {
                                mount.get("Source").and_then(Value::as_str) == Some(name.as_str())
                            })
                        })
                }) {
                    return Err(DockerError::http(request, 409, "volume is in use"));
                }
                return if state.volumes.remove(&name).is_some() {
                    Ok(Value::Null)
                } else {
                    Err(DockerError::http(request, 404, "no such volume"))
                };
            }
            Err(DockerError::http(request, 500, "unexpected request"))
        }
    }

    impl Docker for Fake {
        fn call<'a>(&'a self, request: DockerRequest) -> BoxFuture<'a, Result<Value, DockerError>> {
            Box::pin(async move {
                self.state.lock().unwrap().calls.push(request.clone());
                let panics = {
                    let state = self.state.lock().unwrap();
                    state.panic_on_reset_helper
                        && request.path.starts_with("/containers/create")
                        && request.body.as_ref().and_then(|body| {
                            body.pointer("/Labels/neha.reset").and_then(Value::as_str)
                        }) == Some("1")
                };
                if panics {
                    panic!("injected reset helper creation failure");
                }
                if request.path.starts_with("/images/") && request.path.ends_with("/json") {
                    let inspect_gate = { self.block_image_inspect.lock().unwrap().clone() };
                    if let Some(gate) = inspect_gate {
                        gate.reached.notify_one();
                        gate.release.notified().await;
                    }
                }
                if request.path.starts_with("/containers/create") {
                    let gate = self.block_create.lock().unwrap().clone();
                    if let Some(gate) = gate {
                        gate.reached.notify_one();
                        gate.release.notified().await;
                    }
                }
                let result = self.handle(&request);
                if request.path.starts_with("/containers/json") {
                    let gate = self.block_container_list.lock().unwrap().take();
                    if let Some(gate) = gate {
                        gate.reached.notify_one();
                        gate.release.notified().await;
                    }
                }
                if request.path.starts_with("/containers/")
                    && request.path.ends_with("/json")
                    && result.as_ref().is_ok_and(|info| {
                        info.pointer("/State/Running").and_then(Value::as_bool) == Some(true)
                    })
                {
                    let gate = self.block_running_inspect.lock().unwrap().take();
                    if let Some(gate) = gate {
                        gate.reached.notify_one();
                        gate.release.notified().await;
                    }
                }
                result
            })
        }

        fn stream<'a>(&'a self, request: DockerRequest) -> BoxFuture<'a, Result<(), DockerError>> {
            Box::pin(async move {
                let failure = {
                    let mut state = self.state.lock().unwrap();
                    state.calls.push(request.clone());
                    state.pull_error.clone()
                };
                let pull_gate = { self.block_pull.lock().unwrap().clone() };
                if let Some(gate) = pull_gate {
                    gate.reached.notify_one();
                    let aborted = AbortedPull {
                        fake: self,
                        finished: false,
                    };
                    gate.release.notified().await;
                    aborted.finished();
                }
                if let Some(message) = failure {
                    return Err(DockerError::stream(&request, &message));
                }
                if !self.state.lock().unwrap().pull_leaves_image {
                    return Ok(());
                }
                let (from_image, tag) = pull_components(&request.path);
                let reference = match tag {
                    Some(tag) => format!("{from_image}:{tag}"),
                    None => from_image,
                };
                self.state
                    .lock()
                    .unwrap()
                    .images
                    .insert(reference, PULLED_IMAGE_ID.to_owned());
                Ok(())
            })
        }
    }

    /// Builds a Worker inspect answer whose configuration matches the test Space.
    fn worker_info(computer: &str, space_id: Option<&str>, running: bool, image_id: &str) -> Value {
        let resources = crate::config::Resources::default();
        let mut labels = json!({
            "neha.worker": "1",
            "neha.computer": computer,
            LOCAL_OWNER_LABEL: LOCAL_OWNER_VALUE,
        });
        if let Some(space_id) = space_id {
            labels["neha.space_id"] = json!(space_id);
        }
        json!({
            "Id": format!("seeded-{}", container_name(computer)),
            "Name": format!("/{}", container_name(computer)),
            "Image": image_id,
            "Config": {
                "Image": IMAGE,
                "User": crate::worker::WORKER_USER,
                "Labels": labels,
                "Env": [
                    format!("NEHA_WORKER_SPACE_URL={SPACE_URL}"),
                    format!("NEHA_WORKER_HOST={HOST}"),
                    format!("NEHA_WORKER_COMPUTER={computer}"),
                    format!("NEHA_WORKER_TOKEN={TOKEN}"),
                    "NEHA_WORKER_WORKING_DIR=/workspace".to_owned(),
                    // Docker adds the image's environment to every container;
                    // it is not a Worker setting and must not look like drift.
                    "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_owned(),
                ],
                "WorkingDir": "/workspace",
            },
            "State": {"Running": running},
            "HostConfig": {
                "Mounts": [{
                    "Type": "volume",
                    "Source": volume_name("neha-local-ws", space_id, computer),
                    "Target": "/workspace",
                }],
                "ReadonlyRootfs": true,
                "Tmpfs": {"/tmp": crate::worker::WORKER_TMPFS_OPTIONS},
                "CapDrop": ["ALL"],
                "SecurityOpt": ["no-new-privileges"],
                "Memory": resources.memory_bytes,
                "NanoCpus": resources.nano_cpus,
                "PidsLimit": resources.pids_limit,
                "ShmSize": resources.shm_bytes,
                "NetworkMode": "bridge",
                "ExtraHosts": ["host.docker.internal:host-gateway"],
                "Init": true,
                "RestartPolicy": {"Name": "no"},
            },
        })
    }

    fn pull_components(path: &str) -> (String, Option<String>) {
        let mut from_image = String::new();
        let mut tag = None;
        for pair in path
            .split_once('?')
            .map(|(_, query)| query)
            .unwrap_or("")
            .split('&')
        {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            match key {
                "fromImage" => from_image = decode(value),
                "tag" => tag = Some(decode(value)),
                _ => {}
            }
        }
        (from_image, tag)
    }

    fn label_filter(path: &str) -> Vec<String> {
        let Some((_, encoded)) = path.split_once("filters=") else {
            return Vec::new();
        };
        let Ok(value) = serde_json::from_str::<Value>(&decode(encoded)) else {
            return Vec::new();
        };
        value
            .get("label")
            .and_then(Value::as_array)
            .map(|labels| {
                labels
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn decode(value: &str) -> String {
        let mut output = Vec::new();
        let bytes = value.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'%' && index + 2 < bytes.len() {
                let high = (bytes[index + 1] as char).to_digit(16).unwrap_or(0) as u8;
                let low = (bytes[index + 2] as char).to_digit(16).unwrap_or(0) as u8;
                output.push((high << 4) | low);
                index += 3;
            } else {
                output.push(bytes[index]);
                index += 1;
            }
        }
        String::from_utf8(output).unwrap()
    }

    fn supervisor(fake: Arc<Fake>, registered: bool) -> Arc<Supervisor> {
        supervisor_with_limits(fake, registered, None, None)
    }

    fn supervisor_with_limits(
        fake: Arc<Fake>,
        registered: bool,
        max_active: Option<usize>,
        max_queue: Option<usize>,
    ) -> Arc<Supervisor> {
        supervisor_with_settings(
            fake,
            registered,
            None,
            "ghcr.io/suraciii/neha-worker".parse().unwrap(),
            max_active,
            max_queue,
        )
    }

    fn supervisor_with_settings(
        fake: Arc<Fake>,
        registered: bool,
        worker_bin: Option<WorkerBin>,
        image_allowlist: WorkerImageAllowlist,
        max_active: Option<usize>,
        max_queue: Option<usize>,
    ) -> Arc<Supervisor> {
        let registration = Arc::new(RwLock::new(None));
        let supervisor = Arc::new(Supervisor::new(
            fake,
            Settings {
                mode: RuntimeMode::Local,
                image: IMAGE.to_owned(),
                worker_bin,
                image_allowlist,
                pull_missing: true,
                storage: StorageBackend::PerComputerVolume {
                    volume_prefix: "neha-local-ws".to_owned(),
                },
                network: "bridge".to_owned(),
                egress: None,
                extra_hosts: vec!["host.docker.internal:host-gateway".to_owned()],
                bridge_port: 8790,
                space_url: None,
                public_host: None,
                resources: crate::config::Resources::default(),
                max_active,
                max_queue,
            },
            registration,
        ));
        if registered {
            supervisor.register_space(SPACE_URL, HOST).unwrap();
        }
        supervisor
    }

    fn standalone_supervisor(
        fake: Arc<Fake>,
        max_active: Option<usize>,
        max_queue: Option<usize>,
    ) -> Arc<Supervisor> {
        Arc::new(
            Supervisor::new(
                fake,
                Settings {
                    mode: RuntimeMode::Standalone,
                    image: IMAGE.to_owned(),
                    worker_bin: None,
                    image_allowlist: neha::cluster::WorkerImageAllowlist::default(),
                    pull_missing: false,
                    storage: StorageBackend::HostBind {
                        host_data_dir: PathBuf::from("/tmp/neha-test-host-data"),
                        workspaces_dir: PathBuf::from("/workspaces"),
                        spaces_dir: PathBuf::from("/spaces"),
                    },
                    network: "neha-workers".to_owned(),
                    egress: Some(EgressMode::Auto),
                    extra_hosts: Vec::new(),
                    bridge_port: 0,
                    space_url: Some("http://space:7337".to_owned()),
                    public_host: None,
                    resources: crate::config::Resources::default(),
                    max_active,
                    max_queue,
                },
                Arc::new(RwLock::new(None)),
            )
            .with_egress_guard_timings(Duration::from_millis(20), Duration::from_millis(1)),
        )
    }

    /// Waits until a pull reaches a state, letting the spawned task run.
    async fn wait_for_pull(
        supervisor: &Supervisor,
        image: &str,
        done: impl Fn(&ImagePull) -> bool,
    ) -> ImagePull {
        for _ in 0..10_000 {
            if let Some(state) = supervisor.image_pulls.lock().await.get(image).cloned()
                && done(&state)
            {
                return state;
            }
            tokio::task::yield_now().await;
        }
        panic!("the image pull for {image:?} did not reach the expected state");
    }

    /// Ages a recorded pull failure past its cooldown without sleeping.
    async fn expire_pull_failure(supervisor: &Supervisor, image: &str) {
        let mut pulls = supervisor.image_pulls.lock().await;
        match pulls.get_mut(image) {
            Some(ImagePull::Failed { at, .. }) => {
                *at = Instant::now() - (IMAGE_PULL_FAILURE_COOLDOWN + Duration::from_secs(1));
            }
            other => panic!("no failed pull for {image:?}: {other:?}"),
        }
    }

    /// Waits until the fake engine stores the Worker image.
    async fn wait_for_engine_image(fake: &Fake) {
        for _ in 0..10_000 {
            if fake.state.lock().unwrap().images.contains_key(IMAGE) {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("the fake engine never stored {IMAGE:?}");
    }

    fn workspace(computer: &str) -> String {
        format!("workspaces/{computer}")
    }

    async fn ensure(supervisor: &Supervisor, computer: &str) -> Result<String, Error> {
        ensure_with_image(supervisor, computer, None).await
    }

    async fn ensure_with_image(
        supervisor: &Supervisor,
        computer: &str,
        image: Option<&str>,
    ) -> Result<String, Error> {
        let workspace = workspace(computer);
        supervisor
            .ensure_worker(
                CreateWorker {
                    computer,
                    workspace: &workspace,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image,
                },
                0,
            )
            .await
    }

    #[tokio::test]
    async fn an_unregistered_create_is_retryable() {
        let fake = Fake::new();
        let supervisor = supervisor(fake, false);
        assert!(matches!(
            ensure(&supervisor, COMPUTER).await,
            Err(Error::Unregistered)
        ));
    }

    #[tokio::test]
    async fn a_missing_local_image_pulls_in_the_background_and_the_next_create_uses_it() {
        let fake = Fake::new();
        let gate = fake.gate_pull();
        let supervisor = supervisor(Arc::clone(&fake), true);

        // The first create finds no image, starts one pull, and answers the
        // wait without creating a volume or a container.
        let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
        assert!(matches!(error, Error::ImagePulling), "{error:?}");
        gate.reached.notified().await;
        assert_eq!(fake.calls_matching("/images/create").len(), 1);

        // A second create while the pull runs reuses that pull and still
        // touches nothing.
        let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
        assert!(matches!(error, Error::ImagePulling), "{error:?}");
        assert_eq!(
            fake.calls_matching("/images/create").len(),
            1,
            "one pull per image reference"
        );
        assert!(fake.calls_matching("/volumes/create").is_empty());
        assert!(fake.calls_matching("/containers/create").is_empty());
        assert!(fake.state.lock().unwrap().containers.is_empty());

        // The pull finishes; the next create inspects the image and names the
        // id that inspect reported.
        gate.release.notify_one();
        wait_for_pull(&supervisor, IMAGE, |state| {
            matches!(state, ImagePull::Ready)
        })
        .await;
        let container = ensure(&supervisor, COMPUTER).await.unwrap();
        assert_eq!(container, "container-1");
        assert_eq!(fake.calls_matching("/images/create").len(), 1);
        assert_eq!(
            fake.calls_matching("/containers/create").len(),
            1,
            "only the request after the pull creates a container"
        );
        let volume = fake.calls_matching("/volumes/create").pop().unwrap();
        assert_eq!(
            volume.body.as_ref().unwrap()["Name"],
            format!("neha-local-ws-{COMPUTER}")
        );
        let create = fake.calls_matching("/containers/create").pop().unwrap();
        let body = create.body.as_ref().unwrap();
        assert_eq!(body["Labels"]["neha.computer"], COMPUTER);
        assert_eq!(body["Labels"][LOCAL_OWNER_LABEL], LOCAL_OWNER_VALUE);
        assert_eq!(body["HostConfig"]["Mounts"][0]["Type"], "volume");
        assert_eq!(
            body["Image"], PULLED_IMAGE_ID,
            "the create names the id the post-pull inspect reported"
        );
        let created = &fake.state.lock().unwrap().containers;
        assert_eq!(
            created[0]["Image"], PULLED_IMAGE_ID,
            "the container is created from the image the post-pull inspect named"
        );
    }

    #[tokio::test]
    async fn an_image_still_missing_after_a_pull_is_a_readable_failure_that_leaves_nothing() {
        let fake = Fake::new();
        fake.state.lock().unwrap().pull_leaves_image = false;
        let supervisor = supervisor(Arc::clone(&fake), true);
        assert!(matches!(
            ensure(&supervisor, COMPUTER).await.unwrap_err(),
            Error::ImagePulling
        ));
        wait_for_pull(&supervisor, IMAGE, |state| {
            matches!(state, ImagePull::Failed { .. })
        })
        .await;
        let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
        assert!(
            matches!(&error, Error::ImagePullFailed(message) if message.contains("still reports no image")),
            "{error:?}"
        );
        assert_eq!(
            error.status(),
            axum::http::StatusCode::BAD_GATEWAY,
            "the Space receives a 502 it can report"
        );
        assert!(fake.calls_matching("/volumes/create").is_empty());
        assert!(fake.calls_matching("/containers/create").is_empty());
        assert!(fake.state.lock().unwrap().containers.is_empty());
        assert!(fake.state.lock().unwrap().volumes.is_empty());
    }

    #[tokio::test]
    async fn ensure_does_not_pull_an_image_that_is_present() {
        let fake = Fake::new();
        fake.seed_image(IMAGE, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        ensure(&supervisor, COMPUTER).await.unwrap();
        assert!(fake.calls_matching("/images/create").is_empty());
        assert_eq!(fake.calls_matching("/images/").len(), 1);
        let create = fake.calls_matching("/containers/create").pop().unwrap();
        assert_eq!(
            create.body.unwrap()["Image"],
            "image-sha",
            "the create names the id the inspect reported"
        );
    }

    #[tokio::test]
    async fn ensure_refuses_a_disallowed_image_before_any_docker_call() {
        let fake = Fake::new();
        let supervisor = supervisor_with_settings(
            Arc::clone(&fake),
            true,
            None,
            WorkerImageAllowlist::default(),
            None,
            None,
        );
        let error = ensure_with_image(&supervisor, COMPUTER, Some("evil.example/image:latest"))
            .await
            .unwrap_err();
        assert!(
            matches!(error, Error::BadRequest(ref message) if message.contains("not allowed")),
            "{error:?}"
        );
        assert!(
            fake.calls().is_empty(),
            "the allowlist is checked before Docker is touched"
        );
    }

    #[tokio::test]
    async fn ensure_pulls_a_digest_reference_without_a_tag() {
        let fake = Fake::new();
        let supervisor = supervisor(Arc::clone(&fake), true);
        let image = format!("ghcr.io/suraciii/neha-worker@sha256:{}", "a".repeat(64));
        assert!(matches!(
            ensure_with_image(&supervisor, COMPUTER, Some(&image))
                .await
                .unwrap_err(),
            Error::ImagePulling
        ));
        wait_for_pull(&supervisor, &image, |state| {
            matches!(state, ImagePull::Ready)
        })
        .await;
        ensure_with_image(&supervisor, COMPUTER, Some(&image))
            .await
            .unwrap();
        let pulls = fake.calls_matching("/images/create");
        assert_eq!(pulls.len(), 1);
        assert_eq!(
            pulls[0].path,
            format!("/images/create?fromImage={}", encode_query(&image))
        );
        assert!(!pulls[0].path.contains("tag="));
        let create = fake.calls_matching("/containers/create").pop().unwrap();
        assert_eq!(create.body.unwrap()["Image"], PULLED_IMAGE_ID);
    }

    #[tokio::test]
    async fn a_failed_pull_answers_readably_and_leaves_nothing() {
        let fake = Fake::new();
        fake.state.lock().unwrap().pull_error =
            Some("unauthorized: authentication required".to_owned());
        let supervisor = supervisor(Arc::clone(&fake), true);
        assert!(matches!(
            ensure(&supervisor, COMPUTER).await.unwrap_err(),
            Error::ImagePulling
        ));
        wait_for_pull(&supervisor, IMAGE, |state| {
            matches!(state, ImagePull::Failed { .. })
        })
        .await;
        let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
        assert!(
            matches!(&error, Error::ImagePullFailed(message) if message.contains("authentication required")),
            "{error:?}"
        );
        assert_eq!(error.status(), axum::http::StatusCode::BAD_GATEWAY);
        // The pull is per image reference, so another Computer waiting on the
        // same image sees the same recorded failure without a second pull.
        let shared = ensure(&supervisor, OTHER).await.unwrap_err();
        assert!(
            matches!(&shared, Error::ImagePullFailed(message) if message.contains("authentication required")),
            "{shared:?}"
        );
        assert_eq!(fake.calls_matching("/images/create").len(), 1);
        assert!(fake.calls_matching("/volumes/create").is_empty());
        assert!(fake.calls_matching("/containers/create").is_empty());
        assert!(fake.state.lock().unwrap().containers.is_empty());
        assert!(fake.state.lock().unwrap().volumes.is_empty());

        // Once the cooldown ends, the next create starts a fresh pull instead
        // of keeping the old failure in front of the Space.
        expire_pull_failure(&supervisor, IMAGE).await;
        assert!(matches!(
            ensure(&supervisor, COMPUTER).await.unwrap_err(),
            Error::ImagePulling
        ));
        wait_for_pull(&supervisor, IMAGE, |state| {
            matches!(state, ImagePull::Failed { .. })
        })
        .await;
        assert_eq!(fake.calls_matching("/images/create").len(), 2);
    }

    #[tokio::test]
    async fn a_failed_pull_keeps_the_stopped_worker_it_would_have_replaced() {
        let fake = Fake::new();
        fake.seed_worker(COMPUTER, false, "old-image");
        fake.state.lock().unwrap().pull_error = Some("registry unreachable".to_owned());
        let supervisor = supervisor(Arc::clone(&fake), true);
        assert!(matches!(
            ensure(&supervisor, COMPUTER).await.unwrap_err(),
            Error::ImagePulling
        ));
        wait_for_pull(&supervisor, IMAGE, |state| {
            matches!(state, ImagePull::Failed { .. })
        })
        .await;
        let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
        assert!(
            matches!(&error, Error::ImagePullFailed(message) if message.contains("registry unreachable")),
            "{error:?}"
        );
        assert_eq!(fake.state.lock().unwrap().containers.len(), 1);
        assert!(
            fake.calls_matching("/containers/")
                .iter()
                .all(|call| !call.path.contains("force=1")),
            "the stopped Worker is only removed after a successful pull"
        );
        assert!(fake.calls_matching("/containers/create").is_empty());
    }

    #[tokio::test]
    async fn ensure_reuses_a_matching_worker_without_touching_docker() {
        let fake = Fake::new();
        fake.seed_image(IMAGE, "image-sha");
        fake.seed_worker(COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let container = ensure(&supervisor, COMPUTER).await.unwrap();
        assert_eq!(container, format!("seeded-{}", container_name(COMPUTER)));
        assert!(fake.calls_matching("/containers/create").is_empty());
        assert!(fake.calls_matching("/images/create").is_empty());
        assert!(
            fake.calls_matching("/containers/")
                .iter()
                .all(|call| !call.path.contains("force=1"))
        );
    }

    #[tokio::test]
    async fn a_local_create_uses_one_image_observation_for_drift_and_the_replacement() {
        let fake = Fake::new();
        // The tag resolves to image-a on the single observed read; the image
        // map itself is empty, so any second read of the tag would answer 404
        // and drift the Worker into a replacement.
        fake.seed_worker(COMPUTER, false, "image-a");
        fake.script_image_inspect([Some("image-a".to_owned())]);
        let supervisor = supervisor(Arc::clone(&fake), true);

        let container = ensure(&supervisor, COMPUTER).await.unwrap();

        assert_eq!(container, format!("seeded-{}", container_name(COMPUTER)));
        assert_eq!(
            fake.calls_matching("/images/").len(),
            1,
            "one create must observe the image once"
        );
        assert!(fake.calls_matching("/containers/create").is_empty());
        assert!(
            fake.calls_matching("/containers/")
                .iter()
                .all(|call| !call.path.contains("force=1")),
            "a moved or pruned tag must not delete the observed Worker"
        );
    }

    #[tokio::test]
    async fn a_stale_absence_cannot_fail_a_pull_that_already_completed() {
        let fake = Fake::new();
        let pull_gate = fake.gate_pull();
        let supervisor = supervisor(Arc::clone(&fake), true);
        // One Computer starts the shared pull.
        assert!(matches!(
            ensure(&supervisor, COMPUTER).await.unwrap_err(),
            Error::ImagePulling
        ));
        pull_gate.reached.notified().await;

        // Another Computer's inspect now holds the image decision gate and is
        // scripted to answer 404 after the pull stream has completed.
        let inspect_gate = fake.gate_image_inspect();
        fake.script_image_inspect([None]);
        let stale = tokio::spawn({
            let supervisor = Arc::clone(&supervisor);
            async move { ensure(&supervisor, OTHER).await }
        });
        inspect_gate.reached.notified().await;
        pull_gate.release.notify_one();
        wait_for_engine_image(&fake).await;
        fake.clear_image_inspect_gate();
        inspect_gate.release.notify_one();

        // The stale absence sees Pulling, never Ready: the successful pull is
        // not turned into a reported failure, and no second pull starts.
        assert!(matches!(
            stale.await.unwrap().unwrap_err(),
            Error::ImagePulling
        ));
        wait_for_pull(&supervisor, IMAGE, |state| {
            matches!(state, ImagePull::Ready)
        })
        .await;
        assert_eq!(ensure(&supervisor, OTHER).await.unwrap(), "container-1");
        assert_eq!(
            fake.calls_matching("/images/create").len(),
            1,
            "one pull serves the completed image"
        );
    }

    #[tokio::test]
    async fn a_present_inspect_leaves_a_running_pulls_registry_slot_alone() {
        let fake = Fake::new();
        let pull_gate = fake.gate_pull();
        let supervisor = supervisor(Arc::clone(&fake), true);
        assert!(matches!(
            ensure(&supervisor, COMPUTER).await.unwrap_err(),
            Error::ImagePulling
        ));
        pull_gate.reached.notified().await;

        // Two present inspects arrive while the pull streams. Each create uses
        // the observed id and must leave the slot the pull task owns.
        fake.script_image_inspect([Some("seen-image".to_owned()), Some("seen-image".to_owned())]);
        ensure(&supervisor, COMPUTER).await.unwrap();
        ensure(&supervisor, COMPUTER).await.unwrap();
        assert!(matches!(
            supervisor.image_pulls.lock().await.get(IMAGE),
            Some(ImagePull::Pulling { .. })
        ));

        // The tag is gone now. The create waits for the running pull instead
        // of starting a second one against the same key.
        assert!(matches!(
            ensure(&supervisor, COMPUTER).await.unwrap_err(),
            Error::ImagePulling
        ));
        assert_eq!(
            fake.calls_matching("/images/create").len(),
            1,
            "the running pull kept ownership of its registry entry"
        );
    }

    #[tokio::test]
    async fn a_pruned_pulled_image_starts_one_new_pull_instead_of_a_recorded_failure() {
        let fake = Fake::new();
        let supervisor = supervisor(Arc::clone(&fake), true);
        // The first pull completes and a Worker is created from it.
        assert!(matches!(
            ensure(&supervisor, COMPUTER).await.unwrap_err(),
            Error::ImagePulling
        ));
        wait_for_pull(&supervisor, IMAGE, |state| {
            matches!(state, ImagePull::Ready)
        })
        .await;
        ensure(&supervisor, COMPUTER).await.unwrap();
        assert_eq!(fake.calls_matching("/images/create").len(), 1);

        // Docker prunes the tag behind the Supervisor's back. A fresh 404 next
        // to the completed pull is a new missing image, not a failed pull.
        fake.state.lock().unwrap().images.remove(IMAGE);
        let pull_gate = fake.gate_pull();
        let error = ensure(&supervisor, OTHER).await.unwrap_err();
        assert!(matches!(error, Error::ImagePulling), "{error:?}");
        pull_gate.reached.notified().await;
        assert_eq!(
            fake.calls_matching("/images/create").len(),
            2,
            "a pruned image starts exactly one new pull"
        );

        // That pull lands, and the next create succeeds from it.
        pull_gate.release.notify_one();
        wait_for_pull(&supervisor, IMAGE, |state| {
            matches!(state, ImagePull::Ready)
        })
        .await;
        assert_eq!(ensure(&supervisor, OTHER).await.unwrap(), "container-2");
    }

    #[tokio::test]
    async fn ensure_replaces_a_stopped_worker_when_the_image_or_resources_changed() {
        let fake = Fake::new();
        fake.seed_image(IMAGE, "new-image");
        fake.seed_worker(COMPUTER, false, "old-image");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let container = ensure(&supervisor, COMPUTER).await.unwrap();
        assert_eq!(container, "container-1");
        assert_eq!(
            fake.calls_matching("/containers/")
                .iter()
                .filter(|call| call.path.contains("force=1"))
                .count(),
            1
        );
        assert_eq!(fake.calls_matching("/images/create").len(), 0);
    }

    #[tokio::test]
    async fn ensure_rebuilds_a_stopped_worker_whose_space_origin_changed() {
        let fake = Fake::new();
        fake.seed_image(IMAGE, "image-sha");
        let mut old = worker_info(COMPUTER, None, false, "image-sha");
        old["Config"]["Env"][0] = json!("NEHA_WORKER_SPACE_URL=http://host.docker.internal:40000");
        old["Config"]["Env"][1] = json!("NEHA_WORKER_HOST=localhost:7338");
        fake.push_container(old);
        let supervisor = supervisor(Arc::clone(&fake), true);

        let container = ensure(&supervisor, COMPUTER).await.unwrap();
        assert_eq!(container, "container-1");
        assert_eq!(
            fake.calls_matching("/containers/")
                .iter()
                .filter(|call| call.path.contains("force=1"))
                .count(),
            1
        );
        let create = fake.calls_matching("/containers/create").pop().unwrap();
        let body = create.body.unwrap();
        assert_eq!(
            body["Env"],
            json!([
                format!("NEHA_WORKER_SPACE_URL={SPACE_URL}"),
                format!("NEHA_WORKER_HOST={HOST}"),
                format!("NEHA_WORKER_COMPUTER={COMPUTER}"),
                format!("NEHA_WORKER_TOKEN={TOKEN}"),
                "NEHA_WORKER_WORKING_DIR=/workspace",
            ])
        );
        // The same Workspace volume is mounted, so the rebuild keeps its files.
        assert_eq!(
            body["HostConfig"]["Mounts"][0]["Source"],
            format!("neha-local-ws-{COMPUTER}")
        );
        let volume = fake.calls_matching("/volumes/create").pop().unwrap();
        assert_eq!(
            volume.body.unwrap()["Name"],
            format!("neha-local-ws-{COMPUTER}")
        );
    }

    #[tokio::test]
    async fn ensure_replaces_a_worker_whose_image_disappeared() {
        let fake = Fake::new();
        fake.seed_worker(COMPUTER, false, "old-image");
        let supervisor = supervisor(Arc::clone(&fake), true);
        assert!(matches!(
            ensure(&supervisor, COMPUTER).await.unwrap_err(),
            Error::ImagePulling
        ));
        wait_for_pull(&supervisor, IMAGE, |state| {
            matches!(state, ImagePull::Ready)
        })
        .await;
        let container = ensure(&supervisor, COMPUTER).await.unwrap();
        assert_eq!(container, "container-1");
        assert_eq!(fake.calls_matching("/images/create").len(), 1);
    }

    #[tokio::test]
    async fn an_image_inspect_that_fails_for_another_reason_is_not_drift() {
        let fake = Fake::new();
        fake.seed_worker(COMPUTER, false, "image-sha");
        fake.state.lock().unwrap().image_error = Some(500);
        let supervisor = supervisor(Arc::clone(&fake), true);
        let container = ensure(&supervisor, COMPUTER).await.unwrap();
        assert_eq!(container, format!("seeded-{}", container_name(COMPUTER)));
        assert!(fake.calls_matching("/containers/create").is_empty());
    }

    #[tokio::test]
    async fn an_unreadable_local_image_inspect_answers_a_readable_failure() {
        let fake = Fake::new();
        fake.state.lock().unwrap().image_error = Some(500);
        let supervisor = supervisor(Arc::clone(&fake), true);
        let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
        assert!(matches!(error, Error::Docker(_)), "{error:?}");
        assert_eq!(error.status(), axum::http::StatusCode::BAD_GATEWAY);
        assert!(
            fake.calls_matching("/images/create").is_empty(),
            "an unreadable image is not pulled as if it were missing"
        );
        assert!(fake.calls_matching("/containers/create").is_empty());
    }

    #[tokio::test]
    async fn a_hung_image_pull_is_aborted_by_shutdown() {
        let fake = Fake::new();
        let gate = fake.gate_pull();
        let supervisor = supervisor(Arc::clone(&fake), true);
        assert!(matches!(
            ensure(&supervisor, COMPUTER).await.unwrap_err(),
            Error::ImagePulling
        ));
        gate.reached.notified().await;

        tokio::time::timeout(Duration::from_secs(1), supervisor.shutdown())
            .await
            .expect("shutdown aborts a pull hung on the Docker stream");

        assert!(fake.state.lock().unwrap().pull_aborted);
        assert!(supervisor.image_pull_tasks.lock().unwrap().is_empty());
        assert!(supervisor.image_pulls.lock().await.is_empty());
    }

    #[tokio::test]
    async fn ensure_keeps_a_running_worker_even_when_it_drifted() {
        let fake = Fake::new();
        fake.seed_image(IMAGE, "new-image");
        fake.seed_worker(COMPUTER, true, "old-image");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let container = ensure(&supervisor, COMPUTER).await.unwrap();
        assert_eq!(container, format!("seeded-{}", container_name(COMPUTER)));
        assert!(fake.calls_matching("/containers/create").is_empty());
    }

    #[tokio::test]
    async fn ensure_keeps_a_running_worker_whose_space_origin_changed() {
        let fake = Fake::new();
        fake.seed_image(IMAGE, "image-sha");
        let mut running = worker_info(COMPUTER, None, true, "image-sha");
        running["Config"]["Env"][0] = json!("NEHA_WORKER_SPACE_URL=http://old:40000");
        fake.push_container(running);
        let supervisor = supervisor(Arc::clone(&fake), true);
        let container = ensure(&supervisor, COMPUTER).await.unwrap();
        assert_eq!(container, format!("seeded-{}", container_name(COMPUTER)));
        assert!(fake.calls_matching("/containers/create").is_empty());
    }

    #[tokio::test]
    async fn a_container_with_another_computers_labels_is_not_reused() {
        let fake = Fake::new();
        let supervisor = supervisor(Arc::clone(&fake), true);
        // Move the container under the requested name but keep the other label.
        let mut info = worker_info(OTHER, None, false, "old-image");
        info["Name"] = json!(format!("/{}", container_name(COMPUTER)));
        fake.state.lock().unwrap().containers = vec![info];
        let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
        assert!(
            matches!(&error, Error::BadRequest(message) if message.contains("another Computer"))
        );
    }

    #[tokio::test]
    async fn ensure_refuses_a_same_named_volume_another_caller_created_first() {
        let fake = Fake::new();
        fake.seed_image(IMAGE, "new-image");
        fake.state.lock().unwrap().volume_create_response = Some(json!({
            "Name": format!("neha-local-ws-{COMPUTER}"),
            "Labels": {
                "neha.worker": "1",
                "neha.computer": OTHER,
                LOCAL_OWNER_LABEL: LOCAL_OWNER_VALUE,
            },
        }));
        let supervisor = supervisor(Arc::clone(&fake), true);
        let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
        assert!(
            matches!(&error, Error::Conflict(message) if message.contains("was not created by this Supervisor")),
            "{error:?}"
        );
        let state = fake.state.lock().unwrap();
        assert!(
            state.containers.is_empty(),
            "no Worker mounts the foreign volume"
        );
        assert!(
            state.volumes.is_empty(),
            "the foreign volume is left untouched"
        );
    }

    #[tokio::test]
    async fn ensure_refuses_a_same_named_volume_it_does_not_own() {
        for foreign in [
            json!({}),
            json!({
                "neha.worker": "1",
                "neha.computer": OTHER,
                LOCAL_OWNER_LABEL: LOCAL_OWNER_VALUE,
            }),
            // The same Computer and marker, but a hosted Space's Workspace:
            // a Local Space's Computer must not adopt it.
            json!({
                "neha.worker": "1",
                "neha.computer": COMPUTER,
                "neha.space_id": OTHER,
                LOCAL_OWNER_LABEL: LOCAL_OWNER_VALUE,
            }),
        ] {
            let fake = Fake::new();
            fake.seed_image(IMAGE, "new-image");
            // A stopped Worker with drift would otherwise be replaced, so the
            // refusal must also leave it in place.
            fake.seed_worker(COMPUTER, false, "old-image");
            fake.seed_volume_labels(&format!("neha-local-ws-{COMPUTER}"), foreign);
            let supervisor = supervisor(Arc::clone(&fake), true);
            let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
            assert!(
                matches!(&error, Error::Conflict(message) if message.contains("was not created by this Supervisor")),
                "{error:?}"
            );
            assert_eq!(error.status(), axum::http::StatusCode::CONFLICT);
            {
                let state = fake.state.lock().unwrap();
                assert_eq!(state.containers.len(), 1, "the stopped Worker survives");
                assert!(
                    state
                        .volumes
                        .contains_key(&format!("neha-local-ws-{COMPUTER}"))
                );
            }
            assert!(fake.calls_matching("/volumes/create").is_empty());
            assert!(fake.calls_matching("/containers/create").is_empty());
            assert!(
                fake.calls_matching("/volumes/")
                    .iter()
                    .all(|call| !call.path.contains("force=1")),
                "a foreign volume is never deleted"
            );
            assert!(
                fake.calls_matching("/containers/")
                    .iter()
                    .all(|call| !call.path.contains("force=1")),
                "the stopped Worker is removed only after its own volume is confirmed"
            );
        }
    }

    #[tokio::test]
    async fn delete_removes_the_container_and_the_workspace() {
        let fake = Fake::new();
        fake.seed_owned_volume(COMPUTER);
        fake.seed_worker(COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        assert!(supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
        assert!(
            fake.calls_matching("/containers/")
                .iter()
                .any(|call| call.path.contains("force=1"))
        );
        assert!(
            fake.calls_matching("/volumes/")
                .iter()
                .any(|call| call.path.contains("force=1"))
        );
        assert!(
            !fake
                .state
                .lock()
                .unwrap()
                .volumes
                .contains_key(&format!("neha-local-ws-{COMPUTER}"))
        );
        assert!(!supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
    }

    #[tokio::test]
    async fn delete_keeps_a_same_named_volume_it_does_not_own() {
        let fake = Fake::new();
        let volume = format!("neha-local-ws-{COMPUTER}");
        fake.seed_volume(&volume);
        let supervisor = supervisor(Arc::clone(&fake), true);
        assert!(!supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
        assert!(
            fake.state.lock().unwrap().volumes.contains_key(&volume),
            "another deployment's or a hand-made volume survives the delete"
        );
        assert!(
            fake.calls_matching("/volumes/")
                .iter()
                .all(|call| !call.path.contains("force=1")),
            "no DELETE is sent for a volume this Supervisor does not own"
        );
    }

    #[tokio::test]
    async fn reset_refuses_a_running_worker() {
        let fake = Fake::new();
        fake.seed_worker(COMPUTER, true, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let error = supervisor
            .reset_worker(COMPUTER, None, 0)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Conflict(message) if message.contains("stop the Worker")));
    }

    #[tokio::test]
    async fn reset_clears_the_workspace_and_reads_the_helper_status_before_removing_it() {
        let fake = Fake::new();
        fake.seed_owned_volume(COMPUTER);
        fake.seed_worker(COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let generation = supervisor.reset_worker(COMPUTER, None, 0).await.unwrap();
        assert_eq!(generation, 1);
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Complete, 1)
        );
        let create = fake
            .calls_matching("/containers/create?name=neha-worker-reset-")
            .pop()
            .unwrap();
        let body = create.body.unwrap();
        assert_eq!(body["Entrypoint"], json!(["/bin/sh", "-c"]));
        assert_eq!(body["HostConfig"]["Mounts"][0]["Target"], "/workspace");
        assert_eq!(
            body["HostConfig"]["Mounts"][0]["Source"],
            format!("neha-local-ws-{COMPUTER}")
        );
        // The Supervisor removes the helper after reading its exit status. An
        // AutoRemove helper could disappear during the wait, which would
        // report a cleared Workspace as a failed reset.
        assert!(body["HostConfig"].get("AutoRemove").is_none());
        let calls = fake.calls();
        let waited = calls
            .iter()
            .position(|call| call.path.ends_with("/wait"))
            .unwrap();
        let removed = calls
            .iter()
            .position(|call| call.path.contains("/containers/") && call.path.contains("force=1"))
            .unwrap();
        assert!(
            waited < removed,
            "the exit status is read before the helper is removed"
        );

        let generation = supervisor.reset_worker(COMPUTER, None, 0).await.unwrap();
        assert_eq!(generation, 2);
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Complete, 2)
        );
    }

    #[tokio::test]
    async fn reset_with_binary_injection_runs_the_trusted_cleanup_helper() {
        use crate::worker_bin::{WORKER_BIN_CLEANUP_ARG, WORKER_BIN_IMAGE_BINARY};

        let fake = Fake::new();
        fake.seed_owned_volume(COMPUTER);
        fake.seed_worker(COMPUTER, false, "image-sha");
        let worker_bin = WorkerBin {
            image: format!("sha256:{}", "1".repeat(64)),
            volume: format!("neha-worker-bin-{}", "1".repeat(64)),
        };
        let supervisor = supervisor_with_settings(
            Arc::clone(&fake),
            true,
            Some(worker_bin.clone()),
            WorkerImageAllowlist::default(),
            None,
            None,
        );
        assert_eq!(supervisor.reset_worker(COMPUTER, None, 0).await.unwrap(), 1);
        let create = fake
            .calls_matching("/containers/create?name=neha-worker-reset-")
            .pop()
            .unwrap();
        let body = create.body.unwrap();
        assert_eq!(body["Image"], worker_bin.image);
        assert_eq!(body["Entrypoint"], json!([WORKER_BIN_IMAGE_BINARY]));
        assert_eq!(body["Cmd"], json!([WORKER_BIN_CLEANUP_ARG]));
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Complete, 1)
        );
    }

    #[tokio::test]
    async fn reset_creates_an_owned_volume_when_the_workers_volume_is_missing() {
        let fake = Fake::new();
        fake.seed_worker(COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        supervisor.reset_worker(COMPUTER, None, 0).await.unwrap();
        let labels = {
            let state = fake.state.lock().unwrap();
            state
                .volumes
                .get(&format!("neha-local-ws-{COMPUTER}"))
                .cloned()
                .expect("the reset leaves an owned Workspace volume")
        };
        assert_eq!(labels[LOCAL_OWNER_LABEL], LOCAL_OWNER_VALUE);
        assert_eq!(labels["neha.computer"], COMPUTER);
        assert!(
            fake.calls_matching("/containers/create?name=neha-worker-reset-")
                .is_empty(),
            "a mount would make Docker recreate the volume without labels"
        );
    }

    #[tokio::test]
    async fn reset_without_a_worker_recreates_an_empty_volume_without_an_image() {
        let fake = Fake::new();
        fake.seed_owned_volume(COMPUTER);
        let supervisor = supervisor(Arc::clone(&fake), true);
        let generation = supervisor.reset_worker(COMPUTER, None, 0).await.unwrap();
        assert_eq!(generation, 1);
        assert!(fake.calls_matching("/containers/create").is_empty());
        assert!(
            fake.calls_matching(&format!("/volumes/neha-local-ws-{COMPUTER}"))
                .iter()
                .any(|call| call.path.contains("force=1"))
        );
        assert!(
            fake.state
                .lock()
                .unwrap()
                .volumes
                .contains_key(&format!("neha-local-ws-{COMPUTER}"))
        );
    }

    #[tokio::test]
    async fn reset_without_a_worker_or_volume_provisions_nothing() {
        let fake = Fake::new();
        let supervisor = supervisor(Arc::clone(&fake), true);
        let generation = supervisor.reset_worker(COMPUTER, None, 0).await.unwrap();
        assert_eq!(generation, 1);
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Complete, 1),
            "a reset of a never-provisioned Computer completes without side effects"
        );
        assert!(
            fake.calls_matching("/volumes/create").is_empty(),
            "a reset must not create a Workspace volume for an absent Worker"
        );
        assert!(
            !fake
                .state
                .lock()
                .unwrap()
                .volumes
                .contains_key(&format!("neha-local-ws-{COMPUTER}")),
            "no Workspace volume exists after the reset"
        );
        assert!(
            fake.calls()
                .iter()
                .all(|call| call.method == DockerMethod::Get),
            "a no-op reset only reads from the engine"
        );
    }

    #[tokio::test]
    async fn reset_of_an_absent_worker_records_an_engine_failure_and_recovers() {
        let fake = Fake::new();
        let supervisor = supervisor(Arc::clone(&fake), true);
        // The volume query fails after the reset generation was recorded.
        fake.fail_next_volume_inspect(500);
        let error = supervisor
            .reset_worker(COMPUTER, None, 0)
            .await
            .unwrap_err();
        assert!(matches!(&error, Error::Docker(_)), "{error:?}");
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Failed, 1),
            "an engine failure ends the generation instead of leaving it running"
        );
        assert!(
            fake.calls_matching("/volumes/create").is_empty(),
            "a failed reset must not create a Workspace volume"
        );
        // A retry reads the engine again and completes the empty-machine reset.
        assert_eq!(supervisor.reset_worker(COMPUTER, None, 0).await.unwrap(), 2);
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Complete, 2)
        );
        assert!(
            fake.calls_matching("/volumes/create").is_empty(),
            "the retry still has nothing to create"
        );
    }

    #[tokio::test]
    async fn reset_keeps_a_same_named_volume_it_does_not_own() {
        let fake = Fake::new();
        let volume = format!("neha-local-ws-{COMPUTER}");
        fake.seed_volume(&volume);
        let supervisor = supervisor(Arc::clone(&fake), true);
        let error = supervisor
            .reset_worker(COMPUTER, None, 0)
            .await
            .unwrap_err();
        assert!(
            matches!(&error, Error::Conflict(message) if message.contains("was not created by this Supervisor")),
            "{error:?}"
        );
        assert_eq!(error.status(), axum::http::StatusCode::CONFLICT);
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Failed, 1),
            "a reset that did not clear the Workspace does not report success"
        );
        assert!(
            fake.state.lock().unwrap().volumes.contains_key(&volume),
            "a foreign volume is never removed"
        );
        assert!(fake.calls_matching("/volumes/create").is_empty());
        assert!(
            fake.calls_matching("/volumes/")
                .iter()
                .all(|call| !call.path.contains("force=1"))
        );
    }

    #[tokio::test]
    async fn reset_never_mounts_a_same_named_volume_it_does_not_own() {
        let fake = Fake::new();
        let volume = format!("neha-local-ws-{COMPUTER}");
        fake.seed_worker(COMPUTER, false, "image-sha");
        fake.seed_volume(&volume);
        let supervisor = supervisor(Arc::clone(&fake), true);
        let error = supervisor
            .reset_worker(COMPUTER, None, 0)
            .await
            .unwrap_err();
        assert!(
            matches!(&error, Error::Conflict(message) if message.contains("was not created by this Supervisor")),
            "{error:?}"
        );
        assert!(
            fake.calls_matching("/containers/create?name=neha-worker-reset-")
                .is_empty(),
            "the clearing helper is never created for a foreign volume"
        );
        assert!(fake.state.lock().unwrap().volumes.contains_key(&volume));
    }

    #[tokio::test]
    async fn a_failed_reset_blocks_start_but_not_stop() {
        let fake = Fake::new();
        fake.seed_owned_volume(COMPUTER);
        fake.seed_worker(COMPUTER, false, "image-sha");
        fake.state.lock().unwrap().helper_status = 1;
        let supervisor = supervisor(Arc::clone(&fake), true);
        let error = supervisor
            .reset_worker(COMPUTER, None, 0)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Docker(message) if message.contains("status 1")));
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Failed, 1)
        );
        let error = supervisor
            .start_worker(COMPUTER, None, 0)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Conflict(message) if message.contains("reset")));
        supervisor.stop_worker(COMPUTER, None, 0).await.unwrap();
    }

    #[tokio::test]
    async fn a_dropped_reset_request_still_converges_and_leaves_no_helper_for_delete() {
        use axum::body::Body as HttpBody;
        use axum::http::{Method, Request as HttpRequest, header};
        use tower::ServiceExt as _;

        let fake = Fake::new();
        fake.seed_owned_volume(COMPUTER);
        fake.seed_worker(COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let gate = fake.gate_create();
        let app = crate::http::router(Arc::new(crate::http::AppState::new(
            Arc::clone(&supervisor),
            "supervisor-secret",
        )));
        let request = HttpRequest::builder()
            .method(Method::POST)
            .uri(format!("/v1/workers/{COMPUTER}/reset"))
            .header(header::AUTHORIZATION, "Bearer supervisor-secret")
            .header(neha::cluster::EPOCH_HEADER, "0")
            .body(HttpBody::empty())
            .unwrap();
        let pending = tokio::spawn(app.oneshot(request));
        gate.reached.notified().await;
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Running, 1)
        );
        // The client goes away while the clear waits on Docker. Dropping the
        // handler future must detach the reset task, not abort it.
        pending.abort();
        let _ = pending.await;
        gate.release.notify_one();
        for _ in 0..10_000 {
            if supervisor.reset_status(COMPUTER, None).unwrap() == (ResetState::Complete, 1) {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Complete, 1),
            "the detached reset must converge after the request is gone"
        );
        assert!(
            fake.state
                .lock()
                .unwrap()
                .containers
                .iter()
                .all(|info| !info
                    .get("Name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| name.starts_with("/neha-worker-reset-"))),
            "no reset helper may remain"
        );
        // The fake engine answers 409 while any container still mounts the
        // volume, so this delete also proves the helper was removed first.
        assert!(supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
        assert!(
            !fake
                .state
                .lock()
                .unwrap()
                .volumes
                .contains_key(&format!("neha-local-ws-{COMPUTER}"))
        );
    }

    #[tokio::test]
    async fn an_overlong_reset_answers_accepted_without_cancelling_the_clear() {
        use axum::body::Body as HttpBody;
        use axum::http::{Method, Request as HttpRequest, header};
        use tower::ServiceExt as _;

        let fake = Fake::new();
        fake.seed_owned_volume(COMPUTER);
        fake.seed_worker(COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let gate = fake.gate_create();
        let app = crate::http::router(Arc::new(
            crate::http::AppState::new(Arc::clone(&supervisor), "supervisor-secret")
                .with_reset_wait_timeout(Duration::from_millis(200)),
        ));
        let request = HttpRequest::builder()
            .method(Method::POST)
            .uri(format!("/v1/workers/{COMPUTER}/reset"))
            .header(header::AUTHORIZATION, "Bearer supervisor-secret")
            .header(neha::cluster::EPOCH_HEADER, "0")
            .body(HttpBody::empty())
            .unwrap();
        let response = tokio::spawn(async move { app.oneshot(request).await })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);
        assert_eq!(
            serde_json::from_slice::<Value>(
                &axum::body::to_bytes(response.into_body(), 1024)
                    .await
                    .unwrap()
            )
            .unwrap(),
            json!({"generation": 1})
        );
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Running, 1),
            "the clear is still running after the bounded wait"
        );
        gate.release.notify_one();
        for _ in 0..10_000 {
            if supervisor.reset_status(COMPUTER, None).unwrap() == (ResetState::Complete, 1) {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Complete, 1)
        );
    }

    #[tokio::test]
    async fn an_aborted_reset_task_records_failed_and_releases_the_worker() {
        let fake = Fake::new();
        fake.seed_owned_volume(COMPUTER);
        fake.seed_worker(COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let gate = fake.gate_create();
        let started = supervisor
            .start_reset_worker(COMPUTER, None, 0)
            .await
            .unwrap();
        assert_eq!(started.generation, 1);
        gate.reached.notified().await;
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Running, 1)
        );
        started.completion.abort();
        assert!(started.completion.await.unwrap_err().is_cancelled());
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Failed, 1),
            "an aborted reset task must not leave the generation running"
        );
        assert!(supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_aborted_reset_settles_before_releasing_the_operation_lock() {
        let fake = Fake::new();
        fake.seed_owned_volume(COMPUTER);
        fake.seed_worker(COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let gate = fake.gate_create();
        let started = supervisor
            .start_reset_worker(COMPUTER, None, 0)
            .await
            .unwrap();
        gate.reached.notified().await;
        let finish = supervisor.arm_finish_gate();
        started.completion.abort();
        tokio::task::spawn_blocking(move || finish.entered.recv().unwrap())
            .await
            .unwrap();
        assert!(
            matches!(
                supervisor.locks.computer(None, COMPUTER),
                Err(Error::Conflict(_))
            ),
            "the reset generation must settle before the Computer lock is released"
        );
        finish.release.send(()).unwrap();
        assert!(started.completion.await.unwrap_err().is_cancelled());
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Failed, 1)
        );
        assert!(supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_reset_aborted_before_its_first_poll_records_failed_and_can_be_retried() {
        let fake = Fake::new();
        fake.seed_owned_volume(COMPUTER);
        fake.seed_worker(COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let started = supervisor
            .start_reset_worker(COMPUTER, None, 0)
            .await
            .unwrap();
        assert_eq!(started.generation, 1);
        assert!(
            fake.calls_matching("/volumes/").is_empty(),
            "the spawned task has not been polled yet"
        );
        // Abort without yielding first: the task future never runs its body,
        // so only a guard already owning the operation lock before spawn can
        // settle the generation before releasing the lock.
        let finish = supervisor.arm_finish_gate();
        let lock_check = {
            let supervisor = Arc::clone(&supervisor);
            std::thread::spawn(move || {
                finish.entered.recv().unwrap();
                assert!(
                    matches!(
                        supervisor.locks.computer(None, COMPUTER),
                        Err(Error::Conflict(_))
                    ),
                    "a pre-first-poll abort must keep the Computer lock held until the generation settles"
                );
                finish.release.send(()).unwrap();
            })
        };
        started.completion.abort();
        assert!(started.completion.await.unwrap_err().is_cancelled());
        lock_check.join().unwrap();
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Failed, 1),
            "an abort before the first poll must still settle the generation"
        );
        assert_eq!(supervisor.reset_worker(COMPUTER, None, 0).await.unwrap(), 2);
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Complete, 2)
        );
    }

    #[tokio::test]
    async fn a_panicking_reset_task_records_failed_and_a_retry_completes() {
        let fake = Fake::new();
        fake.seed_owned_volume(COMPUTER);
        fake.seed_worker(COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        fake.panic_on_next_reset_helper();
        let error = supervisor
            .reset_worker(COMPUTER, None, 0)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Internal(_)), "{error:?}");
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Failed, 1),
            "a panicking reset task must not leave the generation running"
        );
        fake.state.lock().unwrap().panic_on_reset_helper = false;
        assert_eq!(supervisor.reset_worker(COMPUTER, None, 0).await.unwrap(), 2);
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Complete, 2)
        );
    }

    #[tokio::test]
    async fn delete_removes_only_this_computers_orphan_reset_helpers_before_the_volume() {
        let fake = Fake::new();
        fake.seed_owned_volume(COMPUTER);
        fake.seed_worker(COMPUTER, false, "image-sha");
        fake.seed_reset_helper(None, COMPUTER);
        fake.seed_reset_helper(None, OTHER);
        fake.seed_reset_helper(Some(SPACE), COMPUTER);
        let supervisor = supervisor(Arc::clone(&fake), true);
        assert!(supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
        {
            let state = fake.state.lock().unwrap();
            let helpers: Vec<&Value> = state
                .containers
                .iter()
                .filter(|info| info.pointer("/Config/Labels/neha.reset").is_some())
                .collect();
            assert_eq!(
                helpers.len(),
                2,
                "only this Computer's unscoped helper goes"
            );
            assert!(
                helpers.iter().any(|info| {
                    info.pointer("/Config/Labels/neha.computer_id") == Some(&json!(OTHER))
                }),
                "another Computer's helper survives"
            );
            assert!(
                helpers.iter().any(|info| {
                    info.pointer("/Config/Labels/neha.computer_id") == Some(&json!(COMPUTER))
                        && info.pointer("/Config/Labels/neha.space_id") == Some(&json!(SPACE))
                }),
                "a hosted Space's helper for this Computer survives"
            );
            assert!(
                !state
                    .volumes
                    .contains_key(&format!("neha-local-ws-{COMPUTER}"))
            );
        }
        let calls = fake.calls();
        let helper_delete = calls
            .iter()
            .position(|call| {
                call.method == DockerMethod::Delete
                    && call.path.starts_with("/containers/reset-helper-")
            })
            .expect("the orphan helper is deleted");
        let volume_delete = calls
            .iter()
            .position(|call| {
                call.method == DockerMethod::Delete && call.path.starts_with("/volumes/")
            })
            .expect("the volume is deleted");
        assert!(helper_delete < volume_delete);
    }

    #[tokio::test]
    async fn delete_space_workers_removes_only_that_spaces_orphan_reset_helpers() {
        let fake = Fake::new();
        fake.seed_space_volume(SPACE, COMPUTER);
        fake.seed_space_volume(OTHER, COMPUTER);
        fake.seed_reset_helper(Some(SPACE), COMPUTER);
        fake.seed_reset_helper(Some(OTHER), COMPUTER);
        let supervisor = supervisor(Arc::clone(&fake), true);
        supervisor
            .delete_space_workers(SPACE, false, 0)
            .await
            .unwrap();
        let state = fake.state.lock().unwrap();
        assert_eq!(state.containers.len(), 1);
        assert_eq!(
            state.containers[0].pointer("/Config/Labels/neha.space_id"),
            Some(&json!(OTHER))
        );
        assert_eq!(state.volumes.len(), 1);
        assert!(
            state
                .volumes
                .contains_key(&format!("neha-local-ws-{OTHER}-{COMPUTER}"))
        );
    }

    #[tokio::test]
    async fn reset_recreates_a_volume_after_removing_an_orphan_reset_helper() {
        let fake = Fake::new();
        fake.seed_owned_volume(COMPUTER);
        fake.seed_reset_helper(None, COMPUTER);
        let supervisor = supervisor(Arc::clone(&fake), true);
        assert_eq!(supervisor.reset_worker(COMPUTER, None, 0).await.unwrap(), 1);
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Complete, 1)
        );
        let state = fake.state.lock().unwrap();
        assert!(
            state.containers.is_empty(),
            "reset removed the orphan helper before recreating the volume"
        );
        assert!(
            state
                .volumes
                .contains_key(&format!("neha-local-ws-{COMPUTER}"))
        );
    }

    #[tokio::test]
    async fn start_and_stop_address_the_existing_worker() {
        let fake = Fake::new();
        fake.seed_worker(COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        supervisor.start_worker(COMPUTER, None, 0).await.unwrap();
        supervisor.stop_worker(COMPUTER, None, 0).await.unwrap();
        let starts = fake.calls_matching("/start");
        let stops = fake.calls_matching("/stop");
        assert_eq!(starts.len(), 1);
        assert_eq!(stops.len(), 1);
        // The stop timeout keeps Docker's graceful window inside the Space's
        // 10s HTTP budget; a start has no window to shorten and must stay
        // unparameterized.
        let name = container_name(COMPUTER);
        assert_eq!(starts[0].path, format!("/containers/seeded-{name}/start"));
        assert_eq!(stops[0].path, format!("/containers/seeded-{name}/stop?t=3"));
        assert!(matches!(
            supervisor.start_worker(OTHER, None, 0).await,
            Err(Error::Docker(message)) if message.contains("no such worker")
        ));
    }

    #[tokio::test]
    async fn active_workers_start_from_the_docker_scan_and_respect_mode_ownership() {
        let fake = Fake::new();
        fake.seed_worker(COMPUTER, true, "image-sha");
        fake.seed_worker_in_state(OTHER, "created");
        fake.seed_worker_in_state(FOREIGN, "restarting");
        fake.seed_worker_in_state(SPACE, "exited");
        // A containerized deployment's Worker on the same engine carries no
        // local ownership marker.
        fake.seed_compose_worker(SPACE, true);

        let local = supervisor(Arc::clone(&fake), true);
        local.sync_active_workers().await;
        // A second reconcile must not add a queued-or-cancelled `created`
        // container back: only running and restarting Workers hold a slot.
        local.sync_active_workers().await;
        let snapshot = local.capacity_snapshot();
        assert_eq!(
            snapshot.active, 2,
            "running and restarting Local Workers occupy slots; a created container does not"
        );
        assert_eq!(snapshot.limit, None);
        assert_eq!(snapshot.queued, 0);
        assert_eq!(snapshot.pressure, CapacityPressure::Normal);
        {
            let active = local.lock_active_workers();
            assert_eq!(active.len(), 2);
            assert!(active.contains(&WorkerKey::new(None, COMPUTER)));
            assert!(active.contains(&WorkerKey::new(None, FOREIGN)));
            assert!(!active.contains(&WorkerKey::new(None, OTHER)));
        }

        let standalone = standalone_supervisor(Arc::clone(&fake), None, None);
        standalone.sync_active_workers().await;
        let active = standalone.lock_active_workers();
        assert_eq!(
            active.len(),
            1,
            "Standalone counts only containers without the Local marker"
        );
        assert!(active.contains(&WorkerKey::new(None, SPACE)));
    }

    #[tokio::test]
    async fn a_failed_reconcile_keeps_the_active_worker_set() {
        let fake = Fake::new();
        fake.seed_worker(COMPUTER, true, "image-sha");
        let supervisor = supervisor_with_limits(Arc::clone(&fake), true, Some(1), None);
        supervisor.sync_active_workers().await;
        assert_eq!(supervisor.observed_active(), 1);

        fake.fail_container_list(500);
        supervisor.sync_active_workers().await;
        assert_eq!(
            supervisor.observed_active(),
            1,
            "a transient Docker listing failure must not under-count active Workers"
        );
        assert_eq!(supervisor.capacity_snapshot().active, 1);
    }

    #[tokio::test]
    async fn a_reconcile_does_not_overwrite_a_worker_started_while_docker_was_listed() {
        let fake = Fake::new();
        fake.seed_worker(COMPUTER, true, "image-sha");
        fake.seed_worker(OTHER, false, "image-sha");
        let supervisor = supervisor_with_limits(Arc::clone(&fake), true, Some(2), Some(4));
        supervisor.sync_active_workers().await;
        assert_eq!(supervisor.observed_active(), 1);

        let gate = fake.gate_container_list();
        let syncing = {
            let supervisor = Arc::clone(&supervisor);
            tokio::spawn(async move { supervisor.sync_active_workers().await })
        };
        gate.reached.notified().await;
        // The list snapshot only knew COMPUTER; a start completes before the
        // Supervisor receives that snapshot.
        assert_eq!(
            supervisor.start_worker(OTHER, None, 0).await.unwrap(),
            StartWorkerOutcome::Started
        );
        assert!(
            supervisor
                .lock_active_workers()
                .contains(&WorkerKey::new(None, OTHER))
        );
        gate.release.notify_one();
        syncing.await.unwrap();
        assert!(
            supervisor
                .lock_active_workers()
                .contains(&WorkerKey::new(None, OTHER)),
            "the reconcile must not erase a Worker started during its Docker listing"
        );
        let snapshot = supervisor.capacity_snapshot();
        assert_eq!(
            (snapshot.active, snapshot.queued, snapshot.pressure),
            (2, 0, CapacityPressure::Full)
        );
    }

    #[tokio::test]
    async fn a_stale_active_entry_does_not_make_a_stopped_worker_already_active() {
        for (max_active, expected_started) in [(1, false), (2, true)] {
            let fake = Fake::new();
            fake.seed_worker(COMPUTER, true, "image-sha");
            fake.seed_worker(OTHER, true, "image-sha");
            let supervisor =
                supervisor_with_limits(Arc::clone(&fake), true, Some(max_active), Some(4));
            supervisor.sync_active_workers().await;
            assert_eq!(supervisor.observed_active(), 2);
            // COMPUTER crashes outside the Supervisor; its active entry is
            // stale until a reconcile, but the inspect says it is not running.
            fake.crash_worker(COMPUTER);
            let outcome = supervisor
                .start_worker_with_request(COMPUTER, None, 0, &StartWorkerRequest::default())
                .await
                .unwrap();
            if expected_started {
                assert_eq!(
                    outcome,
                    StartWorkerOutcome::Started,
                    "max_active={max_active}: the stale entry must not over-limit the start"
                );
                assert_eq!(supervisor.observed_active(), 2);
                assert!(
                    supervisor
                        .lock_active_workers()
                        .contains(&WorkerKey::new(None, COMPUTER))
                );
            } else {
                assert_eq!(
                    outcome,
                    StartWorkerOutcome::Queued {
                        retry_after: Duration::from_secs(2),
                        reason: "capacity_limit".to_owned(),
                        pressure: CapacityPressure::Full,
                    },
                    "max_active={max_active}: a stopped Worker must ask for a slot instead of \
                     being treated as already active"
                );
                assert!(
                    fake.calls_matching("/start").is_empty(),
                    "the over-limit start must not start a container"
                );
                let active = supervisor.lock_active_workers();
                assert_eq!(active.len(), 1);
                assert!(active.contains(&WorkerKey::new(None, OTHER)));
                assert!(!active.contains(&WorkerKey::new(None, COMPUTER)));
            }
        }
    }

    #[tokio::test]
    async fn the_reconcile_loop_ends_when_shutdown_is_requested() {
        let fake = Fake::new();
        let supervisor = supervisor(Arc::clone(&fake), true);
        let (shutdown, receiver) = watch::channel(false);
        let task = tokio::spawn(
            Arc::clone(&supervisor).reconcile_active_workers(receiver, ACTIVE_RECONCILE_INTERVAL),
        );
        let _ = shutdown.send(true);
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("the reconcile task must end with shutdown")
            .unwrap();
    }

    #[tokio::test]
    async fn a_crashed_worker_releases_its_slot_and_promotes_the_next_start() {
        let fake = Fake::new();
        fake.seed_worker(COMPUTER, true, "image-sha");
        fake.seed_worker(OTHER, false, "image-sha");
        let supervisor = supervisor_with_limits(Arc::clone(&fake), true, Some(1), Some(4));
        supervisor.sync_active_workers().await;
        assert_eq!(supervisor.observed_active(), 1);

        assert_eq!(
            supervisor.start_worker(OTHER, None, 0).await.unwrap(),
            StartWorkerOutcome::Queued {
                retry_after: Duration::from_secs(2),
                reason: "capacity_limit".to_owned(),
                pressure: CapacityPressure::Full,
            }
        );
        let snapshot = supervisor.capacity_snapshot();
        assert_eq!(
            (snapshot.active, snapshot.limit, snapshot.queued),
            (1, Some(1), 1)
        );
        assert_eq!(snapshot.pressure, CapacityPressure::Full);
        assert!(
            fake.calls_matching("/start").is_empty(),
            "a queued start must not ask Docker to start anything"
        );

        // The active Worker crashes outside the Supervisor; the next
        // reconcile frees its slot and promotes the queued Worker into a
        // reservation its Space's next poll claims.
        fake.crash_worker(COMPUTER);
        supervisor.sync_active_workers().await;
        let snapshot = supervisor.capacity_snapshot();
        assert_eq!(
            (snapshot.active, snapshot.queued, snapshot.pressure),
            (0, 0, CapacityPressure::Full),
            "the crashed Worker released its slot; the promoted reservation still occupies the only slot"
        );
        assert_eq!(
            supervisor.start_worker(OTHER, None, 0).await.unwrap(),
            StartWorkerOutcome::Started
        );
        let snapshot = supervisor.capacity_snapshot();
        assert_eq!((snapshot.active, snapshot.queued), (1, 0));
        assert!(
            supervisor
                .lock_active_workers()
                .contains(&WorkerKey::new(None, OTHER))
        );
    }

    #[tokio::test]
    async fn stopping_or_deleting_a_worker_releases_its_slot_and_promotes() {
        for delete in [false, true] {
            let fake = Fake::new();
            fake.seed_worker(COMPUTER, true, "image-sha");
            fake.seed_worker(OTHER, false, "image-sha");
            let supervisor = supervisor_with_limits(Arc::clone(&fake), true, Some(1), Some(4));
            supervisor.sync_active_workers().await;
            assert_eq!(supervisor.observed_active(), 1);
            assert_eq!(
                supervisor.start_worker(OTHER, None, 0).await.unwrap(),
                StartWorkerOutcome::Queued {
                    retry_after: Duration::from_secs(2),
                    reason: "capacity_limit".to_owned(),
                    pressure: CapacityPressure::Full,
                }
            );

            if delete {
                assert!(supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
            } else {
                supervisor.stop_worker(COMPUTER, None, 0).await.unwrap();
            }
            let snapshot = supervisor.capacity_snapshot();
            assert_eq!(
                (snapshot.active, snapshot.queued),
                (0, 0),
                "delete={delete}: the stopped Worker released its slot and promoted the waiter"
            );
            assert_eq!(
                supervisor.start_worker(OTHER, None, 0).await.unwrap(),
                StartWorkerOutcome::Started,
                "delete={delete}"
            );
            let snapshot = supervisor.capacity_snapshot();
            assert_eq!(
                (snapshot.active, snapshot.queued),
                (1, 0),
                "delete={delete}"
            );
        }
    }

    #[tokio::test]
    async fn deleting_a_space_releases_its_active_and_queued_workers() {
        let fake = Fake::new();
        fake.seed_space_worker(SPACE, COMPUTER, true, "image-sha");
        fake.seed_space_worker(SPACE, OTHER, false, "image-sha");
        let supervisor = supervisor_with_limits(Arc::clone(&fake), true, Some(1), Some(4));
        supervisor.sync_active_workers().await;
        assert_eq!(supervisor.observed_active(), 1);
        assert!(matches!(
            supervisor
                .start_worker_with_request(OTHER, Some(SPACE), 0, &StartWorkerRequest::default())
                .await
                .unwrap(),
            StartWorkerOutcome::Queued { .. }
        ));
        let snapshot = supervisor.capacity_snapshot();
        assert_eq!((snapshot.active, snapshot.queued), (1, 1));

        supervisor
            .delete_space_workers(SPACE, true, 0)
            .await
            .unwrap();
        let snapshot = supervisor.capacity_snapshot();
        assert_eq!(
            (snapshot.active, snapshot.queued),
            (0, 0),
            "the Space cleanup released both the active Worker and the queued request"
        );
        assert!(supervisor.lock_active_workers().is_empty());
    }

    #[test]
    fn client_queue_timestamps_become_clamped_instants() {
        let now = Instant::now() + Duration::from_secs(3600);
        let now_ms = 1_000_000_000_000_u128;
        assert_eq!(queued_since_instant(None, now_ms, now), None);
        assert_eq!(
            queued_since_instant(Some(999_999_994_500), now_ms, now),
            Some(now - Duration::from_millis(5_500))
        );
        assert_eq!(
            queued_since_instant(Some(1_000_000_001_000), now_ms, now),
            Some(now),
            "a future client timestamp is treated as now"
        );
        assert_eq!(
            queued_since_instant(Some(1), now_ms, now),
            Some(now - MAX_QUEUED_SINCE_AGE),
            "an old client timestamp is clamped to the fifteen-minute window"
        );
    }

    #[tokio::test]
    async fn shutdown_stops_only_the_running_workers_this_supervisor_created() {
        let fake = Fake::new();
        fake.seed_worker(COMPUTER, true, "image-sha");
        fake.seed_worker(OTHER, false, "image-sha");
        // A containerized deployment's Worker on the same engine carries
        // `neha.worker=1` and no ownership marker. Stopping it would take down
        // another deployment's Desktop when this Local Space quits.
        fake.seed_compose_worker(FOREIGN, true);
        let supervisor = supervisor(Arc::clone(&fake), true);
        assert_eq!(supervisor.stop_local_workers().await.unwrap(), 1);
        let stops = fake.calls_matching("/stop");
        assert_eq!(stops.len(), 1);
        assert_eq!(
            stops[0].path,
            format!("/containers/seeded-{}/stop?t=3", container_name(COMPUTER))
        );
        let list = fake.calls_matching("/containers/json");
        assert_eq!(list.len(), 1);
        assert!(
            list[0].path.contains("neha.local.supervisor%3D1"),
            "the shutdown lists only this Supervisor's Workers: {}",
            list[0].path
        );
    }

    #[tokio::test]
    async fn batch_delete_removes_only_this_supervisors_workers_and_volumes_of_the_space() {
        let fake = Fake::new();
        for computer in [COMPUTER, OTHER] {
            fake.seed_space_volume(SPACE, computer);
            fake.seed_space_worker(SPACE, computer, true, "image-sha");
        }
        // Another deployment's Space resources on the same engine: deleting
        // this Space must not stop its Worker or remove its volume.
        fake.seed_foreign_space_worker(SPACE, FOREIGN, true);
        fake.seed_foreign_space_volume(SPACE, FOREIGN);
        fake.seed_compose_worker(FOREIGN, true);
        let supervisor = supervisor(Arc::clone(&fake), true);
        supervisor
            .delete_space_workers(SPACE, false, 0)
            .await
            .unwrap();
        {
            let state = fake.state.lock().unwrap();
            assert_eq!(state.containers.len(), 2, "the foreign Workers remain");
            assert!(state.containers.iter().all(|info| {
                info.pointer("/Config/Labels")
                    .is_some_and(|labels| labels.get(LOCAL_OWNER_LABEL).is_none())
            }));
            assert_eq!(
                state.volumes.len(),
                1,
                "another deployment's Space-labeled volume is kept"
            );
            assert!(
                state
                    .volumes
                    .values()
                    .all(|labels| labels.get(LOCAL_OWNER_LABEL).is_none())
            );
        }
        assert!(fake.calls_matching("/stop").len() == 2);
        assert_eq!(
            fake.calls_matching("/volumes/").len(),
            2,
            "one delete per owned volume"
        );
    }

    #[tokio::test]
    async fn a_container_without_this_supervisors_marker_is_never_adopted() {
        let fake = Fake::new();
        fake.seed_compose_worker(COMPUTER, false);
        let supervisor = supervisor(Arc::clone(&fake), true);
        let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
        assert!(
            matches!(&error, Error::BadRequest(message) if message.contains("this Supervisor")),
            "{error:?}"
        );
        assert!(fake.calls_matching("/containers/create").is_empty());
        assert!(fake.calls_matching("/volumes/create").is_empty());
    }

    #[tokio::test]
    async fn batch_delete_can_keep_the_workspaces() {
        let fake = Fake::new();
        fake.seed_space_volume(SPACE, COMPUTER);
        fake.seed_space_worker(SPACE, COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        supervisor
            .delete_space_workers(SPACE, true, 0)
            .await
            .unwrap();
        assert!(fake.calls_matching("/volumes/").is_empty());
        assert!(
            fake.state
                .lock()
                .unwrap()
                .volumes
                .contains_key(&format!("neha-local-ws-{SPACE}-{COMPUTER}"))
        );
    }

    #[tokio::test]
    async fn a_second_batch_delete_without_data_removes_volumes_the_first_kept() {
        let fake = Fake::new();
        fake.seed_space_volume(SPACE, COMPUTER);
        fake.seed_space_worker(SPACE, COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        supervisor
            .delete_space_workers(SPACE, true, 0)
            .await
            .unwrap();
        assert!(fake.state.lock().unwrap().containers.is_empty());
        assert_eq!(fake.state.lock().unwrap().volumes.len(), 1);
        supervisor
            .delete_space_workers(SPACE, false, 0)
            .await
            .unwrap();
        assert!(fake.state.lock().unwrap().volumes.is_empty());
    }

    #[tokio::test]
    async fn a_volume_left_by_a_failed_create_is_removed_by_a_data_delete() {
        let fake = Fake::new();
        fake.seed_space_volume(SPACE, COMPUTER);
        fake.seed_space_volume(OTHER, COMPUTER);
        let supervisor = supervisor(Arc::clone(&fake), true);
        supervisor
            .delete_space_workers(SPACE, false, 0)
            .await
            .unwrap();
        let volumes = &fake.state.lock().unwrap().volumes;
        assert!(!volumes.contains_key(&format!("neha-local-ws-{SPACE}-{COMPUTER}")));
        assert!(
            volumes.contains_key(&format!("neha-local-ws-{OTHER}-{COMPUTER}")),
            "another Space's Workspace is never removed"
        );
    }

    #[tokio::test]
    async fn a_second_operation_on_one_computer_is_a_conflict() {
        let fake = Fake::new();
        fake.seed_image(IMAGE, PULLED_IMAGE_ID);
        let supervisor = supervisor(Arc::clone(&fake), true);
        let gate = fake.gate_create();
        let first = {
            let supervisor = Arc::clone(&supervisor);
            tokio::spawn(async move { ensure(&supervisor, COMPUTER).await })
        };
        gate.reached.notified().await;
        let second = ensure(&supervisor, COMPUTER).await;
        assert!(matches!(second, Err(Error::Conflict(_))));
        gate.release.notify_one();
        assert!(first.await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn a_space_cleanup_conflicts_with_an_in_flight_worker_operation() {
        let fake = Fake::new();
        fake.seed_image(IMAGE, PULLED_IMAGE_ID);
        let supervisor = supervisor(Arc::clone(&fake), true);
        let gate = fake.gate_create();
        let first = {
            let supervisor = Arc::clone(&supervisor);
            tokio::spawn(async move {
                let workspace = format!("spaces/{SPACE}/workspaces/{COMPUTER}");
                supervisor
                    .ensure_worker(
                        CreateWorker {
                            computer: COMPUTER,
                            workspace: &workspace,
                            space_id: Some(SPACE),
                            public_host: None,
                            token: TOKEN,
                            image: None,
                        },
                        0,
                    )
                    .await
            })
        };
        gate.reached.notified().await;
        let cleanup = supervisor.delete_space_workers(SPACE, true, 0).await;
        assert!(matches!(cleanup, Err(Error::Conflict(_))));
        gate.release.notify_one();
        assert!(first.await.unwrap().is_ok());
    }

    #[test]
    fn registration_must_name_this_bridge_and_a_loopback_space() {
        let fake = Fake::new();
        let supervisor = supervisor(fake, false);
        assert!(matches!(
            supervisor.register_space("http://example.com:8790", "localhost:7337"),
            Err(Error::BadRequest(_))
        ));
        assert!(matches!(
            supervisor.register_space("http://host.docker.internal:8790", "example.com:7337"),
            Err(Error::BadRequest(_))
        ));
        supervisor.register_space(SPACE_URL, HOST).unwrap();
        assert!(supervisor.registration().read().unwrap().is_some());
    }

    #[tokio::test]
    async fn epochs_are_enforced_monotonically_per_space_without_blocking_other_spaces() {
        let fake = Fake::new();
        fake.seed_image(IMAGE, PULLED_IMAGE_ID);
        let supervisor = supervisor(Arc::clone(&fake), true);
        let space_b = "01a22339-d491-72c4-96c4-aa076e308e31";
        let ws_a = format!("spaces/{SPACE}/workspaces/{COMPUTER}");
        let ws_b = format!("spaces/{space_b}/workspaces/{OTHER}");
        let ws_unscoped = workspace(FOREIGN);

        supervisor
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws_a,
                    space_id: Some(SPACE),
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                5,
            )
            .await
            .unwrap();
        assert_eq!(supervisor.last_epoch(), 5);

        let calls_before_stale = fake.calls().len();
        for result in [
            supervisor
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws_a,
                        space_id: Some(SPACE),
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    4,
                )
                .await
                .map(|_| ()),
            supervisor
                .start_worker(COMPUTER, Some(SPACE), 4)
                .await
                .map(|_| ()),
            supervisor.stop_worker(COMPUTER, Some(SPACE), 4).await,
            supervisor
                .reset_worker(COMPUTER, Some(SPACE), 4)
                .await
                .map(|_| ()),
            supervisor
                .delete_worker(COMPUTER, Some(SPACE), 4)
                .await
                .map(|_| ()),
            supervisor.delete_space_workers(SPACE, true, 4).await,
        ] {
            assert!(
                matches!(result, Err(Error::Conflict(_))),
                "a stale epoch for Space A must conflict: {result:?}"
            );
        }
        assert_eq!(
            fake.calls().len(),
            calls_before_stale,
            "stale epochs must be rejected before calling Docker"
        );

        // The same epoch continues to succeed on Space A.
        supervisor
            .start_worker(COMPUTER, Some(SPACE), 5)
            .await
            .unwrap();

        // Independent Space B at epoch 1 and unscoped None at epoch 0 both
        // succeed even though Space A is already at epoch 5.
        supervisor
            .ensure_worker(
                CreateWorker {
                    computer: OTHER,
                    workspace: &ws_b,
                    space_id: Some(space_b),
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                1,
            )
            .await
            .unwrap();
        supervisor
            .ensure_worker(
                CreateWorker {
                    computer: FOREIGN,
                    workspace: &ws_unscoped,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap();
        assert_eq!(supervisor.last_epoch(), 5);

        // Space B now rejects epoch 0 against its own high-water mark of 1.
        assert!(matches!(
            supervisor.stop_worker(OTHER, Some(space_b), 0).await,
            Err(Error::Conflict(_))
        ));
    }

    #[test]
    fn top_level_volume_mount_prefers_name_over_host_source_and_tmpfs_is_order_independent() {
        let wanted = vec![crate::worker::Mount {
            kind: "volume".to_owned(),
            source: format!("neha-local-ws-{COMPUTER}"),
            target: "/workspace".to_owned(),
            volume_options: None,
            read_only: None,
        }];
        let inspect = json!({
            "Mounts": [{
                "Type": "volume",
                "Name": format!("neha-local-ws-{COMPUTER}"),
                "Source": format!("/var/lib/docker/volumes/neha-local-ws-{COMPUTER}/_data"),
                "Destination": "/workspace",
            }],
        });
        assert!(same_mounts(&inspect, &wanted));

        let wanted_tmpfs = BTreeMap::from([(
            "/tmp".to_owned(),
            crate::worker::WORKER_TMPFS_OPTIONS.to_owned(),
        )]);
        assert!(same_tmpfs_map(
            Some(&json!({"/tmp": "size=256m,nodev,nosuid,noexec,rw"})),
            &wanted_tmpfs,
        ));
        assert!(!same_tmpfs_map(
            Some(&json!({"/tmp": "rw,noexec,nosuid,size=256m"})),
            &wanted_tmpfs,
        ));
    }

    #[tokio::test]
    async fn released_lifecycle_and_image_locks_are_pruned_and_conflicts_stay_fast() {
        let fake = Fake::new();
        let supervisor = supervisor(Arc::clone(&fake), true);
        let held = supervisor.locks.computer(Some(SPACE), COMPUTER).unwrap();
        assert!(
            matches!(
                supervisor.locks.computer(Some(SPACE), COMPUTER),
                Err(Error::Conflict(_))
            ),
            "a second operation on the held Computer conflicts instead of waiting"
        );
        assert!(
            matches!(
                supervisor.locks.space_exclusive(SPACE),
                Err(Error::Conflict(_))
            ),
            "exclusive Space cleanup conflicts while a Computer holds the shared gate"
        );
        drop(held);

        let _other = supervisor.locks.computer(Some(OTHER), OTHER).unwrap();
        {
            let spaces = supervisor.locks.spaces.lock().unwrap();
            assert_eq!(spaces.len(), 1, "released Space gates are pruned");
            assert!(!spaces.contains_key(SPACE));
        }
        {
            let computers = supervisor.locks.computers.lock().unwrap();
            assert_eq!(computers.len(), 1, "released Computer locks are pruned");
            assert!(!computers.contains_key(&(Some(SPACE.to_owned()), COMPUTER.to_owned())));
        }

        // A released image gate leaves nothing behind; while held, callers
        // share the same gate.
        {
            let gate = supervisor.image_lock("example/one:latest");
            assert!(Arc::ptr_eq(
                &gate,
                &supervisor.image_lock("example/one:latest")
            ));
            assert_eq!(supervisor.image_locks.lock().unwrap().len(), 1);
        }
        let _two = supervisor.image_lock("example/two:latest");
        let locks = supervisor.image_locks.lock().unwrap();
        assert_eq!(locks.len(), 1, "released image gates are pruned");
        assert!(!locks.contains_key("example/one:latest"));
    }

    #[cfg(unix)]
    mod standalone_tests {
        use std::os::unix::fs::symlink;

        use tempfile::TempDir;

        use super::*;
        use crate::worker::{
            WORKER_EGRESS_GUARD_ENV, WORKER_GUARD_USER, WORKER_RUN_ARG, WORKER_TMPFS_OPTIONS,
        };
        use crate::worker_bin::{WORKER_BIN_BINARY, WORKER_BIN_MOUNT};

        struct StandaloneFixture {
            fake: Arc<Fake>,
            host_data: TempDir,
            workspaces: TempDir,
            spaces: TempDir,
        }

        impl StandaloneFixture {
            fn new() -> Self {
                Self {
                    fake: Fake::new(),
                    host_data: TempDir::new().unwrap(),
                    workspaces: TempDir::new().unwrap(),
                    spaces: TempDir::new().unwrap(),
                }
            }

            fn bind_supervisor(&self, network: &str, public_host: Option<&str>) -> Arc<Supervisor> {
                self.supervisor_with(network, public_host, false)
            }

            fn injected_supervisor(&self, worker_bin: WorkerBin) -> Arc<Supervisor> {
                Arc::new(
                    Supervisor::new(
                        Arc::clone(&self.fake) as Arc<dyn Docker>,
                        Settings {
                            mode: RuntimeMode::Standalone,
                            image: IMAGE.to_owned(),
                            worker_bin: Some(worker_bin),
                            image_allowlist: "worker:".parse().unwrap(),
                            pull_missing: false,
                            storage: StorageBackend::HostBind {
                                host_data_dir: self.host_data.path().to_path_buf(),
                                workspaces_dir: self.workspaces.path().to_path_buf(),
                                spaces_dir: self.spaces.path().to_path_buf(),
                            },
                            network: "neha-workers".to_owned(),
                            egress: Some(EgressMode::Auto),
                            extra_hosts: Vec::new(),
                            bridge_port: 0,
                            space_url: Some("http://space:7337".to_owned()),
                            public_host: Some("neha.example.com".to_owned()),
                            resources: Resources::default(),
                            max_active: None,
                            max_queue: None,
                        },
                        Arc::new(RwLock::new(None)),
                    )
                    .with_egress_guard_timings(Duration::from_millis(20), Duration::from_millis(1)),
                )
            }

            fn seed_legacy_guarded_worker(&self, running: bool) {
                let mut info = worker_info(COMPUTER, None, running, "image-sha");
                info.pointer_mut("/Config/Labels")
                    .and_then(Value::as_object_mut)
                    .unwrap()
                    .remove(LOCAL_OWNER_LABEL);
                info.pointer_mut("/Config/Env")
                    .and_then(Value::as_array_mut)
                    .unwrap()
                    .push(json!(format!("{WORKER_EGRESS_GUARD_ENV}=1")));
                self.fake.push_container(info);
            }

            fn pulling_supervisor(&self) -> Arc<Supervisor> {
                self.supervisor_with("neha-workers", Some("neha.example.com"), true)
            }

            fn supervisor_with(
                &self,
                network: &str,
                public_host: Option<&str>,
                pull_missing: bool,
            ) -> Arc<Supervisor> {
                self.supervisor_with_egress(network, public_host, pull_missing, EgressMode::Auto)
            }

            fn supervisor_with_egress(
                &self,
                network: &str,
                public_host: Option<&str>,
                pull_missing: bool,
                egress: EgressMode,
            ) -> Arc<Supervisor> {
                self.supervisor_with_egress_limits(
                    network,
                    public_host,
                    pull_missing,
                    egress,
                    None,
                    None,
                )
            }

            fn supervisor_with_egress_limits(
                &self,
                network: &str,
                public_host: Option<&str>,
                pull_missing: bool,
                egress: EgressMode,
                max_active: Option<usize>,
                max_queue: Option<usize>,
            ) -> Arc<Supervisor> {
                Arc::new(
                    Supervisor::new(
                        Arc::clone(&self.fake) as Arc<dyn Docker>,
                        Settings {
                            mode: RuntimeMode::Standalone,
                            image: IMAGE.to_owned(),
                            worker_bin: None,
                            image_allowlist: "worker:".parse().unwrap(),
                            pull_missing,
                            storage: StorageBackend::HostBind {
                                host_data_dir: self.host_data.path().to_path_buf(),
                                workspaces_dir: self.workspaces.path().to_path_buf(),
                                spaces_dir: self.spaces.path().to_path_buf(),
                            },
                            network: network.to_owned(),
                            egress: Some(egress),
                            extra_hosts: Vec::new(),
                            bridge_port: 0,
                            space_url: Some("http://space:7337".to_owned()),
                            public_host: public_host.map(str::to_owned),
                            resources: Resources::default(),
                            max_active,
                            max_queue,
                        },
                        Arc::new(RwLock::new(None)),
                    )
                    .with_egress_guard_timings(Duration::from_millis(20), Duration::from_millis(1)),
                )
            }

            fn volume_supervisor(&self) -> Arc<Supervisor> {
                Arc::new(
                    Supervisor::new(
                        Arc::clone(&self.fake) as Arc<dyn Docker>,
                        Settings {
                            mode: RuntimeMode::Standalone,
                            image: IMAGE.to_owned(),
                            worker_bin: None,
                            image_allowlist: "worker:".parse().unwrap(),
                            pull_missing: false,
                            storage: StorageBackend::SharedVolumeSubpath {
                                workspaces_volume: Some("neha-workspaces".to_owned()),
                                spaces_volume: Some("neha-spaces".to_owned()),
                                workspaces_dir: self.workspaces.path().to_path_buf(),
                                spaces_dir: self.spaces.path().to_path_buf(),
                            },
                            network: "neha-workers".to_owned(),
                            egress: Some(EgressMode::Auto),
                            extra_hosts: Vec::new(),
                            bridge_port: 0,
                            space_url: Some("http://space:7337".to_owned()),
                            public_host: Some("neha.example.com".to_owned()),
                            resources: Resources::default(),
                            max_active: None,
                            max_queue: None,
                        },
                        Arc::new(RwLock::new(None)),
                    )
                    .with_egress_guard_timings(Duration::from_millis(20), Duration::from_millis(1)),
                )
            }

            fn bind_worker_info(
                &self,
                computer: &str,
                space_id: Option<&str>,
                running: bool,
                image_id: &str,
            ) -> Value {
                let resources = Resources::default();
                let mut labels = json!({
                    "neha.worker": "1",
                    "neha.computer": computer,
                });
                if let Some(space_id) = space_id {
                    labels["neha.space_id"] = json!(space_id);
                }
                let host_ws = match space_id {
                    Some(space_id) => format!(
                        "{}/spaces/{space_id}/workspaces/{computer}:/workspace:rw",
                        self.host_data.path().display()
                    ),
                    None => format!(
                        "{}/workspaces/{computer}:/workspace:rw",
                        self.host_data.path().display()
                    ),
                };
                json!({
                    "Id": format!("seeded-{}", container_name(computer)),
                    "Name": format!("/{}", container_name(computer)),
                    "Image": image_id,
                    "Config": {
                        "Image": IMAGE,
                        "User": WORKER_GUARD_USER,
                        "Labels": labels,
                        "Env": [
                            "NEHA_WORKER_SPACE_URL=http://space:7337",
                            "NEHA_WORKER_HOST=neha.example.com",
                            format!("NEHA_WORKER_COMPUTER={computer}"),
                            format!("NEHA_WORKER_TOKEN={TOKEN}"),
                            "NEHA_WORKER_WORKING_DIR=/workspace",
                            "NEHA_WORKER_EGRESS_GUARD=1",
                            "PATH=/usr/bin:/bin",
                        ],
                        "WorkingDir": "/workspace",
                    },
                    "State": {"Running": running},
                    "HostConfig": {
                        "Binds": [host_ws],
                        "ReadonlyRootfs": true,
                        "Tmpfs": {"/tmp": WORKER_TMPFS_OPTIONS},
                        "CapDrop": ["ALL"],
                        "CapAdd": crate::worker::WORKER_GUARD_CAPABILITIES,
                        "SecurityOpt": ["no-new-privileges"],
                        "Memory": resources.memory_bytes,
                        "NanoCpus": resources.nano_cpus,
                        "PidsLimit": resources.pids_limit,
                        "ShmSize": resources.shm_bytes,
                        "NetworkMode": "neha-workers",
                        "ExtraHosts": null,
                        "Init": true,
                        "RestartPolicy": {"Name": "no"},
                    },
                })
            }

            fn subpath_worker_info(&self, computer: &str, subpath: &str, image_id: &str) -> Value {
                let mut info = self.bind_worker_info(computer, None, false, image_id);
                let host = info["HostConfig"].as_object_mut().unwrap();
                host.remove("Binds");
                host.insert(
                    "Mounts".to_owned(),
                    json!([{
                        "Type": "volume",
                        "Source": "neha-workspaces",
                        "Target": "/workspace",
                        "VolumeOptions": {"Subpath": subpath},
                    }]),
                );
                info
            }
        }

        #[tokio::test]
        async fn standalone_ensure_creates_workspace_without_registration_or_image_pull() {
            let fx = StandaloneFixture::new();
            fx.fake.seed_image("worker:v2", "sha256:v2");
            let sup = fx.bind_supervisor("neha-workers", Some("neha.example.com"));
            let ws = workspace(COMPUTER);
            let id = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: Some("worker:v2"),
                    },
                    0,
                )
                .await
                .unwrap();
            assert_eq!(id, "container-1");
            assert!(fx.workspaces.path().join(COMPUTER).is_dir());
            assert!(fx.fake.calls_matching("/images/create").is_empty());
            let create = fx.fake.calls_matching("/containers/create").pop().unwrap();
            let body = create.body.unwrap();
            assert_eq!(body["Image"], "worker:v2");
            assert_eq!(body["User"], WORKER_GUARD_USER);
            assert_eq!(
                body["HostConfig"]["CapAdd"],
                json!(crate::worker::WORKER_GUARD_CAPABILITIES)
            );
            assert!(
                body["Env"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(format!("{WORKER_EGRESS_GUARD_ENV}=1")))
            );
            assert!(body["Labels"].get(LOCAL_OWNER_LABEL).is_none());
            assert_eq!(
                body["HostConfig"]["Binds"],
                json!([format!(
                    "{}/workspaces/{COMPUTER}:/workspace:rw",
                    fx.host_data.path().display()
                )])
            );
            assert_eq!(body["HostConfig"]["Tmpfs"]["/tmp"], WORKER_TMPFS_OPTIONS);
            assert_eq!(body["HostConfig"]["NetworkMode"], "neha-workers");
        }

        #[tokio::test]
        async fn standalone_auto_injects_the_worker_binary_and_skips_the_guard_image_label() {
            let fx = StandaloneFixture::new();
            let worker_bin = WorkerBin {
                image: format!("sha256:{}", "c".repeat(64)),
                volume: format!("neha-worker-bin-{}", "c".repeat(64)),
            };
            // An image built without the single-image egress-guard label is
            // acceptable when the entry point comes from the trusted volume.
            fx.fake.seed_image_without_guard(IMAGE, "image-sha");
            let sup = fx.injected_supervisor(worker_bin.clone());
            let ws = workspace(COMPUTER);
            let request = CreateWorker {
                computer: COMPUTER,
                workspace: &ws,
                space_id: None,
                public_host: None,
                token: TOKEN,
                image: None,
            };
            let id = sup.ensure_worker(request, 0).await.unwrap();
            assert_eq!(id, "container-1");
            let create = fx.fake.calls_matching("/containers/create").pop().unwrap();
            let body = create.body.unwrap();
            assert_eq!(
                body["Image"], "image-sha",
                "the create names the inspected immutable image id"
            );
            assert_eq!(body["Entrypoint"], json!([WORKER_BIN_BINARY]));
            assert_eq!(body["Cmd"], json!([WORKER_RUN_ARG]));
            assert_eq!(body["Healthcheck"], json!({"Test": ["NONE"]}));
            assert_eq!(body["User"], WORKER_GUARD_USER);
            assert_eq!(
                body["HostConfig"]["CapAdd"],
                json!(crate::worker::WORKER_GUARD_CAPABILITIES)
            );
            assert!(
                body["Env"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(format!("{WORKER_EGRESS_GUARD_ENV}=1")))
            );
            assert!(
                body["HostConfig"]["Mounts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|mount| {
                        mount["Source"] == worker_bin.volume
                            && mount["Target"] == WORKER_BIN_MOUNT
                            && mount["ReadOnly"] == true
                            && mount["VolumeOptions"]["NoCopy"] == true
                    })
            );

            assert_eq!(sup.ensure_worker(request, 0).await.unwrap(), id);
            assert_eq!(
                fx.fake.calls_matching("/containers/create").len(),
                1,
                "a stopped injected Worker with matching configuration is reused"
            );
        }

        #[tokio::test]
        async fn standalone_injection_refuses_image_volumes_or_labels_that_shadow_supervisor_mounts()
         {
            for (case, expected) in [("volume", "volume"), ("label", "label")] {
                let fx = StandaloneFixture::new();
                if case == "volume" {
                    fx.fake
                        .seed_image_volumes(IMAGE, "image-sha", &["/opt/neha/bin/nft"]);
                } else {
                    fx.fake.seed_image_labels(
                        IMAGE,
                        "image-sha",
                        json!({"neha.local.supervisor": "1"}),
                    );
                }
                let sup = fx.injected_supervisor(WorkerBin {
                    image: format!("sha256:{}", "e".repeat(64)),
                    volume: format!("neha-worker-bin-{}", "e".repeat(64)),
                });
                let ws = workspace(COMPUTER);
                let error = sup
                    .ensure_worker(
                        CreateWorker {
                            computer: COMPUTER,
                            workspace: &ws,
                            space_id: None,
                            public_host: None,
                            token: TOKEN,
                            image: None,
                        },
                        0,
                    )
                    .await
                    .unwrap_err();
                assert!(
                    matches!(error, Error::Docker(ref message) if message.contains(expected)),
                    "{case}: {error:?}"
                );
                assert!(fx.fake.calls_matching("/containers/create").is_empty());
            }
        }

        #[tokio::test]
        async fn standalone_injection_refuses_to_start_legacy_workers_in_either_state() {
            for running in [true, false] {
                let fx = StandaloneFixture::new();
                fx.seed_legacy_guarded_worker(running);
                let sup = fx.injected_supervisor(WorkerBin {
                    image: format!("sha256:{}", "3".repeat(64)),
                    volume: format!("neha-worker-bin-{}", "3".repeat(64)),
                });
                let error = sup.start_worker(COMPUTER, None, 0).await.unwrap_err();
                assert!(
                    matches!(error, Error::Docker(ref message)
                        if message.contains("injected Worker binary")),
                    "running={running}: {error:?}"
                );
                assert!(
                    fx.fake
                        .calls_matching("/containers/")
                        .iter()
                        .any(|call| call.path.contains("force=1")),
                    "running={running}: the legacy Worker is removed"
                );
            }
        }

        #[tokio::test]
        async fn standalone_injection_recreates_a_running_worker_created_without_it() {
            let fx = StandaloneFixture::new();
            fx.fake.seed_image(IMAGE, "image-sha");
            // The guard is already present; only the missing injected entry
            // point forces the running Worker to be replaced.
            fx.seed_legacy_guarded_worker(true);
            let sup = fx.injected_supervisor(WorkerBin {
                image: format!("sha256:{}", "d".repeat(64)),
                volume: format!("neha-worker-bin-{}", "d".repeat(64)),
            });
            let ws = workspace(COMPUTER);
            let id = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap();
            assert_eq!(id, "container-1");
            assert!(
                fx.fake
                    .calls_matching("/containers/")
                    .iter()
                    .any(|call| call.path.contains("force=1")),
                "the running uninjected Worker is removed"
            );
            let create = fx.fake.calls_matching("/containers/create").pop().unwrap();
            assert_eq!(
                create.body.unwrap()["Entrypoint"],
                json!([WORKER_BIN_BINARY])
            );
        }

        #[tokio::test]
        async fn standalone_pulls_a_missing_image_in_the_background_and_the_next_create_uses_it() {
            let fx = StandaloneFixture::new();
            let gate = fx.fake.gate_pull();
            let sup = fx.pulling_supervisor();
            let ws = workspace(COMPUTER);
            // A Standalone Compose deployment also calls the Supervisor from
            // the Space's ten-second HTTP client, so a missing Worker image
            // pulls in the background and answers `503 image_pulling` without
            // creating a container or Workspace directory.
            let first = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap_err();
            assert!(matches!(first, Error::ImagePulling), "{first:?}");
            gate.reached.notified().await;
            assert!(fx.fake.calls_matching("/containers/create").is_empty());
            assert!(
                !fx.workspaces.path().join(COMPUTER).exists(),
                "a background pull creates no Workspace directory before the image exists"
            );

            // A second create while the pull runs reuses the same background
            // pull instead of starting a second one.
            let second = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap_err();
            assert!(matches!(second, Error::ImagePulling), "{second:?}");
            assert_eq!(fx.fake.calls_matching("/images/create").len(), 1);

            gate.release.notify_one();
            wait_for_pull(&sup, IMAGE, |state| matches!(state, ImagePull::Ready)).await;

            let id = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap();
            assert_eq!(id, "container-1");
            assert_eq!(fx.fake.calls_matching("/images/create").len(), 1);
            let create = fx.fake.calls_matching("/containers/create").pop().unwrap();
            assert_eq!(create.body.unwrap()["Image"], PULLED_IMAGE_ID);
            assert!(fx.workspaces.path().join(COMPUTER).is_dir());
        }

        #[tokio::test]
        async fn standalone_ensure_validates_computer_ownership_before_docker() {
            let fx = StandaloneFixture::new();
            let sup = fx.bind_supervisor("neha-workers", None);
            let wrong_ws = workspace(OTHER);
            let error = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &wrong_ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap_err();
            assert!(matches!(error, Error::BadRequest(_)));
            assert!(fx.fake.calls().is_empty());
        }

        #[tokio::test]
        async fn standalone_ensure_keeps_matching_and_recreates_stopped_on_all_drift_axes() {
            let fx = StandaloneFixture::new();
            fx.fake.seed_image(IMAGE, "sha256:current");
            fx.fake
                .push_container(fx.bind_worker_info(COMPUTER, None, false, "sha256:current"));
            let sup = fx.bind_supervisor("neha-workers", Some("neha.example.com"));
            let ws = workspace(COMPUTER);
            let id = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap();
            assert_eq!(id, format!("seeded-{}", container_name(COMPUTER)));
            assert!(fx.fake.calls_matching("/containers/create").is_empty());

            // Reordered `/tmp` tmpfs options do not trigger false drift.
            let mut reordered = fx.bind_worker_info(COMPUTER, None, false, "sha256:current");
            reordered["HostConfig"]["Tmpfs"] = json!({"/tmp": "size=256m,nodev,nosuid,noexec,rw"});
            fx.fake.state.lock().unwrap().containers = vec![reordered];
            let id = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap();
            assert_eq!(id, format!("seeded-{}", container_name(COMPUTER)));
            assert!(fx.fake.calls_matching("/containers/create").is_empty());

            // Verify every single drift axis triggers replacement of a stopped
            // container while keeping Workspace files intact.
            type DriftMutation = (&'static str, fn(&mut Value));
            let mutations: [DriftMutation; 14] = [
                ("image", |info| info["Image"] = json!("sha256:old")),
                ("token", |info| {
                    info["Config"]["Env"][3] = json!("NEHA_WORKER_TOKEN=old-token");
                }),
                ("egress_network", |info| {
                    info["HostConfig"]["NetworkMode"] = json!("neha-internal");
                }),
                ("pids_limit", |info| {
                    info["HostConfig"]["PidsLimit"] = json!(256);
                }),
                ("binds", |info| {
                    info["HostConfig"]["Binds"] = json!(["/wrong/path:/workspace:rw"]);
                }),
                ("user", |info| {
                    // The `auto` guard plans root at create time; a Worker
                    // created as the image's user is the drift.
                    info["Config"]["User"] = json!("10001:10001");
                }),
                ("readonly_rootfs", |info| {
                    info["HostConfig"]["ReadonlyRootfs"] = json!(false);
                }),
                ("privileged", |info| {
                    info["HostConfig"]["Privileged"] = json!(true);
                }),
                ("cap_add", |info| {
                    // The `auto` guard legitimately plans NET_ADMIN; another
                    // capability is drift the Supervisor must rebuild for.
                    info["HostConfig"]["CapAdd"] = json!(["SYS_ADMIN"]);
                }),
                ("cap_drop", |info| {
                    info["HostConfig"]["CapDrop"] = json!([]);
                }),
                ("security_opt", |info| {
                    info["HostConfig"]["SecurityOpt"] = json!([]);
                }),
                ("tmpfs_nodev", |info| {
                    info["HostConfig"]["Tmpfs"] = json!({"/tmp": "rw,noexec,nosuid,size=256m"});
                }),
                ("init", |info| {
                    info["HostConfig"]["Init"] = json!(false);
                }),
                ("restart_policy", |info| {
                    info["HostConfig"]["RestartPolicy"] = json!({"Name": "always"});
                }),
            ];

            for (label, mutate) in mutations {
                let fx = StandaloneFixture::new();
                fx.fake.seed_image(IMAGE, "sha256:current");
                let keep_dir = fx.workspaces.path().join(COMPUTER);
                std::fs::create_dir(&keep_dir).unwrap();
                let keep_file = keep_dir.join("keep.txt");
                std::fs::write(&keep_file, "the Bot's work").unwrap();

                let mut info = fx.bind_worker_info(COMPUTER, None, false, "sha256:current");
                mutate(&mut info);
                fx.fake.push_container(info);

                let sup = fx.bind_supervisor("neha-workers", Some("neha.example.com"));
                let id = sup
                    .ensure_worker(
                        CreateWorker {
                            computer: COMPUTER,
                            workspace: &ws,
                            space_id: None,
                            public_host: None,
                            token: TOKEN,
                            image: None,
                        },
                        0,
                    )
                    .await
                    .unwrap();
                assert_eq!(id, "container-1", "drift axis {label} must recreate");
                assert_eq!(
                    std::fs::read_to_string(&keep_file).unwrap(),
                    "the Bot's work",
                    "replacement on {label} must preserve Workspace files"
                );
            }

            // VolumeOptions.Subpath drift in SharedVolumeSubpath mode.
            let fx = StandaloneFixture::new();
            fx.fake.seed_image(IMAGE, "sha256:current");
            fx.fake
                .push_container(fx.subpath_worker_info(COMPUTER, OTHER, "sha256:current"));
            let sup = fx.volume_supervisor();
            let id = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap();
            assert_eq!(id, "container-1", "Subpath drift must recreate");
        }

        #[tokio::test]
        async fn standalone_keeps_running_unknown_state_and_uninspectable_image_workers() {
            let ws = workspace(COMPUTER);

            // Running worker with drift is untouched.
            let fx = StandaloneFixture::new();
            fx.fake.seed_image(IMAGE, "sha256:new");
            fx.fake
                .push_container(fx.bind_worker_info(COMPUTER, None, true, "sha256:old"));
            let sup = fx.bind_supervisor("neha-workers", Some("neha.example.com"));
            assert_eq!(
                sup.ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap(),
                format!("seeded-{}", container_name(COMPUTER))
            );
            assert!(fx.fake.calls_matching("/containers/create").is_empty());

            // Missing State field errs toward running.
            let fx = StandaloneFixture::new();
            fx.fake.seed_image(IMAGE, "sha256:new");
            let mut unknown_state = fx.bind_worker_info(COMPUTER, None, false, "sha256:old");
            unknown_state.as_object_mut().unwrap().remove("State");
            fx.fake.push_container(unknown_state);
            let sup = fx.bind_supervisor("neha-workers", Some("neha.example.com"));
            assert_eq!(
                sup.ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap(),
                format!("seeded-{}", container_name(COMPUTER))
            );
            assert!(fx.fake.calls_matching("/containers/create").is_empty());

            // Uninspectable image (404) with resource drift does NOT delete a
            // stopped container when pull_missing is false.
            let fx = StandaloneFixture::new();
            let mut drifted = fx.bind_worker_info(COMPUTER, None, false, "sha256:old");
            drifted["HostConfig"]["PidsLimit"] = json!(256);
            fx.fake.push_container(drifted);
            let sup = fx.bind_supervisor("neha-workers", Some("neha.example.com"));
            assert_eq!(
                sup.ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap(),
                format!("seeded-{}", container_name(COMPUTER))
            );
            assert!(fx.fake.calls_matching("/containers/create").is_empty());
        }

        #[tokio::test]
        async fn standalone_explicitly_refuses_local_supervisor_containers() {
            let fx = StandaloneFixture::new();
            fx.fake.seed_worker(COMPUTER, false, "sha256:local");
            let sup = fx.bind_supervisor("neha-workers", Some("neha.example.com"));
            let ws = workspace(COMPUTER);

            for result in [
                sup.ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .map(|_| ()),
                sup.start_worker(COMPUTER, None, 0).await.map(|_| ()),
                sup.stop_worker(COMPUTER, None, 0).await,
                sup.reset_worker(COMPUTER, None, 0).await.map(|_| ()),
                sup.delete_worker(COMPUTER, None, 0).await.map(|_| ()),
            ] {
                let error = result.unwrap_err();
                assert!(
                    matches!(&error, Error::Conflict(message) if message.contains("local Supervisor")),
                    "{error:?}"
                );
            }
            assert!(fx.fake.calls_matching("/containers/create").is_empty());
            assert!(
                fx.fake
                    .calls_matching("/containers/")
                    .iter()
                    .all(|call| !call.path.contains("force=1"))
            );
        }

        #[tokio::test]
        async fn standalone_reset_tracks_running_state_refuses_running_worker_and_blocks_start_on_failure()
         {
            let fx = StandaloneFixture::new();
            let root = fx.workspaces.path().join(COMPUTER);
            std::fs::create_dir(&root).unwrap();
            std::fs::write(root.join("file.txt"), "data").unwrap();
            let sup = fx.bind_supervisor("neha-workers", None);

            // Running worker is refused with 409 before bumping generation.
            fx.fake
                .push_container(fx.bind_worker_info(COMPUTER, None, true, "sha256:current"));
            let error = sup.reset_worker(COMPUTER, None, 0).await.unwrap_err();
            assert!(matches!(error, Error::Conflict(msg) if msg.contains("stop the Worker")));
            assert_eq!(
                sup.reset_status(COMPUTER, None).unwrap(),
                (ResetState::None, 0)
            );
            assert_eq!(
                std::fs::read_to_string(root.join("file.txt")).unwrap(),
                "data"
            );

            // Stop worker and test in-flight running state + 409 contention.
            fx.fake.state.lock().unwrap().containers[0]["State"]["Running"] = json!(false);
            let gate = sup.arm_reset_gate();
            let reset_task = {
                let sup = Arc::clone(&sup);
                tokio::spawn(async move { sup.reset_worker(COMPUTER, None, 0).await })
            };
            gate.reached.notified().await;
            assert_eq!(
                sup.reset_status(COMPUTER, None).unwrap(),
                (ResetState::Running, 1)
            );
            assert!(matches!(
                sup.start_worker(COMPUTER, None, 0).await,
                Err(Error::Conflict(_))
            ));
            assert!(matches!(
                sup.delete_worker(COMPUTER, None, 0).await,
                Err(Error::Conflict(_))
            ));
            gate.release.notify_one();
            assert_eq!(reset_task.await.unwrap().unwrap(), 1);
            assert_eq!(
                sup.reset_status(COMPUTER, None).unwrap(),
                (ResetState::Complete, 1)
            );
            assert!(root.is_dir());
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);

            // Second reset advances generation to 2.
            assert_eq!(sup.reset_worker(COMPUTER, None, 0).await.unwrap(), 2);
            assert_eq!(
                sup.reset_status(COMPUTER, None).unwrap(),
                (ResetState::Complete, 2)
            );

            // Symlinked workspace causes reset failure (400), records Failed,
            // blocks start (409), while stop remains allowed.
            let outside = TempDir::new().unwrap();
            let sentinel = outside.path().join("sentinel.txt");
            std::fs::write(&sentinel, "outside").unwrap();
            std::fs::remove_dir(&root).unwrap();
            symlink(outside.path(), &root).unwrap();

            let error = sup.reset_worker(COMPUTER, None, 0).await.unwrap_err();
            assert!(matches!(error, Error::BadRequest(_)));
            assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "outside");
            assert_eq!(
                sup.reset_status(COMPUTER, None).unwrap(),
                (ResetState::Failed, 3)
            );
            assert!(matches!(
                sup.start_worker(COMPUTER, None, 0).await,
                Err(Error::Conflict(_))
            ));
            sup.stop_worker(COMPUTER, None, 0).await.unwrap();
        }

        /// An `auto` Worker whose startup guard exits the container never
        /// serves. The Supervisor removes it and reports the failure, so the
        /// Space's retry creates a fresh Worker instead of starting the
        /// unguarded one again.
        #[tokio::test]
        async fn standalone_auto_start_removes_a_worker_whose_guard_failed() {
            let fx = StandaloneFixture::new();
            fx.fake
                .push_container(fx.bind_worker_info(COMPUTER, None, false, "sha256:current"));
            let sup = fx.bind_supervisor("neha-workers", None);
            fx.fake.fail_next_start();

            let error = sup.start_worker(COMPUTER, None, 0).await.unwrap_err();
            assert!(
                matches!(&error, Error::Docker(message) if message.contains("egress guard")),
                "{error:?}"
            );
            assert_eq!(
                fx.fake.calls_matching("/start").len(),
                1,
                "the start is attempted once"
            );
            assert_eq!(
                fx.fake.calls_matching("force=1").len(),
                1,
                "the unguarded container is removed"
            );
            assert!(
                fx.fake.state.lock().unwrap().containers.is_empty(),
                "a failed guard leaves no Worker to retry"
            );
        }

        #[tokio::test]
        async fn standalone_auto_start_keeps_a_worker_that_passed_the_guard() {
            let fx = StandaloneFixture::new();
            fx.fake
                .push_container(fx.bind_worker_info(COMPUTER, None, false, "sha256:current"));
            let sup = fx.bind_supervisor("neha-workers", None);

            sup.start_worker(COMPUTER, None, 0).await.unwrap();
            assert_eq!(
                fx.fake.state.lock().unwrap().containers[0]["State"]["Running"],
                json!(true)
            );
            assert!(
                fx.fake.calls_matching("force=1").is_empty(),
                "a running Worker is left alone"
            );
        }

        /// `open` is the explicit unfiltered mode: it installs no guard and
        /// expects none, so a start is not failed for a container that exits
        /// straight away (that is the operator's unfiltered route).
        #[tokio::test]
        async fn standalone_open_start_expects_no_egress_guard() {
            let fx = StandaloneFixture::new();
            fx.fake
                .push_container(fx.bind_worker_info(COMPUTER, None, false, "sha256:current"));
            let sup = fx.supervisor_with_egress("neha-workers", None, false, EgressMode::Open);
            fx.fake.fail_next_start();

            sup.start_worker(COMPUTER, None, 0).await.unwrap();
            assert!(
                fx.fake.calls_matching("force=1").is_empty(),
                "open mode does not treat an exiting container as a guard failure"
            );
            assert_eq!(fx.fake.state.lock().unwrap().containers.len(), 1);
        }

        /// The guard lives in the Worker image. An image from before it would
        /// ignore the guard request and serve unguarded while the container
        /// holds root and NET_ADMIN, so `auto` refuses an unlabelled image
        /// before creating anything.
        #[tokio::test]
        async fn standalone_auto_refuses_an_image_without_the_guard_label() {
            let fx = StandaloneFixture::new();
            fx.fake.seed_image_without_guard(IMAGE, "sha256:old");
            let sup = fx.bind_supervisor("neha-workers", None);
            let ws = workspace(COMPUTER);

            let error = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap_err();
            assert!(
                matches!(&error, Error::Docker(message) if message.contains("same version")),
                "{error:?}"
            );
            assert!(
                fx.fake.calls_matching("/containers/create").is_empty(),
                "an unguarded image must not create a container"
            );
        }

        /// A stopped Worker created from an old image must not be started:
        /// the label check fails the start with a readable `502`.
        #[tokio::test]
        async fn standalone_auto_start_refuses_a_worker_from_an_old_image() {
            let fx = StandaloneFixture::new();
            fx.fake.seed_image_without_guard(IMAGE, "sha256:old");
            fx.fake
                .push_container(fx.bind_worker_info(COMPUTER, None, false, "sha256:old"));
            let sup = fx.bind_supervisor("neha-workers", None);

            let error = sup.start_worker(COMPUTER, None, 0).await.unwrap_err();
            assert!(
                matches!(&error, Error::Docker(message) if message.contains("same version")),
                "{error:?}"
            );
            assert!(
                fx.fake.calls_matching("/start").is_empty(),
                "the unguarded Worker must never be started"
            );
            assert_eq!(fx.fake.state.lock().unwrap().containers.len(), 1);
        }

        /// An already-running old Worker is not silently reused by `auto`
        /// either; the Space sees the failed lifecycle instead of work going
        /// to a container that never installed the guard.
        #[tokio::test]
        async fn standalone_auto_ensure_refuses_a_running_worker_from_an_old_image() {
            let fx = StandaloneFixture::new();
            fx.fake.seed_image_without_guard(IMAGE, "sha256:old");
            fx.fake
                .push_container(fx.bind_worker_info(COMPUTER, None, true, "sha256:old"));
            let sup = fx.bind_supervisor("neha-workers", None);
            let ws = workspace(COMPUTER);

            let error = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap_err();
            assert!(
                matches!(&error, Error::Docker(message) if message.contains("same version")),
                "{error:?}"
            );
        }

        /// Starting a stopped Worker created under `open` is the other way an
        /// unguarded container could be brought back. `auto` removes it before
        /// start and asks the Space to create a guarded replacement.
        #[tokio::test]
        async fn standalone_auto_start_removes_a_stopped_worker_without_the_guard_env() {
            let fx = StandaloneFixture::new();
            fx.fake.seed_image(IMAGE, "sha256:current");
            let mut unguarded = fx.bind_worker_info(COMPUTER, None, false, "sha256:current");
            unguarded["Config"]["Env"]
                .as_array_mut()
                .unwrap()
                .retain(|entry| entry.as_str() != Some(&format!("{WORKER_EGRESS_GUARD_ENV}=1")));
            fx.fake.push_container(unguarded);
            let sup = fx.bind_supervisor("neha-workers", None);

            let error = sup.start_worker(COMPUTER, None, 0).await.unwrap_err();
            assert!(
                matches!(&error, Error::Docker(message) if message.contains("without the egress guard")),
                "{error:?}"
            );
            assert!(
                fx.fake.calls_matching("/start").is_empty(),
                "the unguarded Worker is never started"
            );
            assert_eq!(
                fx.fake.calls_matching("force=1").len(),
                1,
                "the stopped unguarded container is removed"
            );
            assert!(
                fx.fake.state.lock().unwrap().containers.is_empty(),
                "the Space's retry starts from a fresh create"
            );
        }

        /// A Worker created under `open` carries no guard variable, so its
        /// entry point never installed the policy. Switching the Supervisor to
        /// `auto` must stop and rebuild it, not reuse it just because its image
        /// now carries the guard label.
        #[tokio::test]
        async fn standalone_auto_recreates_a_running_worker_without_the_guard_env() {
            let fx = StandaloneFixture::new();
            fx.fake.seed_image(IMAGE, "sha256:current");
            let mut unguarded = fx.bind_worker_info(COMPUTER, None, true, "sha256:current");
            unguarded["Config"]["Env"]
                .as_array_mut()
                .unwrap()
                .retain(|entry| entry.as_str() != Some(&format!("{WORKER_EGRESS_GUARD_ENV}=1")));
            fx.fake.push_container(unguarded);
            let sup = fx.bind_supervisor("neha-workers", None);
            let ws = workspace(COMPUTER);

            let id = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap();

            assert_eq!(id, "container-1", "the unguarded Worker is replaced");
            assert_eq!(
                fx.fake.calls_matching("force=1").len(),
                1,
                "the running unguarded container is removed"
            );
            let create = fx
                .fake
                .calls_matching("/containers/create")
                .pop()
                .expect("a guarded Worker is created");
            assert!(
                create.body.unwrap()["Env"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(format!("{WORKER_EGRESS_GUARD_ENV}=1"))),
                "the replacement asks its entry point for the guard"
            );
        }

        /// While a Worker is starting behind the egress guard, its container is
        /// already running and its admission slot is still in flight. A
        /// reconcile that lists the running container must not count the same
        /// Worker as both active and in flight.
        #[tokio::test]
        async fn a_starting_worker_is_counted_once_across_reconcile_and_in_flight() {
            const THIRD: &str = "01a22339-d491-72c4-96c4-aa076e308e2b";
            let fx = StandaloneFixture::new();
            fx.fake.seed_image(IMAGE, "sha256:current");
            fx.fake
                .push_container(fx.bind_worker_info(COMPUTER, None, true, "sha256:current"));
            fx.fake
                .push_container(fx.bind_worker_info(OTHER, None, false, "sha256:current"));
            fx.fake
                .push_container(fx.bind_worker_info(THIRD, None, false, "sha256:current"));
            let sup = fx.supervisor_with_egress_limits(
                "neha-workers",
                None,
                false,
                EgressMode::Auto,
                Some(3),
                Some(4),
            );
            sup.sync_active_workers().await;
            assert_eq!(sup.observed_active(), 1);

            let inspect_gate = fx.fake.gate_running_inspect();
            let starting = {
                let sup = Arc::clone(&sup);
                tokio::spawn(async move { sup.start_worker(OTHER, None, 0).await })
            };
            // The guard's poll sees OTHER running while the start still holds
            // its in-flight slot.
            inspect_gate.reached.notified().await;
            assert_eq!(sup.lock_admission().in_flight_len(), 1);
            sup.sync_active_workers().await;
            let snapshot = sup.capacity_snapshot();
            assert_eq!(
                snapshot.active, 1,
                "the reconcile counts the starting Worker through its in-flight slot, not the active set"
            );
            assert_eq!(
                snapshot.pressure,
                CapacityPressure::Normal,
                "one active and one in-flight Worker of three slots is not full"
            );

            let third = {
                let sup = Arc::clone(&sup);
                tokio::spawn(async move { sup.start_worker(THIRD, None, 0).await })
            };
            for _ in 0..10_000 {
                if sup.lock_admission().in_flight_len() == 2 {
                    break;
                }
                tokio::task::yield_now().await;
            }
            assert_eq!(
                sup.lock_admission().in_flight_len(),
                2,
                "a third start is admitted because the starting Worker occupies one slot, not two"
            );
            inspect_gate.release.notify_one();
            assert_eq!(
                starting.await.unwrap().unwrap(),
                StartWorkerOutcome::Started
            );
            assert_eq!(third.await.unwrap().unwrap(), StartWorkerOutcome::Started);
            assert_eq!(sup.observed_active(), 3);
        }

        /// Recreating a running unguarded Worker removes its container; the
        /// slot must be released and the queued Worker behind it promoted.
        #[tokio::test]
        async fn recreating_a_running_unguarded_worker_releases_its_slot() {
            let fx = StandaloneFixture::new();
            fx.fake.seed_image(IMAGE, "sha256:current");
            let mut unguarded = fx.bind_worker_info(COMPUTER, None, true, "sha256:current");
            unguarded["Config"]["Env"]
                .as_array_mut()
                .unwrap()
                .retain(|entry| entry.as_str() != Some(&format!("{WORKER_EGRESS_GUARD_ENV}=1")));
            fx.fake.push_container(unguarded);
            fx.fake
                .push_container(fx.bind_worker_info(OTHER, None, false, "sha256:current"));
            let sup = fx.supervisor_with_egress_limits(
                "neha-workers",
                None,
                false,
                EgressMode::Auto,
                Some(1),
                Some(4),
            );
            sup.sync_active_workers().await;
            assert_eq!(sup.observed_active(), 1);
            assert_eq!(
                sup.start_worker_with_request(OTHER, None, 0, &StartWorkerRequest::default())
                    .await
                    .unwrap(),
                StartWorkerOutcome::Queued {
                    retry_after: Duration::from_secs(2),
                    reason: "capacity_limit".to_owned(),
                    pressure: CapacityPressure::Full,
                }
            );
            assert_eq!(sup.capacity_snapshot().queued, 1);

            sup.ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &workspace(COMPUTER),
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap();

            assert!(
                !sup.lock_active_workers()
                    .contains(&WorkerKey::new(None, COMPUTER)),
                "the removed running Worker no longer holds a slot"
            );
            let snapshot = sup.capacity_snapshot();
            assert_eq!(snapshot.active, 0);
            assert_eq!(snapshot.queued, 0, "the queued Worker was promoted");
            assert_eq!(
                snapshot.pressure,
                CapacityPressure::Full,
                "the promoted reservation occupies the only slot"
            );
            assert_eq!(
                sup.start_worker_with_request(OTHER, None, 0, &StartWorkerRequest::default())
                    .await
                    .unwrap(),
                StartWorkerOutcome::Started,
                "the promoted Worker claims its slot"
            );
            assert_eq!(sup.observed_active(), 1);
        }

        /// The same check must not rebuild a Worker that already carries the
        /// guard variable: every connect would then restart a healthy Worker.
        #[tokio::test]
        async fn standalone_auto_reuses_a_running_worker_with_the_guard_env() {
            let fx = StandaloneFixture::new();
            fx.fake.seed_image(IMAGE, "sha256:current");
            fx.fake
                .push_container(fx.bind_worker_info(COMPUTER, None, true, "sha256:current"));
            let sup = fx.bind_supervisor("neha-workers", None);
            let ws = workspace(COMPUTER);

            let id = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap();

            assert_eq!(id, format!("seeded-{}", container_name(COMPUTER)));
            assert!(
                fx.fake.calls_matching("/containers/create").is_empty(),
                "a guarded running Worker is reused"
            );
            assert!(fx.fake.calls_matching("force=1").is_empty());
        }

        /// `open` is the explicit unfiltered mode and keeps working with an
        /// image that has no guard label.
        #[tokio::test]
        async fn standalone_open_accepts_an_image_without_the_guard_label() {
            let fx = StandaloneFixture::new();
            fx.fake.seed_image_without_guard(IMAGE, "sha256:old");
            let sup = fx.supervisor_with_egress("neha-workers", None, false, EgressMode::Open);
            let ws = workspace(COMPUTER);

            sup.ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .expect("open mode does not require the guard label");
        }

        #[tokio::test]
        async fn standalone_delete_and_batch_delete_handle_keep_data_and_local_isolation() {
            let fx = StandaloneFixture::new();
            let single_ws = fx.workspaces.path().join(COMPUTER);
            std::fs::create_dir(&single_ws).unwrap();
            fx.fake
                .push_container(fx.bind_worker_info(COMPUTER, None, false, "sha256:current"));
            let sup = fx.bind_supervisor("neha-workers", None);

            assert!(sup.delete_worker(COMPUTER, None, 0).await.unwrap());
            assert!(!single_ws.exists());
            assert!(!sup.delete_worker(COMPUTER, None, 0).await.unwrap());

            // Batch delete: Standalone Space containers + one Local container
            // sharing the same Space label.
            let space_ws = fx.spaces.path().join(SPACE).join("workspaces");
            std::fs::create_dir_all(space_ws.join(COMPUTER)).unwrap();
            std::fs::write(space_ws.join("sentinel.txt"), "keep me").unwrap();
            fx.fake.push_container(fx.bind_worker_info(
                COMPUTER,
                Some(SPACE),
                true,
                "sha256:current",
            ));
            fx.fake
                .seed_space_worker(SPACE, FOREIGN, true, "sha256:local");

            // Seed failed reset on SPACE and another Space to verify scoping.
            let other_space = "01a22339-d491-72c4-96c4-aa076e308e30";
            sup.begin_reset(COMPUTER, Some(SPACE)).unwrap();
            sup.finish_reset(COMPUTER, Some(SPACE), 1, false).unwrap();
            sup.begin_reset(OTHER, Some(other_space)).unwrap();

            // keep_data = true removes Standalone worker, skips Local worker,
            // preserves workspace files AND preserves failed reset state.
            sup.delete_space_workers(SPACE, true, 0).await.unwrap();
            assert_eq!(
                std::fs::read_to_string(space_ws.join("sentinel.txt")).unwrap(),
                "keep me"
            );
            assert_eq!(
                sup.reset_status(COMPUTER, Some(SPACE)).unwrap(),
                (ResetState::Failed, 1)
            );
            assert!(matches!(
                sup.start_worker(COMPUTER, Some(SPACE), 0).await,
                Err(Error::Conflict(_))
            ));
            {
                let state = fx.fake.state.lock().unwrap();
                assert_eq!(state.containers.len(), 1);
                assert_eq!(
                    state.containers[0]["Config"]["Labels"][LOCAL_OWNER_LABEL],
                    LOCAL_OWNER_VALUE
                );
            }
            // Verify Docker filter carries ONLY neha.worker=1 & neha.space_id.
            let list_call = fx.fake.calls_matching("/containers/json").pop().unwrap();
            assert!(!list_call.path.contains(LOCAL_OWNER_LABEL));

            // keep_data = false purges workspace and clears ONLY SPACE's reset state.
            sup.delete_space_workers(SPACE, false, 0).await.unwrap();
            assert!(!space_ws.exists());
            assert_eq!(
                sup.reset_status(COMPUTER, Some(SPACE)).unwrap(),
                (ResetState::None, 0)
            );
            assert_eq!(
                sup.reset_status(OTHER, Some(other_space)).unwrap(),
                (ResetState::Running, 1)
            );
        }

        #[tokio::test]
        async fn independent_computers_can_share_the_space_gate_while_cleanup_is_exclusive() {
            let fx = StandaloneFixture::new();
            let sup = fx.bind_supervisor("neha-workers", None);

            // Two different Computers in the same Space acquire locks concurrently.
            let first_lock = sup.locks.computer(Some(SPACE), COMPUTER).unwrap();
            let second_lock = sup.locks.computer(Some(SPACE), OTHER).unwrap();
            // Exclusive Space cleanup conflicts while Computers hold shared locks.
            assert!(matches!(
                sup.delete_space_workers(SPACE, true, 0).await,
                Err(Error::Conflict(_))
            ));
            drop(first_lock);
            drop(second_lock);

            // While cleanup holds exclusive Space lock, ensure conflicts with 409.
            let exclusive = sup.locks.space_exclusive(SPACE).unwrap();
            let ws = format!("spaces/{SPACE}/workspaces/{COMPUTER}");
            assert!(matches!(
                sup.ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: Some(SPACE),
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await,
                Err(Error::Conflict(_))
            ));
            drop(exclusive);
        }

        #[tokio::test]
        async fn standalone_batch_delete_is_idempotent_on_disappearing_workers_and_surfaces_partial_failure()
         {
            struct ScriptedDocker {
                calls: Mutex<Vec<(DockerMethod, String)>>,
                mode: &'static str,
            }
            impl Docker for ScriptedDocker {
                fn call<'a>(
                    &'a self,
                    request: DockerRequest,
                ) -> BoxFuture<'a, Result<Value, DockerError>> {
                    // This script models disappearing Workers, not transfer resources.
                    if request.method == DockerMethod::Get && request.path.contains("neha.transfer")
                    {
                        return Box::pin(async move {
                            Ok(if request.path.starts_with("/volumes?") {
                                json!({"Volumes": []})
                            } else {
                                json!([])
                            })
                        });
                    }
                    let mut calls = self.calls.lock().unwrap();
                    calls.push((request.method, request.path.clone()));
                    let index = calls.len();
                    drop(calls);
                    Box::pin(async move {
                        match self.mode {
                            "disappear" => {
                                if request.method == DockerMethod::Get {
                                    return Ok(if index == 1 {
                                        json!([{"Id": "gone"}])
                                    } else {
                                        json!([])
                                    });
                                }
                                Err(DockerError::http(&request, 404, "not found"))
                            }
                            "partial_failure" => {
                                if request.method == DockerMethod::Get {
                                    return Ok(json!([{"Id": "one"}, {"Id": "two"}]));
                                }
                                if request.path == "/containers/two/stop?t=3" {
                                    return Err(DockerError::http(&request, 500, "daemon error"));
                                }
                                Ok(Value::Null)
                            }
                            _ => unreachable!(),
                        }
                    })
                }
                fn stream<'a>(
                    &'a self,
                    _request: DockerRequest,
                ) -> BoxFuture<'a, Result<(), DockerError>> {
                    Box::pin(async { Ok(()) })
                }
            }

            let spaces = TempDir::new().unwrap();
            let workspaces = TempDir::new().unwrap();
            let host_data = TempDir::new().unwrap();
            let make_sup = |mode: &'static str| {
                let docker = Arc::new(ScriptedDocker {
                    calls: Mutex::new(Vec::new()),
                    mode,
                });
                let sup = Supervisor::new(
                    Arc::clone(&docker) as Arc<dyn Docker>,
                    Settings {
                        mode: RuntimeMode::Standalone,
                        image: IMAGE.to_owned(),
                        worker_bin: None,
                        image_allowlist: "worker:".parse().unwrap(),
                        pull_missing: false,
                        storage: StorageBackend::HostBind {
                            host_data_dir: host_data.path().to_path_buf(),
                            workspaces_dir: workspaces.path().to_path_buf(),
                            spaces_dir: spaces.path().to_path_buf(),
                        },
                        network: "neha-workers".to_owned(),
                        egress: Some(EgressMode::Auto),
                        extra_hosts: Vec::new(),
                        bridge_port: 0,
                        space_url: Some("http://space:7337".to_owned()),
                        public_host: None,
                        resources: Resources::default(),
                        max_active: None,
                        max_queue: None,
                    },
                    Arc::new(RwLock::new(None)),
                );
                (sup, docker)
            };

            let (sup, docker) = make_sup("disappear");
            sup.delete_space_workers(SPACE, true, 0).await.unwrap();
            sup.delete_space_workers(SPACE, true, 0).await.unwrap();
            {
                let calls = docker.calls.lock().unwrap();
                assert_eq!(
                    calls.iter().map(|(m, _)| *m).collect::<Vec<_>>(),
                    vec![
                        DockerMethod::Get,
                        DockerMethod::Post,
                        DockerMethod::Delete,
                        DockerMethod::Get
                    ]
                );
                assert_eq!(calls[1].1, "/containers/gone/stop?t=3");
                assert_eq!(calls[2].1, "/containers/gone?force=1");
            }

            let (sup, docker) = make_sup("partial_failure");
            let error = sup.delete_space_workers(SPACE, true, 0).await.unwrap_err();
            assert_eq!(error.status(), axum::http::StatusCode::BAD_GATEWAY);
            let calls = docker.calls.lock().unwrap();
            assert_eq!(
                calls.iter().map(|(m, _)| *m).collect::<Vec<_>>(),
                vec![
                    DockerMethod::Get,
                    DockerMethod::Post,
                    DockerMethod::Delete,
                    DockerMethod::Post,
                ]
            );
        }
    }

    #[tokio::test]
    async fn start_refuses_a_stopped_worker_after_the_image_allowlist_tightens() {
        let fake = Fake::new();
        let custom = "ghcr.io/suraciii/neha-worker:custom";
        let custom_id = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        fake.seed_image(custom, custom_id);
        let permissive = supervisor_with_settings(
            Arc::clone(&fake),
            true,
            None,
            "ghcr.io/suraciii/neha-worker".parse().unwrap(),
            None,
            None,
        );
        ensure_with_image(&permissive, COMPUTER, Some(custom))
            .await
            .unwrap();

        // `pull_missing` resolved `Config.Image` to the `sha256:` ID while
        // `plan_worker` recorded the validated reference in `neha.image`.
        {
            let state = fake.state.lock().unwrap();
            assert_eq!(state.containers[0]["Config"]["Image"], custom_id);
            assert_eq!(
                state.containers[0]["Config"]["Labels"][WORKER_IMAGE_LABEL],
                custom
            );
        }

        let tightened = supervisor_with_settings(
            Arc::clone(&fake),
            true,
            None,
            WorkerImageAllowlist::default(),
            None,
            None,
        );
        let error = tightened.start_worker(COMPUTER, None, 1).await.unwrap_err();
        assert!(
            matches!(error, Error::BadRequest(ref message) if message.contains("not allowed")),
            "{error:?}"
        );
        assert!(
            fake.calls_matching("/start").is_empty(),
            "a disallowed stopped container must never be started"
        );
        assert_eq!(tightened.observed_active(), 0);
    }

    #[tokio::test]
    async fn start_enforces_the_image_allowlist_for_legacy_containers_without_image_label() {
        let fake = Fake::new();
        let default_id = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
        let evil_id = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
        fake.seed_image(IMAGE, default_id);

        // Legacy container with a disallowed tag and no `neha.image` label is refused.
        let mut disallowed_tag = worker_info(COMPUTER, None, false, evil_id);
        disallowed_tag["Config"]["Image"] = json!("evil.example/worker:latest");
        fake.push_container(disallowed_tag);

        // Legacy container created with a resolved `sha256:` ID for a non-default image is refused.
        let mut disallowed_id = worker_info(OTHER, None, false, evil_id);
        disallowed_id["Config"]["Image"] = json!(evil_id);
        fake.push_container(disallowed_id);

        // Legacy default-image container with a tag still starts.
        let default_tag_computer = "01a22339-d491-72c4-96c4-aa076e308e2a";
        fake.push_container(worker_info(default_tag_computer, None, false, default_id));

        // Legacy default-image container with a resolved `sha256:` ID still starts.
        let default_id_computer = "01a22339-d491-72c4-96c4-aa076e308e2b";
        let mut default_resolved = worker_info(default_id_computer, None, false, default_id);
        default_resolved["Config"]["Image"] = json!(default_id);
        fake.push_container(default_resolved);

        let supervisor = supervisor_with_settings(
            Arc::clone(&fake),
            true,
            None,
            WorkerImageAllowlist::default(),
            None,
            None,
        );

        for refused in [COMPUTER, OTHER] {
            let error = supervisor.start_worker(refused, None, 1).await.unwrap_err();
            assert!(
                matches!(error, Error::BadRequest(ref message) if message.contains("not allowed")),
                "{refused}: {error:?}"
            );
        }
        assert!(
            fake.calls_matching("/start").is_empty(),
            "disallowed legacy containers must not reach Docker /start"
        );

        assert_eq!(
            supervisor
                .start_worker(default_tag_computer, None, 1)
                .await
                .unwrap(),
            StartWorkerOutcome::Started
        );
        assert_eq!(
            supervisor
                .start_worker(default_id_computer, None, 1)
                .await
                .unwrap(),
            StartWorkerOutcome::Started
        );
        assert_eq!(fake.calls_matching("/start").len(), 2);
    }
}
