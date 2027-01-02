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
mod tests;
