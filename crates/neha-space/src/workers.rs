//! Provisioning and lifecycle for worker-backed Hosted Computers.
//!
//! A containerized Hosted Space has no bubblewrap and no Docker socket. A
//! Supervisor owns the Docker API, creates one worker container per Hosted
//! Computer, and starts or stops it on this process's request. The Space
//! records the same Computer either way; only the runtime behind it changes.
//!
//! A worker gets a Computer token from the Space's sealed database state. The
//! token is generated once and handed to the Supervisor with a Workspace path
//! relative to the deployment's data directory.

pub(crate) mod archive;
mod reset;

use neha_supervisor_client::ResetPoll;
#[cfg(test)]
pub(crate) use neha_supervisor_client::WorkspaceArchiveTimings;
pub(crate) use neha_supervisor_client::{
    ArchiveStatus, CancelArchiveOutcome, ERROR_BACKOFF_MAX, RestoreStart, RestoreStatus,
    START_RETRY_BACKOFF, SupervisorClient, TransferPostOutcome, TransferState,
    TransferStatusOutcome, WARN_REPEAT_INTERVAL, build_http_client,
};
pub use neha_supervisor_client::{
    CreateOutcome, ResetError, StartError, StartOutcome, WorkerConfig, stop_space_workers,
    workers_disabled_from_env, workers_disabled_from_lookup,
};
pub use reset::WorkerResetLease;

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;

use neha::clock::Clock;
use neha::id::Id;
use neha::time::Timestamp;
use neha_supervisor_client::{
    CapacityPressure, CapacitySnapshot, StartPriority, StartWorkerRequest,
};

use crate::state::SharedRuntime;
use neha::diagnostics::scrub_error;

use crate::computer_link::ComputerLinks;
use neha_record_sql::store::StoreError;
use neha_record_sql::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

/// How long a manual Wake holds a Desktop awake without work.
///
/// Ten minutes covers a User who is reading the screen or about to connect;
/// the idle timer then takes over again.
const WAKE_HOLD: Duration = Duration::from_secs(10 * 60);

/// The user-facing refusal when a Hosted Worker cannot start because the
/// Supervisor's active slot queue is full or the wait for a slot ran out.
///
/// The shared wording lives in [`neha::computer::HOSTED_COMPUTER_BUSY_REFUSAL`]
/// so push notifications and the Automation reducer match the same
/// sentence the UI does.
pub(crate) const QUEUE_EXHAUSTED_MESSAGE: &str = neha::computer::HOSTED_COMPUTER_BUSY_REFUSAL;

/// How long a Computer that yielded its queued Run to the background keeps a
/// Supervisor queue seat without a live Run behind it.
///
/// The seat holds the User's original queue time, so the Computer keeps its
/// place while the User chats. Ten minutes is a hard cap: a User who never
/// comes back must not keep a slot of a shared Worker pool forever.
pub(crate) const BACKGROUND_WAKE_TTL: Duration = Duration::from_secs(10 * 60);

/// How long a Computer that came online for a background wake is protected
/// from pressure-driven idle reclamation.
///
/// The Wake's Chat turn is one Model call after the channel is up; three
/// minutes covers a slow provider without leaving an unused Worker billed.
pub(crate) const READY_GRACE: Duration = Duration::from_secs(3 * 60);

/// How long a wake handed to the background may stay pending before a Computer
/// comes online. Older wakes are dropped instead of waking a Chat much later.
pub(crate) const DEFERRED_WAKE_TTL: Duration = Duration::from_secs(15 * 60);

/// How long a recorded Supervisor queue refusal still shapes a new Chat Run's
/// prompt as [`HostedComputerAvailability::Busy`]. After this window, a quiet
/// prompt returns to normal rather than warning forever after capacity clears.
pub(crate) const QUEUE_REJECTED_PROMPT_TTL: Duration = Duration::from_secs(5 * 60);

/// The input one ready-Computer wake gives its Run.
///
/// It is presented as the Run's last User turn, so the Model reads the work it
/// already did plus everything the Chat said since, then decides whether to
/// continue, ask once, or stay silent with `NO_REPLY`.
pub(crate) const COMPUTER_READY_WAKE_PROMPT: &str = "\
[Hosted Computer ready] Your Hosted Computer is now online and ready. Review the recent \
conversation since the earlier request paused while waiting for the Computer:
- If the User still wants that work done (incorporating any changes or details discussed \
since then), proceed directly without asking for redundant confirmation.
- If it is genuinely unclear whether the User still wants it, ask briefly in one plain \
sentence.
- If the User cancelled it, already got what they needed, or moved on to something else, \
reply with exact `NO_REPLY` so nothing is posted. Use `NO_REPLY` only when this turn called \
no tool at all; once a tool has run, answer in one short plain sentence instead.";

/// Test-only hook forcing one `ComputerReset` command settlement to fail so
/// tests can verify settle-before-release and recovery settlement.
#[cfg(any(test, feature = "test-support"))]
static FAIL_RESET_SETTLES: std::sync::LazyLock<Mutex<HashSet<Id>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashSet::new()));

/// Fails the next foreground `settle_command` for `command` once, for tests.
#[cfg(any(test, feature = "test-support"))]
pub fn fail_next_reset_settle_for_test(command: Id) {
    FAIL_RESET_SETTLES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(command);
}

/// Consumes a one-shot settle-failure injection for `command`, if armed.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn take_fail_reset_settle_for_test(command: Id) -> bool {
    FAIL_RESET_SETTLES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&command)
}

/// The lifecycle of a worker-backed Desktop as this Space knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerPhase {
    /// No worker is running.
    Asleep,
    /// The Supervisor accepted the Worker's start but has no active slot for
    /// it yet; the Space polls again after the Supervisor's retry window.
    Queued,
    /// A start was asked for and the channel is not up yet.
    Starting,
    /// The worker runs and its channel is up.
    Awake,
}

/// Why one Computer is draining its Worker, and when it must stop.
#[derive(Clone, Debug)]
struct DrainState {
    /// The Hosted Compute refusal relayed to Runs and clients.
    reason: String,
    /// The stable machine code naming that refusal.
    code: DrainCode,
    /// Monotonic per-Computer generation. Every mark bumps it, even when the
    /// reason and code are unchanged, so a conditional clear can tell a new
    /// refusal from the mark it captured before admission.
    generation: u64,
    /// When the drain stops waiting for in-flight Actions.
    deadline: Option<Instant>,
}

/// The stable machine code naming why Hosted Compute refused a Computer.
///
/// A viewer reports it next to the privacy-safe reason, so a client can react
/// to the cause without parsing prose.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DrainCode {
    /// The Operator paused Hosted Computers deployment-wide.
    ComputePaused,
    /// The Space's Deployment credit is exhausted or its hosted access is
    /// suspended by the Operator.
    CreditSuspended,
    /// The Computer owner reached their monthly Space spending limit.
    #[default]
    QuotaExceeded,
    /// The policy or spend store could not be read (fail-closed).
    Unavailable,
}

impl DrainCode {
    /// The typed screen error code a viewer sends to its client.
    #[must_use]
    pub const fn screen_error_code(self) -> neha_space_api::ScreenErrorCode {
        match self {
            Self::ComputePaused => neha_space_api::ScreenErrorCode::ComputePaused,
            Self::CreditSuspended => neha_space_api::ScreenErrorCode::CreditSuspended,
            Self::QuotaExceeded => neha_space_api::ScreenErrorCode::QuotaExceeded,
            Self::Unavailable => neha_space_api::ScreenErrorCode::Unavailable,
        }
    }

    /// The code a viewer sends to its client.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        self.screen_error_code().as_str()
    }

    /// The code naming one Hosted Compute refusal.
    #[must_use]
    pub fn for_refusal(refusal: &neha_record::billing::ComputeRefusal) -> Self {
        use neha_record::billing::ComputeRefusal;

        match refusal {
            ComputeRefusal::Paused => Self::ComputePaused,
            ComputeRefusal::AccountCreditExhausted { .. }
            | ComputeRefusal::AccountSuspended { .. } => Self::CreditSuspended,
            ComputeRefusal::OwnerLimitExceeded { .. } => Self::QuotaExceeded,
            ComputeRefusal::StoreUnavailable => Self::Unavailable,
        }
    }
}

/// Why one Hosted Computer is draining, as a client sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrainView {
    /// The privacy-safe reason relayed to viewers and queued Runs.
    pub reason: String,
    /// The stable machine code naming the refusal.
    pub code: DrainCode,
}

/// The running Computers one billing event must re-check.
#[derive(Default)]
pub(crate) struct BillingRecheck {
    /// Re-check every Computer because the shared Space credit changed.
    pub(crate) all: bool,
    /// Re-check only these owners' Computers because their monthly limit
    /// changed.
    pub(crate) owners: std::collections::HashSet<Id>,
}

/// The one worker runtime a Space uses: the Supervisor client, each Desktop's
/// phase, and the manual holds that keep a Desktop awake without work.
/// Run demand per Computer: `computer -> { run -> demand }`.
type RunDemands = Mutex<HashMap<Id, HashMap<Id, RunDemand>>>;

/// What a Worker reset needs from the Space that hosts the Worker runtime.
///
/// The Worker manager is Tier 2 and the Space server is Tier 3, so background
/// reset recovery settles its command, releases its live mark, and wakes
/// waiting Runs through this narrow seam.
pub(crate) trait WorkerResetHost: Send + Sync {
    /// Settles the reset command once its completion is confirmed.
    fn settle_reset_command<'a>(
        &'a self,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'a, Result<(), StoreError>>;

    /// Ends the live reset state, marking the command failed when the reset
    /// failed.
    fn finish_reset_state(&self, computer: Id, command: Id, failed: bool);

    /// Wakes every waiting Run after the reset mark is released.
    fn wake_reset_runs(&self);
}

/// Why one Run holds demand for a Hosted Computer's Worker.
///
/// The kind is fixed by the first acquisition for a Run and decides which idle
/// window applies after the demand ends: interactive work keeps the full
/// window, a quiet Watcher check only the short one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DemandKind {
    /// Interactive Computer work: a User's tool call, a Wake, or a screen.
    Interactive,
    /// A quiet Watcher check.
    Watcher,
}

/// One Run's demand for one Computer.
struct RunDemand {
    /// The User the Run acts for; the first holder's identity is kept.
    acting: Id,
    /// How many guards this Run currently holds for the Computer.
    holders: usize,
    /// Why this Run needs the Worker.
    kind: DemandKind,
}

pub struct WorkerRuntime {
    pub(crate) config: WorkerConfig,
    client: SupervisorClient,
    clock: RwLock<Arc<dyn Clock>>,
    epoch: AtomicU64,
    resets: Mutex<HashMap<Id, reset::TrackedReset>>,
    phases: Mutex<HashMap<Id, WorkerPhase>>,
    held_until: Mutex<HashMap<Id, Hold>>,
    /// Interactive state recorded for each Computer since its current Worker
    /// booted: when real interactive work last arrived and a generation
    /// naming the latest mark.
    ///
    /// The interactive clock is separate from the manager's work clock: real
    /// interactive work records its own time, so a 50ms command that finishes
    /// between two manager ticks still refreshes the longer interactive idle
    /// window. A manual Wake's hold keeps the Desktop awake for its window but
    /// records no interactive work, and a silent Watcher check is not
    /// interactive either: both keep only the short Watcher idle window once
    /// the Worker is up. A stop clears the entry only when its generation is
    /// unchanged, so a new Wake, viewer, or Run that marks the Computer while
    /// the stop is in flight keeps its state.
    interactive: Mutex<HashMap<Id, InteractiveState>>,
    /// Monotonic generation source for [`Self::interactive`], never reset on
    /// clear so a stop cannot mistake a later mark for the one it observed.
    interactive_generation: AtomicU64,
    /// Computers whose Worker image the Supervisor is pulling.
    pulling: Mutex<HashSet<Id>>,
    /// The create failure that ended each Computer's image pull, so a waiting
    /// viewer can fail fast instead of waiting out the long pull budget. The
    /// observation time scopes the failure to the watch that saw it.
    pull_failure: Mutex<HashMap<Id, PullFailure>>,
    /// The latest Supervisor create, ensure, or start failure for each
    /// Computer, tagged with a monotonic generation so a waiting Hosted
    /// Computer bind can tell a fresh failure from one recorded before it
    /// acquired demand.
    start_failure: Mutex<HashMap<Id, StartFailure>>,
    /// Monotonic generation counter for [`Self::start_failure`], never reset
    /// on removal so clear-and-re-fail never collides with a prior generation.
    start_failure_generation: AtomicU64,
    /// The Hosted Worker queue refused a start for each Computer. A waiting
    /// Run bind or screen viewer ends at once with the stable queue refusal
    /// instead of waiting out the attach window; the generation lets a wait
    /// ignore a refusal recorded before its demand.
    queue_rejected: Mutex<HashMap<Id, QueueRejected>>,
    /// Monotonic generation counter for [`Self::queue_rejected`], never reset
    /// on removal so clear-and-refuse never collides with a prior generation.
    queue_rejected_generation: AtomicU64,
    /// Bumped whenever a Computer's queue refusal is recorded or cleared.
    queue_rejected_changes: tokio::sync::watch::Sender<u64>,
    /// The Supervisor's latest Hosted Worker capacity pressure, shared by
    /// this Space's workers. Zero is `normal`.
    capacity_pressure: AtomicU8,
    /// Runs currently blocked inside a Hosted Computer bind while its Worker
    /// waits in the Supervisor queue: `run -> computer`.
    ///
    /// Only a Run with a `Waiting` entry here and a Computer in
    /// [`WorkerPhase::Queued`] may yield its place to a newer Chat message; a
    /// Run that already holds a channel and is executing actions is never in
    /// this table, so it can never be interrupted by one.
    queued_binds: Mutex<HashMap<Id, QueuedBind>>,
    /// Monotonic generation for [`Self::queued_binds`], never reset, so a bind
    /// that ends does not delete a newer bind of the same Run.
    queued_bind_generation: AtomicU64,
    /// Bumped whenever a claimed queued bind is released or committed so a
    /// waiting bind wakes immediately instead of polling.
    queued_bind_changes: tokio::sync::watch::Sender<u64>,
    /// Unified per-Computer background queue state: the queue seat deadline,
    /// the deferred Chat wakes waiting for the Computer to come online, and
    /// the ready grace window protecting a newly online Worker from pressure
    /// reclamation. Kept under one mutex so seat/wake/grace transitions are
    /// atomic and concurrent yields/clears cannot clobber each other.
    background_wakes: Mutex<HashMap<Id, BackgroundWakeState>>,
    /// When the Supervisor asked this Computer's next create to wait until.
    create_after: Mutex<HashMap<Id, Instant>>,
    /// Bumped on every image-pull state transition, so waiting viewers wake
    /// instead of polling the state.
    pull_changes: tokio::sync::watch::Sender<u64>,
    /// Bumped whenever a Computer's start failure is recorded or cleared, so
    /// waiting Hosted Computer binds wake immediately.
    start_failure_changes: tokio::sync::watch::Sender<u64>,
    /// Computers whose Worker stopped and must be compared with the current
    /// image and resources before it starts again.
    reconcile: Mutex<HashSet<Id>>,
    /// Wakes the manager as soon as demand appears instead of waiting out its
    /// idle reconcile interval.
    demand: tokio::sync::Notify,
    /// Computers whose error backoff should be cleared on the next manager
    /// pass because new explicit demand (Wake or Run demand) arrived.
    backoff_resets: Mutex<HashSet<Id>>,
    /// Set by Space-wide `notify_demand()` calls so explicit Space-level
    /// triggers clear error backoff; releasing demand (`RunDemandGuard::drop`)
    /// deliberately leaves this false.
    backoff_reset_all: AtomicBool,
    /// Set when another resource spent the shared credit or limit, so the
    /// manager re-checks every running Computer before its next slice.
    billing_recheck_all: AtomicBool,
    /// Active Run demand per Computer: `computer -> { run -> (acting, holders) }`.
    ///
    /// A Run acquires one guard when it first needs a Worker-backed Computer
    /// and releases it when that turn ends. A short-lived auxiliary runtime
    /// (a transfer target) may hold a second guard for the same pair, so the
    /// count keeps the demand until the last holder drops it. This is the only
    /// evidence that a Worker must stay up for Run work; a queued, waiting, or
    /// purely textual Run does not appear here.
    run_demands: RunDemands,
    /// Owners whose monthly limit a Space Model call may have reached, so the
    /// manager re-checks only their running Computers.
    billing_recheck_owners: Mutex<HashSet<Id>>,
    /// Computers whose Hosted Compute eligibility was revoked: they take no
    /// new Worker and stop the running one after its in-flight Action.
    draining: Mutex<HashMap<Id, DrainState>>,
    /// Monotonic drain generation across clears and re-marks. A per-Computer
    /// counter reset on removal would repeat a generation after an ABA.
    drain_generation: std::sync::atomic::AtomicU64,
    /// Bumped on every drain-state transition, so a viewer waiting for a
    /// sleeping Computer ends at once instead of waiting out the attach limit.
    drain_changes: tokio::sync::watch::Sender<u64>,
    /// The Space's channel table, so a drain-state change invalidates live
    /// client views of a Computer. Absent in a runtime built without a server.
    links: Mutex<Option<Weak<ComputerLinks>>>,
    /// One async lock per Computer, held across the whole Supervisor
    /// lifecycle operation the manager or a command drives, so the two never
    /// interleave create, start, stop, delete, or reset for one Computer.
    ///
    /// Stored as [`Weak`] so deleted or idle Computers do not accumulate
    /// unboundedly in a long-lived Space process.
    lifecycle: Mutex<HashMap<Id, Weak<tokio::sync::Mutex<()>>>>,
    /// Process-local mirror of the Workspace archive ledger and the in-flight
    /// archive/restore bookkeeping the manager, commands, viewers, and the
    /// Run binder read without touching the database.
    ///
    /// The durable ledger stays authoritative on restart; the manager reloads
    /// every row when it starts and the mirror follows each committed
    /// transition. A row absent from the mirror treats its Computer as
    /// `Active` with no archive deadline.
    archive: Mutex<ArchiveMemory>,
    /// Test-only deterministic archive nonce counter; production uses a
    /// random Id per archive start.
    #[cfg(test)]
    archive_nonce: AtomicU64,
}

/// One Computer's in-memory Workspace transfer bookkeeping.
#[derive(Clone, Debug, Default)]
pub(crate) struct TransferRun {
    /// Wall-clock microseconds when the current attempt started.
    pub(crate) started_at: i64,
    /// When the manager last polled the Supervisor for this attempt.
    pub(crate) last_poll: Option<Instant>,
    /// Consecutive failures since the last success or backoff.
    pub(crate) failures: u32,
    /// Wall-clock instant before which no new attempt may start.
    pub(crate) retry_after: Option<Timestamp>,
    /// The restore generation currently recorded on the fresh PVC.
    pub(crate) restore_generation: Option<i64>,
    /// Whether the waiting restore budget was already reported exhausted.
    pub(crate) restore_timeout_reported: bool,
    /// Whether the Supervisor answered 404 for restore (an older Supervisor).
    pub(crate) restore_unsupported: bool,
    /// The archive generation this run belongs to.
    pub(crate) archive_generation: Option<i64>,
    /// The archive generation for which the manager already asked the
    /// Supervisor to cancel. A generation is asked at most once, so an
    /// unsupported, refused, or failed answer keeps the original wait path
    /// without reissuing the request on every tick.
    pub(crate) cancel_attempted_generation: Option<i64>,
    /// Whether an archived Worker's residual PVC still needs a Supervisor
    /// delete after a failed release.
    pub(crate) pending_cleanup: bool,
    /// When `pending_cleanup` was first set, for the bounded passivation guard.
    pub(crate) cleanup_pending_since: Option<i64>,
}

/// One unreferenced archive object waiting for a bounded background delete
/// retry, with its failure count and next eligible instant.
#[derive(Clone, Debug)]
pub(crate) struct OrphanDelete {
    /// Archive object key.
    pub(crate) key: String,
    /// Abort this multipart upload before deleting the unreferenced key.
    pub(crate) upload_id: Option<String>,
    /// Consecutive failed delete attempts.
    pub(crate) failures: u32,
    /// Wall-clock microsecond instant before which no retry may run.
    pub(crate) next_retry_at: i64,
}

/// The in-memory mirror of the Workspace archive ledger and transfer runs.
#[derive(Default)]
pub(crate) struct ArchiveMemory {
    /// The durable rows last loaded or written, keyed by Computer.
    pub(crate) rows: HashMap<Id, WorkspaceArchiveRow>,
    /// Per-Computer archive and restore attempt bookkeeping.
    pub(crate) runs: HashMap<Id, TransferRun>,
    /// Set when the durable archive ledger could not be read. Until a sync
    /// succeeds no Computer may create, start, or restore from an unknown
    /// ledger.
    pub(crate) ledger_unknown: bool,
    /// Archive objects whose best-effort delete failed (or is pending after a
    /// restore/archive failure), retried by the manager's bounded background
    /// retry instead of any Computer's tick.
    pub(crate) orphan_objects: Vec<OrphanDelete>,
    /// Test-only switch that makes the next ledger syncs fail.
    #[cfg(test)]
    pub(crate) fail_sync: bool,
}

/// One recorded pull failure and when this Space observed it.
struct PullFailure {
    message: String,
    at: Instant,
}

/// One recorded Supervisor start failure and its monotonic generation.
struct StartFailure {
    message: String,
    generation: u64,
}

/// One recorded Hosted Worker queue refusal, its generation, and when it was
/// recorded so prompt guidance expires after capacity clears.
struct QueueRejected {
    message: String,
    generation: u64,
    at: Instant,
}

/// Keeps one Run's demand for one Computer until the turn ends.
///
/// The guard is held by the runtime that first needed the Computer, so a
/// multi-step turn keeps its Worker up between actions. Dropping it (the Run
/// ended, failed, was cancelled, or entered `Waiting`) releases the demand and
/// lets the normal idle window stop the Worker.
pub(crate) struct RunDemandGuard {
    runtime: Arc<WorkerRuntime>,
    computer: Id,
    run: Id,
    /// Why this guard holds demand; a guard for a Run that already holds a
    /// Watcher demand must keep that kind rather than upgrade it.
    kind: DemandKind,
}

/// Removes one Run's queued-bind entry when its Hosted bind ends.
///
/// The guard carries the generation its bind recorded, so a bind that ends
/// after the same Run started a newer bind does not delete the newer entry.
pub(crate) struct QueuedBindGuard {
    runtime: Arc<WorkerRuntime>,
    run: Id,
    generation: u64,
}

impl QueuedBindGuard {
    /// Atomically claims victory for the bind over any concurrent yield.
    ///
    /// Returns `true` and removes the entry when the bind was still `Waiting`,
    /// meaning no send can yield this Run anymore and the caller may dispatch
    /// Computer actions safely. Returns `false` while a send holds a
    /// [`ClaimedQueuedBind`] (or already committed one): the bind must not
    /// return a live link and must wait for either stop or rollback.
    pub(crate) fn try_complete(&self) -> bool {
        let Ok(mut binds) = self.runtime.queued_binds.lock() else {
            return false;
        };
        let Some(entry) = binds.get(&self.run) else {
            return false;
        };
        if entry.generation != self.generation || entry.state != QueuedBindState::Waiting {
            return false;
        }
        binds.remove(&self.run);
        true
    }
}

impl Drop for QueuedBindGuard {
    fn drop(&mut self) {
        if let Ok(mut binds) = self.runtime.queued_binds.lock()
            && binds
                .get(&self.run)
                .is_some_and(|known| known.generation == self.generation)
        {
            binds.remove(&self.run);
        }
    }
}

/// Exclusive claim on a Run's queued Hosted bind while `message_send` commits
/// the batch that yields it.
///
/// While this guard is alive, [`QueuedBindGuard::try_complete`] returns `false`
/// so the bind cannot hand out a live channel and execute real Computer actions
/// behind the yield's back. Call [`Self::commit`] once the yield batch lands;
/// dropping without committing restores the bind to `Waiting` and wakes it.
pub(crate) struct ClaimedQueuedBind<'a> {
    runtime: &'a WorkerRuntime,
    run: Id,
    generation: u64,
    committed: bool,
}

impl ClaimedQueuedBind<'_> {
    /// Finalizes the yield after the batch ending the Run has committed.
    pub(crate) fn commit(mut self) {
        self.committed = true;
        if let Ok(mut binds) = self.runtime.queued_binds.lock()
            && binds
                .get(&self.run)
                .is_some_and(|known| known.generation == self.generation)
        {
            binds.remove(&self.run);
        }
        self.runtime.notify_queued_bind_change();
    }
}

impl Drop for ClaimedQueuedBind<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        if let Ok(mut binds) = self.runtime.queued_binds.lock()
            && let Some(known) = binds.get_mut(&self.run)
            && known.generation == self.generation
            && known.state == QueuedBindState::Yielding
        {
            known.state = QueuedBindState::Waiting;
        }
        self.runtime.notify_queued_bind_change();
    }
}

/// Unified per-Computer background queue seat, staged (uncommitted) wakes,
/// committed deferred wakes, and ready grace.
#[derive(Default)]
struct BackgroundWakeState {
    seat_until: Option<Instant>,
    /// Wakes staged before `append_confirming` commits: invisible to
    /// `observe_ready_background` and `yielded_run_for_conversation` until
    /// [`HandOffReceipt::commit`] promotes them into `wakes`.
    pending: Vec<DeferredComputerWake>,
    wakes: Vec<DeferredComputerWake>,
    ready_grace_until: Option<Instant>,
}

impl BackgroundWakeState {
    fn is_empty(&self) -> bool {
        self.seat_until.is_none()
            && self.pending.is_empty()
            && self.wakes.is_empty()
            && self.ready_grace_until.is_none()
    }
}

/// RAII guard for a staged background queue hand-off while `message_send`
/// commits the batch ending the yielded Run.
///
/// The queue seat (`seat_until`) is held immediately so demand never drops to
/// zero across the hand-off, while the wake itself stays in `pending` until
/// [`Self::commit`] promotes it to `wakes` and wakes the Worker manager.
/// Dropping without committing (on error, duplicate delivery, or future
/// cancellation) automatically retracts the staged wake without disturbing any
/// committed wake or active `ready_grace_until`.
pub(crate) struct HandOffReceipt<'a> {
    runtime: &'a WorkerRuntime,
    computer: Id,
    yielded_run_id: Id,
    previous_seat: Option<Instant>,
    committed: bool,
}

impl HandOffReceipt<'_> {
    /// Promotes the staged wake to committed `wakes` after the yield batch has
    /// landed in the record, then notifies the manager so a Worker that came
    /// online during the commit dispatches the wake immediately.
    pub(crate) fn commit(mut self) {
        self.committed = true;
        let now = self.runtime.clock().monotonic_now();
        let promoted = if let Ok(mut states) = self.runtime.background_wakes.lock()
            && let Some(entry) = states.get_mut(&self.computer)
            && let Some(pos) = entry
                .pending
                .iter()
                .position(|known| known.yielded_run_id == self.yielded_run_id)
        {
            let wake = entry.pending.remove(pos);
            entry
                .wakes
                .retain(|known| known.created_at + DEFERRED_WAKE_TTL > now);
            entry.wakes.retain(|known| {
                !(known.chat_id == wake.chat_id
                    && known.bot_id == wake.bot_id
                    && known.thread_id == wake.thread_id)
            });
            entry.wakes.push(wake);
            true
        } else {
            false
        };
        if promoted {
            self.runtime.notify_demand_for(self.computer);
        }
    }
}

impl Drop for HandOffReceipt<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let mut released = false;
        if let Ok(mut states) = self.runtime.background_wakes.lock()
            && let Some(entry) = states.get_mut(&self.computer)
        {
            let before = entry.pending.len();
            entry
                .pending
                .retain(|known| known.yielded_run_id != self.yielded_run_id);
            let removed = entry.pending.len() != before;
            // Only restore the prior seat when this rollback actually removed
            // its own staged wake, no other wakes remain, and no ready grace
            // is protecting an already-taken committed wake.
            if removed
                && entry.pending.is_empty()
                && entry.wakes.is_empty()
                && entry.ready_grace_until.is_none()
            {
                entry.seat_until = self.previous_seat;
                if entry.seat_until.is_none() {
                    released = true;
                }
            }
            if entry.is_empty() {
                states.remove(&self.computer);
            }
        }
        if released {
            self.runtime.notify_demand_released();
        }
    }
}

impl Drop for RunDemandGuard {
    fn drop(&mut self) {
        let empty = if let Ok(mut demands) = self.runtime.run_demands.lock() {
            let empty = match demands.get_mut(&self.computer) {
                Some(runs) => {
                    if let Some(demand) = runs.get_mut(&self.run) {
                        debug_assert_eq!(
                            demand.kind, self.kind,
                            "one Run's demand kind is fixed by its first acquisition"
                        );
                        demand.holders = demand.holders.saturating_sub(1);
                        if demand.holders == 0 {
                            runs.remove(&self.run);
                        }
                    }
                    runs.is_empty()
                }
                None => true,
            };
            if empty {
                demands.remove(&self.computer);
            }
            empty
        } else {
            false
        };
        if empty {
            // The manager re-reads demand before it stops; waking it lets the
            // idle transition happen promptly without resetting error backoff.
            self.runtime.notify_demand_released();
        }
    }
}

/// One Computer's interactive state since its current Worker booted.
#[derive(Clone, Copy, Debug)]
struct InteractiveState {
    /// Monotonic identity of the latest interactive mark, compared by a stop
    /// that raced it.
    generation: u64,
    /// When real interactive work last arrived. A manual Wake's hold is not
    /// work and leaves this untouched.
    last_activity: Option<Instant>,
}

/// One manual Wake's hold: when the User asked and when it ends on its own.
#[derive(Clone, Copy, Debug)]
struct Hold {
    started: Instant,
    until: Instant,
}

/// Lifecycle state of one Run's tracked queued bind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueuedBindState {
    /// Blocked in the Supervisor queue; may either complete on connect or be
    /// claimed by a foreground Chat message.
    Waiting,
    /// Claimed by a foreground Chat message whose yield batch is committing;
    /// the bind must not return a live channel while in this state.
    Yielding,
}

/// The Computer one Run is blocked on inside a Hosted bind, with the
/// generation that bind recorded.
#[derive(Clone, Copy, Debug)]
struct QueuedBind {
    computer: Id,
    generation: u64,
    state: QueuedBindState,
}

/// The Queued Run one User message yielded so the Chat can answer without the
/// Computer, and what a ready Computer must re-open when it comes online.
///
/// A Chat has one Run lane, so the yielded Run ends and its place in the
/// Computer's queue moves to the background instead: the record keeps this
/// note in memory only, because a Queue seat that outlived the process would
/// wake a Chat nobody is waiting in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeferredComputerWake {
    /// The Hosted Computer the yielded Run waited for.
    pub(crate) computer: Id,
    /// The Conversation the wake resumes in.
    pub(crate) chat_id: Id,
    /// The Bot whose Computer queued.
    pub(crate) bot_id: Id,
    /// The User the wake acts for.
    pub(crate) acting_user_id: Id,
    /// The Message the yielded Run answered: the wake anchors its Thread there.
    pub(crate) origin_message_id: Id,
    /// The Group or Board Thread, when the Chat is threaded.
    pub(crate) thread_id: Option<Id>,
    /// The UI locale the yielded Run recorded.
    pub(crate) locale: Option<String>,
    /// The User's session IANA timezone from the yielded Run, preserved so the
    /// ready wake does not fall back to UTC.
    pub(crate) session_time_zone: Option<String>,
    /// The Run that yielded its queue seat to the background.
    pub(crate) yielded_run_id: Id,
    /// When the User's Message yielded the Run.
    pub(crate) created_at: Instant,
}

impl neha_record::billing::BillingNotifier for WorkerRuntime {
    fn notify_billing_change(&self) {
        WorkerRuntime::notify_billing_change(self);
    }

    fn notify_owner_billing_change(&self, owner: Id) {
        WorkerRuntime::notify_owner_billing_change(self, owner);
    }
}

/// Downgrades a Worker handle to its billing notifier port.
pub(crate) fn billing_notifier_weak(
    worker: &Arc<WorkerRuntime>,
) -> std::sync::Weak<dyn neha_record::billing::BillingNotifier> {
    let concrete: Arc<WorkerRuntime> = Arc::clone(worker);
    let notifier: Arc<dyn neha_record::billing::BillingNotifier> = concrete;
    Arc::downgrade(&notifier)
}

/// Returns the Workspace path the Supervisor mounts for one Computer.
pub(crate) fn workspace_path(space_id: Option<&str>, computer: Id) -> String {
    match space_id {
        Some(space_id) => format!("spaces/{space_id}/workspaces/{computer}"),
        None => format!("workspaces/{computer}"),
    }
}

/// The privacy-safe reason one manager-initiated drain records and relays.
///
/// A drain reason is not answered to the acting User: it reaches Computer
/// tool refusals and `ComputerView`s that any Member sharing the Bot can
/// read, so an owner's exact monthly amounts must never travel with it.
pub(crate) fn compute_drain_reason(refusal: &neha_record::billing::ComputeRefusal) -> String {
    refusal.clone().privacy_safe().message()
}

/// Whether this Computer has live Run demand or a User's screen.
///
/// A queued, waiting, or purely textual Run holds no demand. So does a screen
/// a client watches, and a screen a User still holds inside the reconnect
/// grace: stopping the container would take the desktop away from a User who
/// is still using it.
pub(crate) fn computer_active(
    screens: &crate::screens::Screens,
    demand: bool,
    computer: Id,
) -> bool {
    demand
        || screens
            .watched_bots()
            .iter()
            .any(|(known, _)| *known == computer)
        || screens.held().iter().any(|(known, _)| *known == computer)
}

impl WorkerRuntime {
    /// Builds the runtime for a worker-backed Space.
    pub fn new(config: WorkerConfig) -> Result<Arc<Self>, String> {
        Self::with_clock(config, Arc::new(crate::clock::SystemClock))
    }

    /// Builds the runtime for a worker-backed Space with an explicit clock.
    pub fn with_clock(config: WorkerConfig, clock: Arc<dyn Clock>) -> Result<Arc<Self>, String> {
        Self::with_http_and_clock(config, Arc::new(build_http_client()?), clock)
    }

    /// Builds one Space's worker state around an existing connection pool.
    #[cfg(test)]
    pub(crate) fn with_http(
        config: WorkerConfig,
        http: Arc<reqwest::Client>,
    ) -> Result<Arc<Self>, String> {
        Self::with_http_and_clock(config, http, Arc::new(crate::clock::SystemClock))
    }

    /// Builds one Space's worker state around an existing connection pool and
    /// an explicit clock.
    pub(crate) fn with_http_and_clock(
        config: WorkerConfig,
        http: Arc<reqwest::Client>,
        clock: Arc<dyn Clock>,
    ) -> Result<Arc<Self>, String> {
        let client = SupervisorClient::with_http(&config, http)?;
        let runtime = Arc::new(Self {
            config,
            client,
            clock: RwLock::new(clock),
            epoch: AtomicU64::new(0),
            resets: Mutex::new(HashMap::new()),
            phases: Mutex::new(HashMap::new()),
            held_until: Mutex::new(HashMap::new()),
            interactive: Mutex::new(HashMap::new()),
            interactive_generation: AtomicU64::new(0),
            pulling: Mutex::new(HashSet::new()),
            pull_failure: Mutex::new(HashMap::new()),
            start_failure: Mutex::new(HashMap::new()),
            start_failure_generation: AtomicU64::new(0),
            queue_rejected: Mutex::new(HashMap::new()),
            queue_rejected_generation: AtomicU64::new(0),
            queue_rejected_changes: tokio::sync::watch::channel(0).0,
            capacity_pressure: AtomicU8::new(0),
            queued_binds: Mutex::new(HashMap::new()),
            queued_bind_generation: AtomicU64::new(0),
            queued_bind_changes: tokio::sync::watch::channel(0).0,
            background_wakes: Mutex::new(HashMap::new()),
            create_after: Mutex::new(HashMap::new()),
            pull_changes: tokio::sync::watch::channel(0).0,
            start_failure_changes: tokio::sync::watch::channel(0).0,
            reconcile: Mutex::new(HashSet::new()),
            demand: tokio::sync::Notify::new(),
            backoff_resets: Mutex::new(HashSet::new()),
            backoff_reset_all: AtomicBool::new(false),
            billing_recheck_all: AtomicBool::new(false),
            run_demands: Mutex::new(HashMap::new()),
            billing_recheck_owners: Mutex::new(HashSet::new()),
            draining: Mutex::new(HashMap::new()),
            drain_generation: std::sync::atomic::AtomicU64::new(0),
            drain_changes: tokio::sync::watch::channel(0).0,
            links: Mutex::new(None),
            lifecycle: Mutex::new(HashMap::new()),
            archive: Mutex::new(ArchiveMemory::default()),
            #[cfg(test)]
            archive_nonce: AtomicU64::new(0),
        });
        Ok(runtime)
    }

    /// Returns the clock used by this worker runtime.
    #[must_use]
    pub fn clock(&self) -> Arc<dyn Clock> {
        self.clock
            .read()
            .map(|guard| Arc::clone(&*guard))
            .unwrap_or_else(|poisoned| Arc::clone(&*poisoned.into_inner()))
    }

    /// Replaces the clock used by this worker runtime so the Space's manager
    /// and runtime always share one monotonic and wall-clock timeline.
    pub(crate) fn set_clock(&self, clock: Arc<dyn Clock>) {
        if let Ok(mut guard) = self.clock.write() {
            *guard = clock;
        }
    }

    /// Tells the manager that a Hosted Computer has new demand.
    ///
    /// A permit is kept while the manager is busy, so a notification that
    /// arrives before the manager waits is not lost.
    pub fn notify_demand(&self) {
        self.backoff_reset_all.store(true, Ordering::SeqCst);
        self.demand.notify_one();
    }

    /// Wakes the manager for one Computer's explicit demand, resetting error
    /// backoff for that Computer only.
    fn notify_demand_for(&self, computer: Id) {
        if let Ok(mut resets) = self.backoff_resets.lock() {
            resets.insert(computer);
        }
        self.demand.notify_one();
    }

    /// Wakes the manager after Run demand was released without clearing error
    /// backoff.
    fn notify_demand_released(&self) {
        self.demand.notify_one();
    }

    /// Consumes pending error-backoff resets since the last manager wake.
    pub(super) fn take_backoff_resets(&self) -> (bool, HashSet<Id>) {
        let all = self.backoff_reset_all.swap(false, Ordering::SeqCst);
        let computers = self
            .backoff_resets
            .lock()
            .map(|mut resets| std::mem::take(&mut *resets))
            .unwrap_or_default();
        (all, computers)
    }

    /// Records one Run's demand for a Computer and wakes the manager.
    ///
    /// The caller holds the returned guard for the whole turn. The table is
    /// only locked for the insert; the notification happens after the lock is
    /// released, so no lock is held across a wake or an await.
    ///
    /// This is interactive demand. A quiet Watcher check registers with
    /// [`Self::acquire_run_demand_of_kind`] before its first Computer call, so
    /// the Computer's bind here merges into that Watcher entry instead of
    /// upgrading it.
    pub(crate) fn acquire_run_demand(
        self: &Arc<Self>,
        computer: Id,
        run: Id,
        acting: Id,
    ) -> RunDemandGuard {
        self.acquire_run_demand_of_kind(computer, run, acting, DemandKind::Interactive)
    }

    /// Records one Run's demand with the window its work deserves.
    ///
    /// A Run's kind is fixed by its first acquisition: a quiet Watcher check
    /// registers Watcher demand before it binds, so the bind's ordinary
    /// interactive acquire keeps the short window. An interactive acquisition
    /// marks the Computer only when its Run holds no demand yet or already
    /// holds interactive demand (a drain stop cleared the mark, but the Run
    /// still works interactively). An existing Watcher entry never upgrades,
    /// so a silent check cannot keep a Desktop billed for the interactive idle
    /// window.
    pub(crate) fn acquire_run_demand_of_kind(
        self: &Arc<Self>,
        computer: Id,
        run: Id,
        acting: Id,
        kind: DemandKind,
    ) -> RunDemandGuard {
        let mut newly_interactive = false;
        let effective = if let Ok(mut demands) = self.run_demands.lock() {
            let runs = demands.entry(computer).or_default();
            match runs.get_mut(&run) {
                Some(demand) => {
                    demand.acting = acting;
                    demand.holders += 1;
                    // An existing interactive demand stays interactive even
                    // after a drain stopped the Worker and cleared its mark.
                    newly_interactive =
                        kind == DemandKind::Interactive && demand.kind == DemandKind::Interactive;
                    demand.kind
                }
                None => {
                    runs.insert(
                        run,
                        RunDemand {
                            acting,
                            holders: 1,
                            kind,
                        },
                    );
                    newly_interactive = kind == DemandKind::Interactive;
                    kind
                }
            }
        } else {
            kind
        };
        if newly_interactive {
            self.mark_interactive(computer);
        }
        if !self.is_draining(computer) && !self.links_online(computer) {
            // Mark an asleep Computer Starting immediately so subscribed clients
            // show live wake progress before the lifecycle tick acquires its
            // lock. Keep any prior failure map entry intact here so a fresh
            // pull/start failure observed during concurrent admission is never
            // erased; `viewed_computer` hides `start_failed` while `starting`
            // is true, and a successful create/start/connect clears failures.
            let transitioned = self
                .phases
                .lock()
                .map(|mut phases| {
                    if phases
                        .get(&computer)
                        .copied()
                        .unwrap_or(WorkerPhase::Asleep)
                        == WorkerPhase::Asleep
                    {
                        phases.insert(computer, WorkerPhase::Starting);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if transitioned {
                self.notify_link_change(computer);
            }
        }
        self.notify_demand_for(computer);
        RunDemandGuard {
            runtime: Arc::clone(self),
            computer,
            run,
            kind: effective,
        }
    }

    /// Records interactive work on one Computer right now.
    ///
    /// A screen watch or a new background process is interactive demand that
    /// no Run guard records; the Space calls it when it opens or takes over a
    /// screen, or when it registers a background process, and the manager
    /// calls it on every tick that sees interactive demand so a long Run or
    /// screen refreshes the clock until it ends. The mark records the work's
    /// own time, so a command that completes between two manager ticks still
    /// refreshes the idle clock, and it is cleared only after the Worker
    /// actually stops, so it never upgrades a Worker that a later silent
    /// Watcher check wakes.
    pub(crate) fn mark_interactive(&self, computer: Id) {
        // The generation and the activity time are allocated inside the same
        // lock as the write, so two concurrent marks cannot reorder: the
        // entry's last writer always carries the highest generation and a time
        // no older than the one it replaces. Allocating either before the lock
        // would let an older mark land last and roll the state back.
        if let Ok(mut interactive) = self.interactive.lock() {
            let generation = self.next_interactive_generation();
            let activity = self.clock().monotonic_now();
            let state = interactive.entry(computer).or_insert(InteractiveState {
                generation,
                last_activity: None,
            });
            state.generation = generation;
            state.last_activity = Some(activity);
        }
    }

    /// The next monotonic generation for one interactive mark.
    fn next_interactive_generation(&self) -> u64 {
        self.interactive_generation
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1)
    }

    /// When interactive work last arrived on this Computer's current Worker.
    #[must_use]
    pub(crate) fn last_interactive_activity(&self, computer: Id) -> Option<Instant> {
        self.interactive.lock().ok().and_then(|interactive| {
            interactive
                .get(&computer)
                .and_then(|state| state.last_activity)
        })
    }

    /// The generation of the latest interactive mark, or zero when none landed
    /// since the current Worker booted.
    #[must_use]
    pub(crate) fn interactive_generation(&self, computer: Id) -> u64 {
        self.interactive
            .lock()
            .ok()
            .and_then(|interactive| interactive.get(&computer).map(|state| state.generation))
            .unwrap_or(0)
    }

    /// Clears the interactive mark once its Worker was stopped.
    fn clear_interactive(&self, computer: Id) {
        if let Ok(mut interactive) = self.interactive.lock() {
            interactive.remove(&computer);
        }
    }

    /// Drops an activity time recorded before `started`.
    ///
    /// A manual Wake's hold that expired with no work during it resets the
    /// work clock; the activity from before that Wake must not come back on
    /// the next manager pass and delay the stop retry. A time at or after
    /// `started` is real interactive work during the Wake and stays. A quiet
    /// Watcher check during the Wake never records this clock, so it cannot
    /// keep the old interactive window alive.
    pub(crate) fn clear_interactive_activity_before(&self, computer: Id, started: Instant) -> bool {
        if let Ok(mut interactive) = self.interactive.lock()
            && let Some(state) = interactive.get_mut(&computer)
            && state.last_activity.is_some_and(|at| at < started)
        {
            state.last_activity = None;
            return true;
        }
        false
    }

    /// Clears the interactive mark only when it is still `generation`.
    ///
    /// A viewer, Run, or background process that marked the Computer while
    /// its stop was in flight owns its mark and time: clearing them would
    /// erase the new work's interactive window.
    fn clear_interactive_if_generation(&self, computer: Id, generation: u64) -> bool {
        if let Ok(mut interactive) = self.interactive.lock()
            && interactive
                .get(&computer)
                .is_some_and(|state| state.generation == generation)
        {
            interactive.remove(&computer);
            return true;
        }
        false
    }

    /// Sets a Computer's interactive activity time for a test that simulates
    /// time passing without sleeping.
    #[cfg(test)]
    pub(crate) fn set_interactive_activity_for_test(&self, computer: Id, at: Instant) {
        if let Ok(mut interactive) = self.interactive.lock() {
            let generation = self.next_interactive_generation();
            interactive.insert(
                computer,
                InteractiveState {
                    generation,
                    last_activity: Some(at),
                },
            );
        }
    }

    /// Whether any Run currently needs this Computer.
    #[must_use]
    pub(crate) fn has_run_demand(&self, computer: Id) -> bool {
        self.run_demands
            .lock()
            .map(|demands| demands.get(&computer).is_some_and(|runs| !runs.is_empty()))
            .unwrap_or(false)
    }

    /// The Runs that currently hold demand on this Computer, in id order.
    ///
    /// A Run keeps its demand while its runtime holds the channel, even
    /// between two Actions. A forced stop needs these ids to end every Run
    /// that would otherwise wake the Computer again right after it stopped;
    /// the manager's own demand check reads the same map.
    #[must_use]
    pub(crate) fn demanding_runs(&self, computer: Id) -> Vec<Id> {
        self.demanding_runs_where(computer, |_| true)
    }

    /// The Runs whose demand on this Computer is interactive, in id order.
    ///
    /// A quiet Watcher check holds demand of kind [`DemandKind::Watcher`]: it
    /// keeps the Worker up while it runs but never refreshes the interactive
    /// idle clock.
    #[must_use]
    pub(crate) fn demanding_interactive_runs(&self, computer: Id) -> Vec<Id> {
        self.demanding_runs_where(computer, |kind| kind == DemandKind::Interactive)
    }

    /// The Runs holding demand on this Computer whose kind passes `include`.
    fn demanding_runs_where(&self, computer: Id, include: impl Fn(DemandKind) -> bool) -> Vec<Id> {
        let mut runs: Vec<Id> = self
            .run_demands
            .lock()
            .map(|demands| {
                demands
                    .get(&computer)
                    .map(|runs| {
                        runs.iter()
                            .filter(|(_, demand)| include(demand.kind))
                            .map(|(run, _)| *run)
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        runs.sort_unstable();
        runs
    }

    /// The User whose Run first asked for this Computer, in a stable order.
    ///
    /// The manager uses it for Hosted Compute admission. The smallest Run id
    /// makes the choice deterministic when several Runs wait together.
    #[must_use]
    pub(crate) fn demand_acting(&self, computer: Id) -> Option<Id> {
        self.run_demands.lock().ok().and_then(|demands| {
            demands.get(&computer).and_then(|runs| {
                runs.iter()
                    .min_by_key(|(run, _)| **run)
                    .map(|(_, demand)| demand.acting)
            })
        })
    }

    /// Points the runtime at the Space's channel table after the server is
    /// built, so a drain-state change reaches subscribed clients.
    pub(crate) fn set_link_table(&self, links: Weak<ComputerLinks>) {
        if let Ok(mut table) = self.links.lock() {
            *table = Some(links);
        }
    }

    /// Returns a receiver that ticks on every drain-state transition.
    pub(crate) fn drain_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.drain_changes.subscribe()
    }

    /// Wakes viewers waiting for a Computer to come up.
    fn notify_drain_change(&self) {
        self.drain_changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    /// Invalidates the live views of one Computer after its phase, failure, or
    /// drain state moved.
    fn notify_link_change(&self, computer: Id) {
        let links = self
            .links
            .lock()
            .ok()
            .and_then(|links| links.as_ref().and_then(Weak::upgrade));
        if let Some(links) = links {
            links.notify_change(computer);
        }
    }

    /// Whether this Computer currently has an online channel in the link table.
    fn links_online(&self, computer: Id) -> bool {
        self.links
            .lock()
            .ok()
            .and_then(|links| links.as_ref().and_then(Weak::upgrade))
            .is_some_and(|links| links.online(computer))
    }

    /// Wakes the manager to re-check every running Computer's eligibility
    /// after a Model debit or another billing event spent the shared limit.
    pub fn notify_billing_change(&self) {
        self.billing_recheck_all.store(true, Ordering::SeqCst);
        self.notify_demand();
    }

    /// Wakes the manager to re-check one owner's running Computers after a
    /// Space Model call spent part of that owner's monthly limit.
    pub fn notify_owner_billing_change(&self, owner: Id) {
        self.billing_recheck_owners
            .lock()
            .map(|mut owners| owners.insert(owner))
            .ok();
        self.notify_demand();
    }

    /// Takes the pending billing re-check targets.
    pub(crate) fn take_billing_recheck(&self) -> BillingRecheck {
        BillingRecheck {
            all: self.billing_recheck_all.swap(false, Ordering::SeqCst),
            owners: self
                .billing_recheck_owners
                .lock()
                .map(|mut owners| std::mem::take(&mut *owners))
                .unwrap_or_default(),
        }
    }

    /// The Computers currently draining their Workers.
    #[must_use]
    pub fn draining_computers(&self) -> Vec<Id> {
        self.draining
            .lock()
            .map(|draining| draining.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Waits for the next demand notification. Only the manager loop calls it.
    pub(crate) async fn wait_demand(&self) {
        self.demand.notified().await;
    }

    /// Acquires the lifecycle lock for one Computer.
    ///
    /// The manager holds it for a whole reconcile task; a command that drives
    /// the same Computer's Supervisor lifecycle waits for that operation
    /// instead of racing it. The lock lives in the runtime, not on the method
    /// that talks to the Supervisor, so the manager can take it once and call
    /// several operations under it.
    pub(crate) async fn lock_lifecycle(&self, computer: Id) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut lifecycle = self
                .lifecycle
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            lifecycle.retain(|_, entry| entry.strong_count() > 0);
            if let Some(existing) = lifecycle.get(&computer).and_then(Weak::upgrade) {
                existing
            } else {
                let created = Arc::new(tokio::sync::Mutex::new(()));
                lifecycle.insert(computer, Arc::downgrade(&created));
                created
            }
        };
        lock.lock_owned().await
    }

    /// Acquires the lifecycle lock for one Computer, for a test that observes
    /// the ordering between a manager operation and a command.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn lock_lifecycle_for_test(&self, computer: Id) -> tokio::sync::OwnedMutexGuard<()> {
        self.lock_lifecycle(computer).await
    }

    /// Returns whether a pull failure is currently cached for one Computer.
    ///
    /// Tests use this to observe a recorded failure without taking the
    /// lifecycle lock, which a held retry attempt may already own.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn has_pull_failure_for_test(&self, computer: Id) -> bool {
        self.pull_failure(computer).is_some()
    }

    /// Returns the shared pool for hosting structure tests.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn http_for_test(&self) -> &Arc<reqwest::Client> {
        self.client.http_for_test()
    }

    /// Returns how many Desktops each User and the whole Space may hold.
    #[must_use]
    pub fn limits(&self) -> (u32, u32) {
        self.config.desktop_limits()
    }

    /// Returns the deployment's optional per-User and per-Space Desktop ceilings.
    #[must_use]
    pub fn limit_ceilings(&self) -> (Option<u32>, Option<u32>) {
        self.config.desktop_limit_ceilings()
    }

    /// Whether this deployment keeps Desktops awake.
    #[must_use]
    pub fn always_on(&self) -> bool {
        self.config.always_on()
    }

    /// Locks the process-local Workspace archive mirror.
    ///
    /// Callers keep the guard for one synchronous read or update and never
    /// hold it across an await.
    pub(crate) fn archive_memory(&self) -> std::sync::MutexGuard<'_, ArchiveMemory> {
        self.archive
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Returns the mirrored archive row of one Computer, when it has one.
    pub(crate) fn workspace_archive_row(&self, computer: Id) -> Option<WorkspaceArchiveRow> {
        self.archive_memory().rows.get(&computer).cloned()
    }

    /// Returns the mirrored archive state of one Computer.
    #[must_use]
    pub(crate) fn workspace_archive_state(&self, computer: Id) -> WorkspaceArchiveState {
        self.workspace_archive_row(computer)
            .map_or(WorkspaceArchiveState::Active, |row| row.state)
    }

    /// Returns whether one Computer is archived, restoring, or archiving, so a
    /// lazy bind must budget for the Workspace transfer instead of the
    /// ordinary wake.
    #[must_use]
    pub(crate) fn needs_workspace_restore(&self, computer: Id) -> bool {
        matches!(
            self.workspace_archive_state(computer),
            WorkspaceArchiveState::Archived
                | WorkspaceArchiveState::Restoring
                | WorkspaceArchiveState::Archiving
        )
    }

    /// Returns the separate wait budget for a Computer whose Workspace is in a
    /// transfer state (`None` for an ordinary active wake).
    ///
    /// A restore waits at most `restore_timeout` (5 minutes). An archive may
    /// wait for its Job and the restore or rollback that follows, so it gets
    /// the archive timeout plus the restore budget; ordinary wakes keep the
    /// caller's 60-second attach window.
    #[must_use]
    pub(crate) fn workspace_wake_timeout(&self, computer: Id) -> Option<Duration> {
        match self.workspace_archive_state(computer) {
            WorkspaceArchiveState::Archived | WorkspaceArchiveState::Restoring => {
                Some(self.config.workspace_archive.restore_timeout)
            }
            WorkspaceArchiveState::Archiving => Some(
                self.config
                    .workspace_archive
                    .archive_timeout
                    .saturating_add(self.config.workspace_archive.restore_timeout),
            ),
            WorkspaceArchiveState::Active => None,
        }
    }

    /// Test-only switch forcing archive-ledger syncs to fail.
    #[cfg(test)]
    pub(crate) fn set_archive_sync_failure_for_test(&self, fail: bool) {
        self.archive_memory().fail_sync = fail;
    }

    #[cfg(test)]
    pub(crate) fn archive_sync_failing_for_test(&self) -> bool {
        self.archive_memory().fail_sync
    }

    /// Returns whether the archive ledger read failed and has not recovered.
    #[must_use]
    pub(crate) fn archive_ledger_unknown(&self) -> bool {
        self.archive_memory().ledger_unknown
    }

    /// Marks the archive ledger unknown after a failed read; returns whether
    /// this was the first failure of the streak.
    pub(crate) fn mark_archive_ledger_unknown(&self) -> bool {
        let mut memory = self.archive_memory();
        let was = memory.ledger_unknown;
        memory.ledger_unknown = true;
        !was
    }

    /// Queues an archive object key whose best-effort delete failed so the
    /// archive tick retries it without blocking the caller.
    pub(crate) fn queue_orphan_object(&self, key: &str) {
        self.queue_archive_cleanup(key, None);
    }

    pub(crate) fn queue_archive_cleanup(&self, key: &str, upload_id: Option<&str>) {
        let mut memory = self.archive_memory();
        if let Some(entry) = memory
            .orphan_objects
            .iter_mut()
            .find(|existing| existing.key == key)
        {
            if entry.upload_id.is_none() {
                entry.upload_id = upload_id.map(str::to_owned);
            }
            return;
        }
        memory.orphan_objects.push(OrphanDelete {
            key: key.to_owned(),
            upload_id: upload_id.map(str::to_owned),
            failures: 0,
            next_retry_at: self.clock().now().as_microseconds(),
        });
    }

    /// Returns whether any unreferenced archive object waits for delete retry.
    #[must_use]
    pub(crate) fn has_orphan_objects(&self) -> bool {
        !self.archive_memory().orphan_objects.is_empty()
    }

    /// Returns whether any in-flight or archived transfer row (or queued
    /// orphan object) exists; an inactive feature with only active rows needs
    /// no ledger read.
    #[must_use]
    pub(crate) fn has_workspace_archive_transfer_rows(&self) -> bool {
        let memory = self.archive_memory();
        memory
            .rows
            .values()
            .any(|row| row.state != WorkspaceArchiveState::Active)
            || !memory.orphan_objects.is_empty()
    }

    /// Returns one fresh nonce for a new archive object (deterministic in
    /// unit tests so fixtures can predict the persisted key).
    pub(crate) fn new_workspace_archive_nonce(&self) -> String {
        #[cfg(test)]
        {
            let next = self.archive_nonce.fetch_add(1, Ordering::SeqCst) + 1;
            format!("{next:012x}")
        }
        #[cfg(not(test))]
        {
            neha_blob::blobs::new_workspace_archive_nonce()
        }
    }

    /// Returns whether a Workspace transfer must keep the Space warm.
    ///
    /// The guard is bounded: an archiving row keeps the Space alive for the
    /// archive timeout plus a five-minute margin, a restoring row for the
    /// 30-minute Supervisor Job deadline plus the restore budget, and a pending
    /// residual cleanup for five minutes. After those bounds an unreachable
    /// Supervisor cannot pin a Space forever; the durable ledger and a cold
    /// wake resume the work.
    #[must_use]
    #[cfg(any(test, feature = "postgres"))]
    pub(crate) fn workspace_transfer_blocks_passivation(&self) -> bool {
        let timing = self.config.workspace_archive;
        let now = self.clock().now().as_microseconds();
        let micros = |duration: Duration| i64::try_from(duration.as_micros()).unwrap_or(i64::MAX);
        let archive_guard =
            micros(timing.archive_timeout).saturating_add(micros(Duration::from_secs(5 * 60)));
        let restore_guard =
            micros(Duration::from_secs(30 * 60)).saturating_add(micros(timing.restore_timeout));
        let cleanup_guard = micros(Duration::from_secs(5 * 60));
        let memory = self.archive_memory();
        if memory.rows.values().any(|row| match row.state {
            WorkspaceArchiveState::Archiving => now < row.updated_at.saturating_add(archive_guard),
            WorkspaceArchiveState::Restoring => now < row.updated_at.saturating_add(restore_guard),
            WorkspaceArchiveState::Active | WorkspaceArchiveState::Archived => false,
        }) {
            return true;
        }
        memory.runs.values().any(|run| {
            run.pending_cleanup
                && run
                    .cleanup_pending_since
                    .is_some_and(|since| now < since.saturating_add(cleanup_guard))
        })
    }

    /// Returns whether one Computer's Workspace restore is in flight.
    #[must_use]
    pub(crate) fn is_workspace_restoring(&self, computer: Id) -> bool {
        self.workspace_archive_state(computer) == WorkspaceArchiveState::Restoring
    }

    /// Replaces the mirrored ledger rows with one fresh read.
    ///
    /// Transfer runs for Computers that no longer have a row are dropped; a
    /// run for an active row (such as an archive retry backoff) stays as the
    /// manager recorded it.
    pub(crate) fn replace_workspace_archive_rows(&self, rows: Vec<WorkspaceArchiveRow>) {
        let mut changed = Vec::new();
        {
            let mut memory = self.archive_memory();
            memory.ledger_unknown = false;
            let previous = std::mem::take(&mut memory.rows);
            let next: HashMap<Id, WorkspaceArchiveRow> =
                rows.into_iter().map(|row| (row.computer_id, row)).collect();
            let present: HashSet<Id> = next.keys().copied().collect();
            memory.rows = next;
            memory.runs.retain(|computer, _| present.contains(computer));
            for computer in previous.keys().copied() {
                let before = previous.get(&computer).map(|row| row.state);
                let after = memory.rows.get(&computer).map(|row| row.state);
                if before != after {
                    changed.push(computer);
                }
            }
            for (computer, row) in &memory.rows {
                if !previous.contains_key(computer) && row.state != WorkspaceArchiveState::Active {
                    changed.push(*computer);
                }
            }
        }
        for computer in changed {
            self.notify_link_change(computer);
        }
    }

    /// Stores one committed mirror row and invalidates clients when its state
    /// changed.
    pub(crate) fn set_workspace_archive_row(&self, row: WorkspaceArchiveRow) {
        let computer = row.computer_id;
        let state = row.state;
        let changed = {
            let mut memory = self.archive_memory();
            memory
                .rows
                .insert(computer, row)
                .is_none_or(|previous| previous.state != state)
        };
        if changed {
            self.notify_link_change(computer);
        }
    }

    /// Forgets one Computer's mirror row and transfer bookkeeping.
    pub(crate) fn forget_workspace_archive(&self, computer: Id) {
        let changed = {
            let mut memory = self.archive_memory();
            let changed = memory.rows.remove(&computer).is_some();
            memory.runs.remove(&computer);
            changed
        };
        if changed {
            self.notify_link_change(computer);
        }
    }

    /// Clears a restore retry or unsupported-Supervisor backoff after explicit
    /// demand, so a new Wake or Run asks again.
    pub(crate) fn clear_workspace_restore_backoff(&self, computer: Id) {
        if let Some(run) = self.archive_memory().runs.get_mut(&computer) {
            run.failures = 0;
            run.retry_after = None;
            run.restore_timeout_reported = false;
            run.restore_unsupported = false;
        }
    }

    /// Clears an archive retry backoff after explicit demand.
    pub(crate) fn clear_workspace_archive_backoff(&self, computer: Id) {
        if let Some(run) = self.archive_memory().runs.get_mut(&computer) {
            run.failures = 0;
            run.retry_after = None;
        }
    }

    /// Clears every archive and restore retry backoff after Space-wide
    /// explicit demand.
    pub(crate) fn clear_all_workspace_transfer_backoff(&self) {
        let mut memory = self.archive_memory();
        for run in memory.runs.values_mut() {
            run.failures = 0;
            run.retry_after = None;
            run.restore_timeout_reported = false;
            run.restore_unsupported = false;
        }
    }

    /// Sends one `POST /v1/workers/{computer}/archive`.
    pub(crate) async fn workspace_archive_start(
        &self,
        computer: Id,
        generation: i64,
        workspace: &str,
        single: neha::blob::ArchivePart,
        multipart: Option<neha::blob::ArchiveParts>,
    ) -> TransferPostOutcome {
        self.client
            .archive_start(
                computer,
                self.epoch(),
                generation,
                workspace,
                single,
                multipart,
            )
            .await
    }

    /// Reads one `GET /v1/workers/{computer}/archive`.
    pub(crate) async fn workspace_archive_status(
        &self,
        computer: Id,
    ) -> TransferStatusOutcome<ArchiveStatus> {
        self.client.archive_status(computer).await
    }

    /// Sends one `DELETE /v1/workers/{computer}/archive`.
    pub(crate) async fn workspace_archive_cancel(
        &self,
        computer: Id,
        generation: i64,
    ) -> CancelArchiveOutcome {
        self.client
            .cancel_archive(computer, self.epoch(), generation)
            .await
    }

    /// Sends one `POST /v1/workers/{computer}/restore`.
    pub(crate) async fn workspace_restore_start(
        &self,
        computer: Id,
        request: RestoreStart<'_>,
    ) -> TransferPostOutcome {
        self.client
            .restore_start(computer, self.epoch(), request)
            .await
    }

    /// Reads one `GET /v1/workers/{computer}/restore`.
    pub(crate) async fn workspace_restore_status(
        &self,
        computer: Id,
    ) -> TransferStatusOutcome<RestoreStatus> {
        self.client.restore_status(computer).await
    }

    /// Returns the fencing epoch sent with every mutating Supervisor request.
    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Relaxed)
    }

    /// Records the fencing epoch acquired by this Space's lease.
    pub fn set_epoch(&self, epoch: u64) {
        self.epoch.store(epoch, Ordering::Relaxed);
    }

    /// Returns the phase this Space last saw, or Asleep before it saw one.
    #[must_use]
    pub fn phase(&self, computer: Id) -> WorkerPhase {
        self.phases
            .lock()
            .ok()
            .and_then(|phases| phases.get(&computer).copied())
            .unwrap_or(WorkerPhase::Asleep)
    }

    /// Records the phase the manager observed and notifies subscribed clients
    /// when the phase changed.
    pub fn set_phase(&self, computer: Id, phase: WorkerPhase) {
        let changed = self
            .phases
            .lock()
            .map(|mut phases| phases.insert(computer, phase) != Some(phase))
            .unwrap_or(false);
        if changed {
            self.notify_link_change(computer);
        }
    }

    /// Marks one Computer as draining because Hosted Compute no longer admits it.
    ///
    /// A caller that knows the refusal uses [`Self::mark_draining_with_code`];
    /// a free-text reason keeps the compatibility `quota_exceeded` code.
    ///
    /// The first mark starts the grace clock. A repeated refusal keeps that
    /// first deadline, so a policy that stays refusing can never extend a
    /// drain past its grace window.
    pub fn mark_draining(&self, computer: Id, reason: &str) {
        self.mark_draining_with_code(computer, reason, DrainCode::default());
    }

    /// Marks one Computer as draining with the stable code naming the refusal.
    pub fn mark_draining_with_code(&self, computer: Id, reason: &str, code: DrainCode) {
        let generation = self
            .drain_generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .wrapping_add(1);
        let changed = {
            let Ok(mut draining) = self.draining.lock() else {
                return;
            };
            match draining.entry(computer) {
                Entry::Occupied(mut entry) => {
                    entry.get_mut().reason = reason.to_owned();
                    entry.get_mut().code = code;
                    entry.get_mut().generation = generation;
                    true
                }
                Entry::Vacant(entry) => {
                    entry.insert(DrainState {
                        reason: reason.to_owned(),
                        code,
                        generation,
                        deadline: Some(
                            self.clock().monotonic_now() + self.config.compute_drain_grace,
                        ),
                    });
                    true
                }
            }
        };
        if changed {
            self.notify_drain_change();
            self.notify_link_change(computer);
        }
        // A draining Worker cannot honour a background queue seat: the wake
        // would be re-checked later against a Computer that is going away, so
        // drop the seat and its Chats now instead of holding a place for them.
        self.clear_background_wakes(computer);
    }

    /// Whether the Computer is draining its Worker.
    #[must_use]
    pub fn is_draining(&self, computer: Id) -> bool {
        self.draining
            .lock()
            .map(|draining| draining.contains_key(&computer))
            .unwrap_or(false)
    }
    /// The current drain generation of one Computer, if it is draining.
    #[must_use]
    pub fn drain_generation(&self, computer: Id) -> Option<u64> {
        self.draining
            .lock()
            .ok()
            .and_then(|draining| draining.get(&computer).map(|state| state.generation))
    }

    /// Clears one Computer's drain only if it still has `generation`.
    ///
    /// The comparison and removal happen under the same lock, so a refusal
    /// that lands after admission awaited is never erased by a stale clear.
    pub(crate) fn clear_draining_if_generation(&self, computer: Id, generation: u64) -> bool {
        let cleared = self.draining.lock().is_ok_and(|mut draining| {
            if draining
                .get(&computer)
                .is_some_and(|state| state.generation == generation)
            {
                draining.remove(&computer);
                true
            } else {
                false
            }
        });
        if cleared {
            self.notify_drain_change();
            self.notify_link_change(computer);
        }
        cleared
    }

    /// The refusal that placed the Computer in draining, when it is draining.
    #[must_use]
    pub fn draining_reason(&self, computer: Id) -> Option<String> {
        self.drain(computer).map(|drain| drain.reason)
    }

    /// Why the Computer is draining, when it is.
    #[must_use]
    pub fn drain(&self, computer: Id) -> Option<DrainView> {
        self.draining.lock().ok().and_then(|draining| {
            draining.get(&computer).map(|state| DrainView {
                reason: state.reason.clone(),
                code: state.code,
            })
        })
    }

    /// Ends the Computer's drain; it may start Workers again.
    pub fn clear_draining(&self, computer: Id) {
        let removed = self
            .draining
            .lock()
            .map(|mut draining| draining.remove(&computer).is_some())
            .unwrap_or(false);
        if removed {
            self.notify_drain_change();
            self.notify_link_change(computer);
        }
    }

    /// When a draining Computer must stop even with an Action in flight.
    #[must_use]
    pub fn drain_deadline(&self, computer: Id) -> Option<Instant> {
        self.draining
            .lock()
            .ok()
            .and_then(|draining| draining.get(&computer).and_then(|state| state.deadline))
    }

    /// Sets a pull state for a lazy-bind test.
    #[cfg(test)]
    pub(crate) fn set_pulling_for_test(&self, computer: Id, pulling: bool) {
        if let Ok(mut set) = self.pulling.lock() {
            if pulling {
                set.insert(computer);
            } else {
                set.remove(&computer);
            }
        }
        self.notify_pull_change();
    }

    /// Records a pull failure for a lazy-bind test.
    #[cfg(test)]
    pub(crate) fn set_pull_failure_for_test(&self, computer: Id, message: &str) {
        if let Ok(mut failures) = self.pull_failure.lock() {
            failures.insert(
                computer,
                PullFailure {
                    message: message.to_owned(),
                    at: self.clock().monotonic_now(),
                },
            );
        }
        self.notify_pull_change();
    }

    /// Records a Supervisor start failure for a lazy-bind test.
    #[cfg(test)]
    pub(crate) fn set_start_failure_for_test(&self, computer: Id, message: &str) {
        self.record_start_failure(computer, message);
    }

    /// Records a Hosted Worker queue refusal for a lazy-bind test.
    #[cfg(test)]
    pub(crate) fn set_queue_rejected_for_test(&self, computer: Id, message: &str) {
        self.record_queue_rejected(computer, message);
    }

    /// Records a Hosted Worker queue refusal at an explicit timestamp for a
    /// prompt-TTL expiry test.
    #[cfg(test)]
    pub(crate) fn set_queue_rejected_at_for_test(&self, computer: Id, message: &str, at: Instant) {
        let generation = self
            .queue_rejected_generation
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        if let Ok(mut rejected) = self.queue_rejected.lock() {
            rejected.insert(
                computer,
                QueueRejected {
                    message: scrub_error(message),
                    generation,
                    at,
                },
            );
        }
        self.notify_queue_rejected_change();
    }

    /// The Supervisor's latest Hosted Worker capacity pressure for this Space.
    #[must_use]
    pub fn capacity_pressure(&self) -> CapacityPressure {
        match self.capacity_pressure.load(Ordering::SeqCst) {
            1 => CapacityPressure::High,
            2 => CapacityPressure::Full,
            _ => CapacityPressure::Normal,
        }
    }

    /// Records the Supervisor's latest Hosted Worker capacity pressure.
    pub fn set_capacity_pressure(&self, pressure: CapacityPressure) {
        let encoded = match pressure {
            CapacityPressure::Normal => 0,
            CapacityPressure::High => 1,
            CapacityPressure::Full => 2,
        };
        self.capacity_pressure.store(encoded, Ordering::SeqCst);
    }

    /// Reads the Supervisor's live Hosted Worker capacity once and records its
    /// pressure.
    ///
    /// An older Supervisor without the capacity route answers `None`, which
    /// reads as normal pressure. A failed read leaves the previous pressure
    /// untouched instead of flapping back to normal.
    pub(crate) async fn poll_capacity(&self) -> Result<Option<CapacitySnapshot>, String> {
        match self.client.capacity().await {
            Ok(Some(snapshot)) => {
                self.set_capacity_pressure(snapshot.pressure);
                Ok(Some(snapshot))
            }
            Ok(None) => {
                self.set_capacity_pressure(CapacityPressure::Normal);
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Whether the Supervisor is pulling this Computer's Worker image.
    #[must_use]
    pub(crate) fn pulling(&self, computer: Id) -> bool {
        self.pulling
            .lock()
            .map(|pulling| pulling.contains(&computer))
            .unwrap_or(false)
    }

    /// The create failure that ended this Computer's image pull, if one did.
    ///
    /// A waiting viewer ends its watch with this message instead of waiting
    /// out the pull budget: the image will not appear on its own. The returned
    /// time says when the failure was observed, so a watch can tell a fresh
    /// answer from a failure that predates it.
    #[must_use]
    pub(crate) fn pull_failure(&self, computer: Id) -> Option<(String, Instant)> {
        self.pull_failure.lock().ok().and_then(|failures| {
            failures
                .get(&computer)
                .map(|failure| (failure.message.clone(), failure.at))
        })
    }

    /// The generation of the latest recorded start failure for this Computer,
    /// if one is present.
    #[must_use]
    pub(crate) fn start_failure_generation(&self, computer: Id) -> Option<u64> {
        self.start_failure
            .lock()
            .ok()
            .and_then(|failures| failures.get(&computer).map(|failure| failure.generation))
    }

    /// Whether the most recent Worker start or image-pull attempt for this
    /// Computer failed.
    #[must_use]
    pub fn has_start_failure(&self, computer: Id) -> bool {
        let start = self
            .start_failure
            .lock()
            .map(|failures| failures.contains_key(&computer))
            .unwrap_or(false);
        start
            || self
                .pull_failure
                .lock()
                .map(|failures| failures.contains_key(&computer))
                .unwrap_or(false)
    }

    /// The latest Supervisor create, ensure, or start failure for this
    /// Computer and its monotonic generation, when one occurred.
    #[must_use]
    pub(crate) fn start_failure(&self, computer: Id) -> Option<(String, u64)> {
        self.start_failure.lock().ok().and_then(|failures| {
            failures
                .get(&computer)
                .map(|failure| (failure.message.clone(), failure.generation))
        })
    }

    /// Returns a receiver that ticks whenever a Computer's start failure is
    /// recorded or cleared.
    pub(crate) fn start_failure_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.start_failure_changes.subscribe()
    }

    /// Wakes every waiter observing start-failure transitions.
    fn notify_start_failure_change(&self) {
        self.start_failure_changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    /// Records a scrubbed Supervisor create/ensure/start failure for one
    /// Computer and wakes waiting Hosted binds.
    pub(super) fn record_start_failure(&self, computer: Id, failure: &str) {
        let generation = self
            .start_failure_generation
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        let newly_failed = self
            .start_failure
            .lock()
            .map(|mut failures| {
                failures
                    .insert(
                        computer,
                        StartFailure {
                            message: scrub_error(failure),
                            generation,
                        },
                    )
                    .is_none()
            })
            .unwrap_or(false);
        self.notify_start_failure_change();
        if newly_failed {
            self.notify_link_change(computer);
        }
    }

    /// The generation of the latest recorded queue refusal for this Computer,
    /// if one is present.
    #[must_use]
    pub(crate) fn queue_rejected_generation(&self, computer: Id) -> Option<u64> {
        self.queue_rejected
            .lock()
            .ok()
            .and_then(|rejected| rejected.get(&computer).map(|entry| entry.generation))
    }

    /// The latest Hosted Worker queue refusal for this Computer and its
    /// monotonic generation, when one occurred.
    #[must_use]
    pub(crate) fn queue_rejected(&self, computer: Id) -> Option<(String, u64)> {
        self.queue_rejected.lock().ok().and_then(|rejected| {
            rejected
                .get(&computer)
                .map(|entry| (entry.message.clone(), entry.generation))
        })
    }

    /// Whether this Computer recorded a Supervisor queue refusal within
    /// [`QUEUE_REJECTED_PROMPT_TTL`], so a new Chat Run's prompt can warn the
    /// Model without staying sticky forever after capacity recovers.
    #[must_use]
    pub(crate) fn recent_queue_rejected(&self, computer: Id, now: Instant) -> bool {
        self.queue_rejected
            .lock()
            .ok()
            .and_then(|rejected| rejected.get(&computer).map(|entry| entry.at))
            .is_some_and(|at| now.saturating_duration_since(at) < QUEUE_REJECTED_PROMPT_TTL)
    }

    /// Whether a Hosted Worker queue refusal is currently recorded for this
    /// Computer.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    #[must_use]
    pub fn has_queue_rejected_for_test(&self, computer: Id) -> bool {
        self.queue_rejected(computer).is_some()
    }

    /// Returns a receiver that ticks whenever a Computer's queue refusal is
    /// recorded or cleared.
    pub(crate) fn queue_rejected_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.queue_rejected_changes.subscribe()
    }

    /// Wakes every waiter observing queue-refusal transitions.
    fn notify_queue_rejected_change(&self) {
        self.queue_rejected_changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    /// Records a scrubbed Supervisor queue refusal for one Computer and wakes
    /// waiting Hosted binds and screen viewers.
    pub(super) fn record_queue_rejected(&self, computer: Id, message: &str) {
        let generation = self
            .queue_rejected_generation
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        if let Ok(mut rejected) = self.queue_rejected.lock() {
            rejected.insert(
                computer,
                QueueRejected {
                    message: scrub_error(message),
                    generation,
                    at: self.clock().monotonic_now(),
                },
            );
        }
        self.notify_queue_rejected_change();
    }

    /// Clears a recorded queue refusal once a Worker starts, is created, or
    /// connects.
    pub(super) fn clear_queue_rejected(&self, computer: Id) {
        let removed = self
            .queue_rejected
            .lock()
            .map(|mut rejected| rejected.remove(&computer).is_some())
            .unwrap_or(false);
        if removed {
            self.notify_queue_rejected_change();
        }
    }

    /// Returns a receiver that ticks when a claimed queued bind commits or
    /// rolls back.
    pub(crate) fn queued_bind_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.queued_bind_changes.subscribe()
    }

    fn notify_queued_bind_change(&self) {
        self.queued_bind_changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    /// Records that one Run is blocked inside a Hosted bind for its Home
    /// Computer.
    ///
    /// The returned guard removes the entry when the bind ends, whether it
    /// connected, was refused, timed out, or was cancelled.
    pub(crate) fn track_queued_bind(self: &Arc<Self>, run: Id, computer: Id) -> QueuedBindGuard {
        let generation = self
            .queued_bind_generation
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        if let Ok(mut binds) = self.queued_binds.lock() {
            binds.insert(
                run,
                QueuedBind {
                    computer,
                    generation,
                    state: QueuedBindState::Waiting,
                },
            );
        }
        QueuedBindGuard {
            runtime: Arc::clone(self),
            run,
            generation,
        }
    }

    /// Returns the Computer this Run is blocked on inside a Hosted bind, but
    /// only while the bind is still `Waiting` and its Worker is in the
    /// Supervisor queue.
    #[must_use]
    pub(crate) fn queued_bind_computer(&self, run: Id) -> Option<Id> {
        let computer = self
            .queued_binds
            .lock()
            .ok()?
            .get(&run)
            .filter(|entry| entry.state == QueuedBindState::Waiting)?
            .computer;
        (self.phase(computer) == WorkerPhase::Queued && !self.is_draining(computer))
            .then_some(computer)
    }

    /// Atomically claims a Run's queued bind before committing a yield batch.
    ///
    /// Returns `None` if the bind already connected (or was claimed by another
    /// send), or if the Computer left `Queued` / started draining.
    pub(crate) fn try_claim_queued_bind(
        &self,
        run: Id,
        computer: Id,
    ) -> Option<ClaimedQueuedBind<'_>> {
        if self.phase(computer) != WorkerPhase::Queued || self.is_draining(computer) {
            return None;
        }
        let generation = {
            let mut binds = self.queued_binds.lock().ok()?;
            let entry = binds.get_mut(&run)?;
            if entry.computer != computer || entry.state != QueuedBindState::Waiting {
                return None;
            }
            entry.state = QueuedBindState::Yielding;
            entry.generation
        };
        Some(ClaimedQueuedBind {
            runtime: self,
            run,
            generation,
            committed: false,
        })
    }

    /// Stages one Chat's queue seat into the background for this Computer.
    ///
    /// Reserves demand immediately (`seat_until`) so the Supervisor queue place
    /// never drops to zero, while keeping the wake uncommitted (`pending`)
    /// until [`HandOffReceipt::commit`] runs after `append_confirming` lands.
    /// Refuses a draining Computer so a background seat can never resurrect a
    /// Worker that is stopping.
    pub(crate) fn hand_off_queued_run_to_background(
        &self,
        computer: Id,
        wake: DeferredComputerWake,
    ) -> Option<HandOffReceipt<'_>> {
        if self.is_draining(computer) {
            return None;
        }
        let now = self.clock().monotonic_now();
        let yielded_run_id = wake.yielded_run_id;
        let receipt = {
            let mut states = self.background_wakes.lock().ok()?;
            // Re-check draining inside the sequence before mutating so a
            // concurrent `mark_draining_with_code` + `clear_background_wakes`
            // cannot leave an orphaned seat behind.
            if self.is_draining(computer) {
                return None;
            }
            let entry = states.entry(computer).or_default();
            entry
                .pending
                .retain(|known| known.created_at + DEFERRED_WAKE_TTL > now);
            entry.pending.push(wake);
            let previous_seat = entry.seat_until.replace(now + BACKGROUND_WAKE_TTL);
            HandOffReceipt {
                runtime: self,
                computer,
                yielded_run_id,
                previous_seat,
                committed: false,
            }
        };
        self.notify_demand_for(computer);
        Some(receipt)
    }

    /// Returns the yielded Run id currently awaiting a ready Computer for this
    /// Conversation, if any.
    #[must_use]
    pub(crate) fn yielded_run_for_conversation(
        &self,
        chat_id: Id,
        bot_id: Id,
        thread_id: Option<Id>,
    ) -> Option<Id> {
        let states = self.background_wakes.lock().ok()?;
        states.values().find_map(|entry| {
            entry
                .wakes
                .iter()
                .find(|known| {
                    known.chat_id == chat_id
                        && known.bot_id == bot_id
                        && known.thread_id == thread_id
                })
                .map(|known| known.yielded_run_id)
        })
    }

    /// Whether this Computer still holds a background queue seat.
    #[must_use]
    pub(crate) fn has_background_wake(&self, computer: Id) -> bool {
        self.has_background_wake_at(computer, self.clock().monotonic_now())
    }

    /// Whether this Computer has a wake waiting for it to come online.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_deferred_wakes(&self, computer: Id) -> bool {
        self.background_wakes
            .lock()
            .ok()
            .and_then(|states| states.get(&computer).map(|entry| !entry.wakes.is_empty()))
            .unwrap_or(false)
    }

    #[must_use]
    pub(crate) fn has_background_wake_at(&self, computer: Id, now: Instant) -> bool {
        self.background_wakes
            .lock()
            .ok()
            .and_then(|states| states.get(&computer).and_then(|entry| entry.seat_until))
            .is_some_and(|until| now < until)
    }

    /// Drops this Computer's background seat once it expired on its own.
    ///
    /// Returns whether a seat was removed, so the manager can settle the
    /// Computer to sleep in the same pass.
    pub(crate) fn take_expired_background_wake(&self, computer: Id, now: Instant) -> bool {
        let Ok(mut states) = self.background_wakes.lock() else {
            return false;
        };
        let expired = states
            .get(&computer)
            .and_then(|entry| entry.seat_until)
            .is_some_and(|until| now >= until);
        if !expired {
            return false;
        }
        // A seat that ran out never wakes its Chat: the User waited long
        // enough that the Run they left behind is no longer current.
        states.remove(&computer);
        true
    }

    /// Ends every background seat this Computer holds.
    ///
    /// A queue refusal, a drain, an explicit Stop, or an unavailable Computer
    /// cannot honour a deferred wake, so the seats and their Chats go away
    /// rather than waking a Chat against a Computer that is not coming.
    pub(crate) fn clear_background_wakes(&self, computer: Id) {
        let removed = self
            .background_wakes
            .lock()
            .map(|mut states| states.remove(&computer).is_some())
            .unwrap_or(false);
        if removed {
            self.notify_demand_released();
        }
    }

    /// Retains only deferred wakes matching `keep`, releasing any Computer's
    /// background seat and ready grace whose wake list became empty.
    ///
    /// Returns whether at least one Computer released its last wake.
    pub(crate) fn retain_deferred_wakes(
        &self,
        mut keep: impl FnMut(&DeferredComputerWake) -> bool,
    ) -> bool {
        let emptied = {
            let Ok(mut states) = self.background_wakes.lock() else {
                return false;
            };
            let mut emptied = Vec::new();
            for (&computer, entry) in states.iter_mut() {
                if entry.wakes.is_empty() {
                    continue;
                }
                entry.wakes.retain(&mut keep);
                if entry.wakes.is_empty() && entry.pending.is_empty() {
                    entry.seat_until = None;
                    entry.ready_grace_until = None;
                    emptied.push(computer);
                }
            }
            for computer in &emptied {
                if states
                    .get(computer)
                    .is_some_and(BackgroundWakeState::is_empty)
                {
                    states.remove(computer);
                }
            }
            emptied
        };
        if !emptied.is_empty() {
            self.notify_demand_released();
        }
        !emptied.is_empty()
    }

    /// Drops the background wake one Conversation left behind when the User
    /// stopped its Run, moved the Bot, or the Chat already continued elsewhere.
    ///
    /// Returns whether that removed the Computer's last wake, in which case
    /// its seat goes too so the queue place is released at once.
    pub(crate) fn clear_deferred_wake_for_conversation(
        &self,
        chat_id: Id,
        bot_id: Id,
        thread_id: Option<Id>,
    ) -> bool {
        self.retain_deferred_wakes(|known| {
            !(known.chat_id == chat_id && known.bot_id == bot_id && known.thread_id == thread_id)
        })
    }

    /// Drops only the background wake one yielded Run left behind, leaving a
    /// live predecessor's wake in the same Conversation intact.
    pub(crate) fn clear_deferred_wake_for_run(&self, run_id: Id) -> bool {
        self.retain_deferred_wakes(|known| known.yielded_run_id != run_id)
    }

    /// Drops every wake one moved or deleted Bot left behind.
    pub(crate) fn clear_deferred_wakes_for_bot(&self, bot_id: Id) {
        self.retain_deferred_wakes(|known| known.bot_id != bot_id);
    }

    /// Drops every wake left behind by a removed Space Member.
    pub(crate) fn clear_deferred_wakes_for_user(&self, user_id: Id) {
        self.retain_deferred_wakes(|known| known.acting_user_id != user_id);
    }

    /// Drops every wake targeting a deleted Group or archived/deleted Board.
    pub(crate) fn clear_deferred_wakes_for_chat(&self, chat_id: Id) {
        self.retain_deferred_wakes(|known| known.chat_id != chat_id);
    }

    /// Drops every wake targeting a cancelled or completed Board Task Thread.
    pub(crate) fn clear_deferred_wakes_for_thread(&self, chat_id: Id, thread_id: Id) {
        self.retain_deferred_wakes(|known| {
            !(known.chat_id == chat_id && known.thread_id == Some(thread_id))
        });
    }

    /// Atomically enters the ready grace window and takes waiting wakes once a
    /// Computer is online, all under the single background-wake lock.
    pub(crate) fn observe_ready_background(
        &self,
        computer: Id,
        now: Instant,
    ) -> Vec<DeferredComputerWake> {
        let Ok(mut states) = self.background_wakes.lock() else {
            return Vec::new();
        };
        let Some(entry) = states.get_mut(&computer) else {
            return Vec::new();
        };
        let seat_live = entry.seat_until.is_some_and(|until| now < until);
        let waiting = !entry.wakes.is_empty();
        if !seat_live && !waiting {
            return Vec::new();
        }
        let in_grace = entry.ready_grace_until.is_some_and(|until| now < until);
        if !in_grace {
            let until = now + READY_GRACE;
            entry.ready_grace_until = Some(until);
            if entry.seat_until.is_some() {
                entry.seat_until = Some(until);
            }
        }
        if !waiting {
            return Vec::new();
        }
        std::mem::take(&mut entry.wakes)
            .into_iter()
            .filter(|wake| wake.created_at + DEFERRED_WAKE_TTL > now)
            .collect()
    }

    /// Removes and returns this Computer's wakes once it is awake and online.
    #[cfg(test)]
    pub(crate) fn take_deferred_wakes(
        &self,
        computer: Id,
        now: Instant,
    ) -> Vec<DeferredComputerWake> {
        let taken = self
            .background_wakes
            .lock()
            .ok()
            .and_then(|mut states| {
                let entry = states.get_mut(&computer)?;
                let wakes = std::mem::take(&mut entry.wakes);
                if entry.is_empty() {
                    states.remove(&computer);
                }
                Some(wakes)
            })
            .unwrap_or_default();
        taken
            .into_iter()
            .filter(|wake| wake.created_at + DEFERRED_WAKE_TTL > now)
            .collect()
    }

    /// Starts this Computer's ready grace window after a background wake
    /// brought it online.
    ///
    /// The seat is folded into the same window, so a Worker nobody uses sleeps
    /// after the grace instead of staying up for the full background TTL.
    #[cfg(test)]
    pub(crate) fn activate_ready_grace(&self, computer: Id, now: Instant) {
        let until = now + READY_GRACE;
        if let Ok(mut states) = self.background_wakes.lock() {
            let entry = states.entry(computer).or_default();
            entry.ready_grace_until = Some(until);
            if entry.seat_until.is_some() {
                entry.seat_until = Some(until);
            }
        }
    }

    /// Whether this Computer is still inside its ready grace window.
    ///
    /// A window protects the Worker from pressure reclamation while the Wake's
    /// one Model call runs; it never extends the idle policy by itself.
    #[must_use]
    pub(crate) fn in_ready_grace(&self, computer: Id, now: Instant) -> bool {
        let Ok(mut states) = self.background_wakes.lock() else {
            return false;
        };
        let Some(entry) = states.get_mut(&computer) else {
            return false;
        };
        let live = entry.ready_grace_until.is_some_and(|until| now < until);
        if !live {
            entry.ready_grace_until = None;
            if entry.is_empty() {
                states.remove(&computer);
            }
        }
        live
    }

    /// Clears recorded start and image-pull failures without emitting a client
    /// view invalidation, so callers that also transition `phase` can coalesce
    /// both updates into one `ComputerChanged` notification.
    fn clear_wake_failures_quiet(&self, computer: Id) -> bool {
        let removed_start = self
            .start_failure
            .lock()
            .map(|mut failures| failures.remove(&computer).is_some())
            .unwrap_or(false);
        if removed_start {
            self.notify_start_failure_change();
        }
        let removed_pull = self
            .pull_failure
            .lock()
            .map(|mut failures| failures.remove(&computer).is_some())
            .unwrap_or(false);
        if removed_pull {
            self.notify_pull_change();
        }
        let removed_queue = self
            .queue_rejected
            .lock()
            .map(|mut rejected| rejected.remove(&computer).is_some())
            .unwrap_or(false);
        if removed_queue {
            self.notify_queue_rejected_change();
        }
        removed_start || removed_pull
    }

    /// Clears recorded start and image-pull failures and notifies subscribed
    /// clients when either was present.
    pub(super) fn clear_wake_failures(&self, computer: Id) {
        if self.clear_wake_failures_quiet(computer) {
            self.notify_link_change(computer);
        }
    }

    /// Clears a recorded start failure once a Worker starts, connects, or is
    /// removed.
    pub(super) fn clear_start_failure(&self, computer: Id) {
        let removed = self
            .start_failure
            .lock()
            .map(|mut failures| failures.remove(&computer).is_some())
            .unwrap_or(false);
        if removed {
            self.notify_start_failure_change();
            self.notify_link_change(computer);
        }
        self.clear_queue_rejected(computer);
    }

    /// When the Supervisor asked this Computer's next create to wait until.
    pub(crate) fn create_after(&self, computer: Id) -> Option<Instant> {
        self.create_after
            .lock()
            .ok()
            .and_then(|deadlines| deadlines.get(&computer).copied())
    }

    /// Returns a receiver that ticks on every pull-state transition.
    pub(crate) fn pull_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.pull_changes.subscribe()
    }

    /// Wakes every viewer waiting on a pull-state transition.
    fn notify_pull_change(&self) {
        self.pull_changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    /// Records that the Supervisor is pulling the Worker image.
    ///
    /// The phase is left to the tick that saw this answer: it knows the live
    /// demand, so an idle Computer settles Asleep instead of flickering
    /// `Asleep -> Starting -> Asleep` on every pull-wait pass.
    fn image_pulling(&self, computer: Id, retry_after: Duration) {
        if let Ok(mut pulling) = self.pulling.lock() {
            pulling.insert(computer);
        }
        // A new pull answer from the Supervisor means any earlier failure was
        // superseded: the retry after the pull cooldown starts a new attempt.
        let cleared_pull_failure = self
            .pull_failure
            .lock()
            .map(|mut failures| failures.remove(&computer).is_some())
            .unwrap_or(false);
        if let Ok(mut deadlines) = self.create_after.lock() {
            deadlines.insert(computer, self.clock().monotonic_now() + retry_after);
        }
        self.clear_start_failure(computer);
        self.notify_pull_change();
        if cleared_pull_failure {
            self.notify_link_change(computer);
        }
    }

    /// Records that the Worker image is present and its create succeeded.
    fn image_pulled(&self, computer: Id) {
        if let Ok(mut pulling) = self.pulling.lock() {
            pulling.remove(&computer);
        }
        let cleared_pull_failure = self
            .pull_failure
            .lock()
            .map(|mut failures| failures.remove(&computer).is_some())
            .unwrap_or(false);
        if let Ok(mut deadlines) = self.create_after.lock() {
            deadlines.remove(&computer);
        }
        self.notify_pull_change();
        if cleared_pull_failure {
            self.notify_link_change(computer);
        }
    }

    /// Records the Local Supervisor's pull failure and ends the wait.
    fn image_pull_failed(&self, computer: Id, failure: &str) {
        if let Ok(mut pulling) = self.pulling.lock() {
            pulling.remove(&computer);
        }
        let newly_failed = self
            .pull_failure
            .lock()
            .map(|mut failures| {
                failures
                    .insert(
                        computer,
                        PullFailure {
                            message: failure.to_owned(),
                            at: self.clock().monotonic_now(),
                        },
                    )
                    .is_none()
            })
            .unwrap_or(false);
        if let Ok(mut deadlines) = self.create_after.lock() {
            deadlines.remove(&computer);
        }
        self.notify_pull_change();
        if newly_failed {
            self.notify_link_change(computer);
        }
    }

    /// Clears a pull wait after any ordinary create failure.
    ///
    /// An ordinary error (a Cluster conflict, capacity, a timeout) says
    /// nothing about the image, so it must never make a waiting viewer report
    /// an image-pull failure.
    fn image_create_failed(&self, computer: Id) {
        if let Ok(mut pulling) = self.pulling.lock() {
            pulling.remove(&computer);
        }
        let cleared_pull_failure = self
            .pull_failure
            .lock()
            .map(|mut failures| failures.remove(&computer).is_some())
            .unwrap_or(false);
        if let Ok(mut deadlines) = self.create_after.lock() {
            deadlines.remove(&computer);
        }
        self.notify_pull_change();
        if cleared_pull_failure {
            self.notify_link_change(computer);
        }
    }

    /// Forgets everything this Space knows about a Computer's image pull.
    fn forget_image_pull(&self, computer: Id) {
        if let Ok(mut pulling) = self.pulling.lock() {
            pulling.remove(&computer);
        }
        let cleared_pull_failure = self
            .pull_failure
            .lock()
            .map(|mut failures| failures.remove(&computer).is_some())
            .unwrap_or(false);
        if let Ok(mut deadlines) = self.create_after.lock() {
            deadlines.remove(&computer);
        }
        self.notify_pull_change();
        if cleared_pull_failure {
            self.notify_link_change(computer);
        }
    }

    /// Whether a manual Wake still holds this Desktop awake.
    #[must_use]
    pub fn held(&self, computer: Id) -> bool {
        let now = self.clock().monotonic_now();
        self.held_until
            .lock()
            .ok()
            .and_then(|held| held.get(&computer).copied())
            .is_some_and(|hold| now < hold.until)
    }

    /// When the current manual Wake began, while its hold is recorded.
    #[must_use]
    pub fn hold_started(&self, computer: Id) -> Option<Instant> {
        self.held_until
            .lock()
            .ok()
            .and_then(|held| held.get(&computer).map(|hold| hold.started))
    }

    /// Takes a manual Wake's hold that expired on its own, returning when it
    /// began.
    ///
    /// A hold ended early through [`Self::clear_hold`] is already gone and
    /// returns nothing: the manager only needs the start time of a hold whose
    /// ten-minute window ran out with no work in it.
    pub(crate) fn take_expired_hold(&self, computer: Id, now: Instant) -> Option<Instant> {
        let mut held = self.held_until.lock().ok()?;
        let expired = held.get(&computer).is_some_and(|hold| now >= hold.until);
        if expired {
            held.remove(&computer).map(|hold| hold.started)
        } else {
            None
        }
    }

    /// Takes a manual Wake's hold whose window capacity pressure shortened,
    /// returning when the hold began.
    ///
    /// Only the manager calls this while pressure is `high` or `full`. The
    /// hold's recorded natural deadline is still respected by
    /// [`Self::take_expired_hold`]; this additional check lets pressure release
    /// an otherwise still-live hold early.
    pub(crate) fn take_pressure_expired_hold(
        &self,
        computer: Id,
        now: Instant,
        limit: Duration,
    ) -> Option<Instant> {
        let mut held = self.held_until.lock().ok()?;
        let expired = held
            .get(&computer)
            .is_some_and(|hold| now >= hold.started + limit);
        if expired {
            held.remove(&computer).map(|hold| hold.started)
        } else {
            None
        }
    }

    /// Holds this Desktop awake for ten minutes without work.
    ///
    /// The hold itself is the Wake's demand: it keeps the Worker up for its
    /// window but is not interactive work, so it does not move the
    /// interactive clock. A Wake that saw no work stops when the hold ends,
    /// and a quiet Watcher check during the hold only earns the short Watcher
    /// idle window after it.
    pub fn hold(&self, computer: Id) {
        if let Ok(mut held) = self.held_until.lock() {
            // The time is taken inside the hold's lock, so two concurrent
            // Wakes cannot reorder: the last writer always carries the newer
            // start and a window no shorter than the one it replaces.
            let now = self.clock().monotonic_now();
            held.insert(
                computer,
                Hold {
                    started: now,
                    until: now + WAKE_HOLD,
                },
            );
        }
    }

    /// Sets a manual Wake's hold window for a test that simulates its natural
    /// expiry without sleeping.
    #[cfg(test)]
    pub(crate) fn set_hold_for_test(&self, computer: Id, started: Instant, until: Instant) {
        if let Ok(mut held) = self.held_until.lock() {
            held.insert(computer, Hold { started, until });
        }
    }

    /// Ends a manual hold.
    pub fn clear_hold(&self, computer: Id) {
        if let Ok(mut held) = self.held_until.lock() {
            held.remove(&computer);
        }
    }

    /// Sets a Computer's background queue seat window for a test that
    /// simulates its natural expiry without sleeping.
    #[cfg(test)]
    pub(crate) fn set_background_wake_for_test(&self, computer: Id, until: Instant) {
        if let Ok(mut states) = self.background_wakes.lock() {
            states.entry(computer).or_default().seat_until = Some(until);
        }
    }

    /// Seeds one deferred wake for a test that drives the ready path without a
    /// real Chat Message.
    #[cfg(test)]
    pub(crate) fn set_deferred_wake_for_test(&self, wake: DeferredComputerWake) {
        if let Ok(mut states) = self.background_wakes.lock() {
            states.entry(wake.computer).or_default().wakes.push(wake);
        }
    }

    /// Records a Run as blocked inside a Hosted bind for a test that drives
    /// the yield path without a real queue wait.
    #[cfg(test)]
    pub(crate) fn track_queued_bind_for_test(&self, run: Id, computer: Id) {
        if let Ok(mut binds) = self.queued_binds.lock() {
            binds.insert(
                run,
                QueuedBind {
                    computer,
                    generation: 0,
                    state: QueuedBindState::Waiting,
                },
            );
        }
    }

    /// Creates a worker container. The manager owns creation; a User's Wake
    /// only starts an existing worker.
    pub(super) async fn create(
        &self,
        computer: Id,
        workspace: &str,
        token: &str,
    ) -> Result<CreateOutcome, String> {
        let outcome = self
            .client
            .create(computer, workspace, token, self.epoch())
            .await;
        match outcome {
            Ok(CreateOutcome::Created) => {
                self.image_pulled(computer);
                crate::metrics::install().worker_provision("ok");
                Ok(CreateOutcome::Created)
            }
            Ok(CreateOutcome::ImagePulling { retry_after }) => {
                // The image download is progress, not a failure: keep the
                // Computer Starting and do not ask again before the
                // Supervisor's own retry deadline.
                self.image_pulling(computer, retry_after);
                crate::metrics::install().worker_provision("pulling");
                Ok(CreateOutcome::ImagePulling { retry_after })
            }
            Ok(CreateOutcome::PullFailed(failure)) => {
                // Only the Local Supervisor's coded pull failure reaches a
                // waiting viewer as an image problem; an ordinary create
                // error stays an ordinary offline outcome.
                self.image_pull_failed(computer, &failure);
                crate::metrics::install().worker_provision("failed");
                Ok(CreateOutcome::PullFailed(failure))
            }
            Err(failure) => {
                // Never attribute an ordinary create error to the image: a
                // Cluster conflict or a timeout is not a failed download.
                self.image_create_failed(computer);
                crate::metrics::install().worker_provision("failed");
                Err(failure)
            }
        }
    }

    /// Starts a worker without a manual hold; the manager's tick uses it.
    ///
    /// The request names the demand's priority, fairness group, and queue
    /// time so the Supervisor can order waiting Hosted Workers fairly.
    pub(super) async fn start(
        &self,
        computer: Id,
        priority: StartPriority,
        fair_key: Option<&str>,
        queued_since_ms: Option<u64>,
    ) -> Result<StartOutcome, StartError> {
        let request = StartWorkerRequest {
            priority,
            fair_key: fair_key.map(str::to_owned),
            queued_since_ms,
        };
        self.client
            .start_with(computer, self.epoch(), &request)
            .await
    }

    /// Holds a Desktop awake because a User asked, and marks it starting.
    ///
    /// The manager creates the worker on its next tick and starts it; waking
    /// before the worker exists therefore waits for the manager instead of
    /// asking the Supervisor to start a container it has not created.
    pub async fn wake(&self, computer: Id) -> Result<(), String> {
        self.hold(computer);
        let transitioned = self
            .phases
            .lock()
            .map(|mut phases| {
                if phases.get(&computer).copied() == Some(WorkerPhase::Queued) {
                    // A queued Worker keeps its queue phase: overwriting it
                    // with Starting would end a waiting Run's or viewer's
                    // WaitWindow queue state. The manager still wakes from
                    // the demand notification and can upgrade the queue
                    // priority in place.
                    return false;
                }
                phases.insert(computer, WorkerPhase::Starting) != Some(WorkerPhase::Starting)
            })
            .unwrap_or(false);
        let cleared = self.clear_wake_failures_quiet(computer);
        if transitioned || cleared {
            self.notify_link_change(computer);
        }
        self.notify_demand_for(computer);
        Ok(())
    }

    /// Stops a Desktop and ends any manual hold.
    pub async fn stop(&self, computer: Id) -> Result<(), String> {
        self.clear_hold(computer);
        let result = self.stop_worker(computer).await;
        // The Supervisor answering `stopped` does not mean the channel is
        // gone yet: a Worker can acknowledge the stop while its link is still
        // sending an Action. Clearing the drain now would admit a Run that
        // binds during this shutdown window to a Worker already going away.
        // The manager's drain tick clears the mark once the link is offline
        // and the existing rules allow it.
        if result.is_ok() && !self.links_online(computer) {
            // An explicit stop is the drain's goal reached early: the user or
            // Admin ended the Worker, so the Computer may start again later.
            self.clear_draining(computer);
        }
        result
    }

    /// Sends one stop to the Supervisor and records what this Space saw.
    ///
    /// It deliberately does not touch a manual hold: a Wake can land between
    /// the manager's snapshot and this call, and the hold it took must survive
    /// so the next pass starts the Worker again. Only an explicit stop — a
    /// User's, an Admin's, or a departure — ends the hold, and it goes through
    /// [`Self::stop`].
    pub(crate) async fn stop_worker(&self, computer: Id) -> Result<(), String> {
        // The mark this stop is about to end. A Wake, viewer, or Run that
        // marks the Computer while the request is in flight bumps the
        // generation and keeps its mark and time.
        let generation = self.interactive_generation(computer);
        self.client.stop(computer, self.epoch()).await?;
        self.set_phase(computer, WorkerPhase::Asleep);
        // This Worker is down, so the next wake starts a fresh boot: only a
        // silent Watcher check's short window applies until interactive work
        // arrives again.
        self.clear_interactive_if_generation(computer, generation);
        // Every stop goes through here, each for a container that may predate
        // the current image or resources. The next start compares it again.
        self.mark_reconcile(computer);
        Ok(())
    }

    /// Marks a stopped Worker for reconciliation before its next start.
    fn mark_reconcile(&self, computer: Id) {
        if let Ok(mut pending) = self.reconcile.lock() {
            pending.insert(computer);
        }
    }

    /// Whether a stopped Worker still needs to be compared with the Supervisor.
    #[must_use]
    pub fn reconcile_pending(&self, computer: Id) -> bool {
        self.reconcile
            .lock()
            .map(|pending| pending.contains(&computer))
            .unwrap_or(false)
    }

    /// Clears the mark after the Supervisor reconciled the Worker.
    pub(super) fn reconciled(&self, computer: Id) {
        if let Ok(mut pending) = self.reconcile.lock() {
            pending.remove(&computer);
        }
    }

    /// Removes a Desktop's worker. A worker the Supervisor no longer has is
    /// already in the state the caller asked for.
    pub(crate) async fn delete(&self, computer: Id, runtime: &SharedRuntime) -> Result<(), String> {
        let result = self.client.delete(computer, self.epoch()).await;
        if result.is_ok() {
            self.forget_resets(computer);
            self.forget_image_pull(computer);
            self.clear_start_failure(computer);
            self.clear_queue_rejected(computer);
            self.reconciled(computer);
            if let Ok(mut runtime) = runtime.lock() {
                runtime.end_reset(computer);
            }
            if let Ok(mut phases) = self.phases.lock() {
                phases.remove(&computer);
            }
            self.clear_hold(computer);
            self.clear_draining(computer);
            self.clear_background_wakes(computer);
            if let Ok(mut deadlines) = self.create_after.lock() {
                deadlines.remove(&computer);
            }
            if let Ok(mut resets) = self.backoff_resets.lock() {
                resets.remove(&computer);
            }
            if let Ok(mut lifecycle) = self.lifecycle.lock() {
                lifecycle.retain(|_, entry| entry.strong_count() > 0);
            }
            // The Computer is gone: its interactive history must not outlive
            // it in this long-lived Space's memory.
            self.clear_interactive(computer);
        }
        result
    }

    /// Removes one Worker PVC and its Secrets on the Supervisor without
    /// touching this process's demand, hold, or phase state.
    ///
    /// An archived Workspace restore starts by deleting any residual PVC the
    /// last archive left behind. The user's Wake hold and the Run demand that
    /// triggered the restore must survive that cleanup so the Worker starts
    /// once the restore completes.
    pub(crate) async fn delete_supervisor_worker(&self, computer: Id) -> Result<(), String> {
        self.client
            .delete_treating_gone(computer, self.epoch())
            .await
    }

    /// Resolves a reset whose original command returned an unknown result.
    pub(super) async fn reconcile_reset<H: WorkerResetHost + ?Sized>(
        &self,
        server: &H,
        computer: Id,
    ) {
        let tracking = self.resets.lock().ok().and_then(|resets| {
            resets
                .values()
                .filter(|tracking| tracking.computer == computer && !tracking.foreground)
                .max_by_key(|tracking| tracking.poll.started)
                .cloned()
        });
        let Some(mut tracking) = tracking else {
            return;
        };
        if !self.is_current_reset(computer, tracking.op_id) {
            return;
        }
        let outcome = if tracking.confirmed_complete {
            Some(Ok(()))
        } else {
            match self.client.poll_reset(computer, &mut tracking.poll).await {
                ResetPoll::Complete => {
                    tracking.confirmed_complete = true;
                    Some(Ok(()))
                }
                ResetPoll::Released => Some(Err(
                    "a newer reset generation replaced this operation".to_owned(),
                )),
                ResetPoll::Failed(error) if !error.is_unknown() => {
                    Some(Err(error.message().to_owned()))
                }
                ResetPoll::Failed(_)
                | ResetPoll::Invalid(_)
                | ResetPoll::Pending
                | ResetPoll::Unavailable => None,
            }
        };
        if !self.is_current_reset(computer, tracking.op_id) {
            return;
        }
        self.save_reset_tracking(&tracking);
        let Some(outcome) = outcome else {
            return;
        };
        if !self.is_current_reset(computer, tracking.op_id) {
            return;
        }
        // A confirmed completion also answers the original command. The row
        // must be settled before the mark is released and the pumps are
        // woken: once Runs can write to the Workspace again, an unsettled row
        // would let a same-id retry take it over and clear the new work.
        if outcome.is_ok()
            && let Err(error) = server
                .settle_reset_command(tracking.command, tracking.result.clone())
                .await
        {
            // Keep the mark and the tracking, so the next pass retries the
            // settlement instead of releasing a Computer whose command id
            // would still be retryable.
            tracing::warn!(
                target: "neha::worker",
                event = "worker.reset.settle.failed",
                computer_id = %computer,
                command_id = %tracking.command,
                error_message = scrub_error(&error.to_string()).as_str(),
                "a confirmed Worker reset could not settle its command; the Computer stays reserved"
            );
            return;
        }
        if !self.is_current_reset(computer, tracking.op_id) {
            return;
        }
        server.finish_reset_state(computer, tracking.command, outcome.is_err());
        self.forget_reset(computer, tracking.op_id);
        server.wake_reset_runs();
        match outcome {
            Ok(()) => tracing::info!(
                target: "neha::worker",
                event = "worker.reset.recovered",
                computer_id = %computer,
                "a Worker reset completed after an unknown result"
            ),
            Err(error) => tracing::warn!(
                target: "neha::worker",
                event = "worker.reset.recovery_failed",
                computer_id = %computer,
                error_message = scrub_error(&error).as_str(),
                "a Worker reset could not be confirmed; the Computer is available again"
            ),
        }
    }
}

#[cfg(test)]
mod tests;
