//! The Workspace archive and restore state machine.
//!
//! The durable ledger (`computer_workspace_archives`) is the authority and the
//! worker manager drives every transition under the Computer's lifecycle lock:
//!
//! - an `active` Computer whose idle deadline is due signs one S3 `PUT`,
//!   asks the Supervisor for an archive Job, waits for its terminal state,
//!   verifies the object with an S3 `HEAD`, records `archived`, and only then
//!   deletes the Worker PVC;
//! - an `archived` Computer never creates an empty PVC, and a demand restores
//!   it through the independent Supervisor restore endpoint (a `404` from an
//!   older Supervisor keeps it `archived` and fails closed);
//! - every failure before the S3 object is verified keeps the PVC and returns
//!   the Computer to `active` with a retry delay;
//! - a crash in `archiving`, `restoring`, or an `archived` row whose PVC was
//!   not yet deleted is self-healed from the Supervisor's transfer status and
//!   the verified archive object.
//!
//! The manager keeps the process-local mirror in [`WorkerRuntime`] so viewers,
//! the Run binder, and commands can see the state without a database read;
//! every transition here also writes the durable ledger first.

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use neha::diagnostics::scrub_error;
use neha::id::Id;
use neha::time::Timestamp;

use crate::server::SpaceServer;
use crate::workers::{
    RestoreStart, TransferPostOutcome, TransferState, TransferStatusOutcome, WorkerPhase,
    WorkerRuntime,
};
use neha_blob::blobs::{
    WORKSPACE_ARCHIVE_PRESIGN_TTL, worker_archive_key_generation, workspace_archive_key,
};
use neha_record_sql::store::ProjectedStore;
use neha_record_sql::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

use super::{ComputerTick, ComputerTickOutcome, compute_admission};
use super::{demanded, refuse_compute_start, refused_outcome, supervised, token_for};

/// Smallest byte size a verified Workspace archive may have.
///
/// A gzip stream alone carries a 10-byte header and an 8-byte trailer, and a
/// tar stream ends with two 512-byte zero blocks; 32 bytes rejects the empty
/// and truncated objects that a broken Job could report while leaving room for
/// the smallest valid compressed tar.
const MIN_WORKSPACE_ARCHIVE_BYTES: u64 = 32;

/// Refreshes the in-memory mirror from the durable ledger.
///
/// The manager calls this when it starts and on its interval pass while
/// archiving is enabled, so a deadline recorded by a Wake, a Bot removal, or a
/// command is observed without every Computer's tick reading the database.
pub(crate) async fn sync(server: &SpaceServer, runtime: &WorkerRuntime) -> bool {
    #[cfg(test)]
    if runtime.archive_sync_failing_for_test() {
        let first = runtime.mark_archive_ledger_unknown();
        if first {
            tracing::warn!(
                target: "neha::worker",
                event = "worker.archive.sync_failed",
                "the Workspace archive ledger could not be read; Workers stop starting until it recovers"
            );
        }
        return false;
    }
    match server.store.computer_workspace_archives().await {
        Ok(rows) => {
            runtime.replace_workspace_archive_rows(rows);
            true
        }
        Err(error) => {
            let first = runtime.mark_archive_ledger_unknown();
            if first {
                tracing::warn!(
                    target: "neha::worker",
                    event = "worker.archive.sync_failed",
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "the Workspace archive ledger could not be read; Workers stop starting until it recovers"
                );
            }
            false
        }
    }
}

/// How often the manager re-reads the archive ledger when it is known.
pub(crate) const SYNC_INTERVAL: Duration = Duration::from_secs(60);

/// How often the manager sweeps unreferenced Workspace archive objects.
pub(crate) const ORPHAN_SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// The most unreferenced objects one sweep pass deletes.
const ORPHAN_SWEEP_MAX: usize = 64;

/// How often the manager retries queued orphan deletes.
pub(crate) const ORPHAN_RETRY_INTERVAL: Duration = Duration::from_secs(60);

/// The most queued orphan objects one retry pass attempts.
const ORPHAN_RETRY_MAX: usize = 16;

/// First retry delay for a failed orphan delete, doubled per failure.
const ORPHAN_RETRY_BASE: Duration = Duration::from_secs(60);

/// Maximum backoff for one failing orphan object delete.
const ORPHAN_RETRY_MAX_DELAY: Duration = Duration::from_secs(60 * 60);

/// Total deadline for one background orphan retry/sweep task.
pub(crate) const ORPHAN_TASK_DEADLINE: Duration = Duration::from_secs(30);

/// Clock safety margin subtracted from the ledger snapshot start when the
/// orphan sweep decides whether an object is old enough to delete.
///
/// A new owner may produce an unreferenced key right after the old owner read
/// its ledger snapshot; only objects whose store timestamp is at least this
/// much older than that snapshot can be deleted safely. Missing or unparseable
/// timestamps fail closed and are skipped.
pub(crate) const ORPHAN_SWEEP_CLOCK_MARGIN_SECONDS: i64 = 10 * 60;

/// Whether one listed object is old enough to be an orphan under the sweep
/// waterline (`last_modified + margin <= snapshot_started_at`).
///
/// An absent timestamp is never old enough.
#[must_use]
pub(crate) fn sweep_object_is_old_enough(
    last_modified_micros: Option<i64>,
    snapshot_started_at_micros: i64,
) -> bool {
    let margin = ORPHAN_SWEEP_CLOCK_MARGIN_SECONDS.saturating_mul(1_000_000);
    last_modified_micros
        .is_some_and(|modified| modified.saturating_add(margin) <= snapshot_started_at_micros)
}

/// Queues one archive object key for a bounded best-effort retry.
fn queue_orphan(runtime: &WorkerRuntime, key: &str) {
    runtime.queue_orphan_object(key);
}

/// Queues one obsolete archive object; the manager's background retry deletes
/// it later. Hot paths (restore completion, reset, archive failure) never wait
/// on an S3 DELETE.
fn cleanup_archive_object(runtime: &WorkerRuntime, key: &str) {
    queue_orphan(runtime, key);
}

/// Retries the queued unreferenced archive object deletes.
///
/// Runs from the manager's own low-frequency background task, never from a
/// Computer tick: at most [`ORPHAN_RETRY_MAX`] eligible keys per pass, each
/// failing key backed off exponentially from [`ORPHAN_RETRY_BASE`] up to
/// [`ORPHAN_RETRY_MAX_DELAY`]. A slow or unavailable S3 therefore cannot block
/// create/start/restore for any Computer.
pub(crate) async fn retry_orphan_deletes(server: &SpaceServer, runtime: &WorkerRuntime) {
    if server.is_closed() || !server.is_live_owner() {
        return;
    }
    // The durable ledger is authoritative: a stale mirror must never let a
    // supposed orphan delete an object that the current owner now references.
    let rows = match server.store.computer_workspace_archives().await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                target: "neha::worker",
                event = "worker.archive.retry_ledger_failed",
                error_message = scrub_error(&error.to_string()).as_str(),
                "the Workspace archive ledger could not be read for orphan retry"
            );
            return;
        }
    };
    let referenced = archive_referenced_keys(&rows);
    let now = Timestamp::now().as_microseconds();
    let keys: Vec<String> = {
        let memory = runtime.archive_memory();
        memory
            .orphan_objects
            .iter()
            .filter(|entry| entry.next_retry_at <= now)
            .take(ORPHAN_RETRY_MAX)
            .map(|entry| entry.key.clone())
            .collect()
    };
    for key in keys {
        if server.is_closed() || !server.is_live_owner() {
            return;
        }
        if referenced.contains(&key) {
            // The ledger references this object again (or always did): drop
            // the obsolete queue entry without deleting the bytes.
            runtime
                .archive_memory()
                .orphan_objects
                .retain(|entry| entry.key != key);
            continue;
        }
        match server.blobs.delete_workspace_archive(&key).await {
            Ok(()) => {
                runtime
                    .archive_memory()
                    .orphan_objects
                    .retain(|entry| entry.key != key);
            }
            Err(error) => {
                let now = Timestamp::now().as_microseconds();
                let mut memory = runtime.archive_memory();
                if let Some(entry) = memory
                    .orphan_objects
                    .iter_mut()
                    .find(|entry| entry.key == key)
                {
                    entry.failures = entry.failures.saturating_add(1);
                    entry.next_retry_at = now.saturating_add(orphan_retry_delay(entry.failures));
                }
                tracing::debug!(
                    target: "neha::worker",
                    event = "worker.archive.object_delete_retry_failed",
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "an unreferenced Workspace archive object delete is retried later"
                );
            }
        }
    }
}

/// Exponential backoff for one failing orphan object delete.
fn orphan_retry_delay(failures: u32) -> i64 {
    let base = i64::try_from(ORPHAN_RETRY_BASE.as_micros()).unwrap_or(i64::MAX);
    let cap = i64::try_from(ORPHAN_RETRY_MAX_DELAY.as_micros()).unwrap_or(i64::MAX);
    let shift = failures.saturating_sub(1).min(16);
    base.saturating_mul(1_i64 << shift).min(cap)
}

/// Records that one Hosted Computer was awake or woken now.
///
/// The store creates the row when the Computer has none and clears
/// `unassigned_since`; the mirror follows so the archive deadline moves
/// forward without waiting for the next ledger sync.
pub(crate) async fn record_workspace_awake(
    store: &ProjectedStore,
    runtime: Option<&WorkerRuntime>,
    computer: Id,
) {
    // Tracking writes are a no-op while archiving is disabled, matching the
    // Store: a dormant feature must not create rows.
    if !store.workspace_archive_policy().is_active() {
        return;
    }
    let now = Timestamp::now().as_microseconds();
    if let Err(error) = store.record_workspace_awake(computer, now).await {
        tracing::warn!(
            target: "neha::worker",
            event = "worker.archive.awake_failed",
            computer_id = %computer,
            error_message = scrub_error(&error.to_string()).as_str(),
            "a Hosted Computer wake could not be recorded for archiving"
        );
        return;
    }
    if let Some(runtime) = runtime {
        let mut memory = runtime.archive_memory();
        match memory.rows.get_mut(&computer) {
            Some(row) => {
                row.last_awake_at = now;
                row.unassigned_since = None;
                row.updated_at = now;
            }
            None => {
                memory.rows.insert(
                    computer,
                    WorkspaceArchiveRow {
                        computer_id: computer,
                        state: WorkspaceArchiveState::Active,
                        last_awake_at: now,
                        unassigned_since: None,
                        archive_generation: 0,
                        object_key: None,
                        sha256: None,
                        bytes: None,
                        updated_at: now,
                    },
                );
            }
        }
    }
}

/// Records that one Hosted Computer's Worker stopped (an idle stop, a drain
/// stop, or an explicit stop).
///
/// Uses the Store's atomic activity update: only `last_awake_at` and
/// `updated_at` move, so a concurrent Bot unassignment's `unassigned_since`
/// can never be overwritten from a stale row. A missing row is not created;
/// the next real wake/start records one. The mirror's activity timestamp is
/// refreshed in place without touching its unassigned value.
pub(crate) async fn record_workspace_stop(
    store: &ProjectedStore,
    runtime: Option<&WorkerRuntime>,
    computer: Id,
) {
    if !store.workspace_archive_policy().is_active() {
        return;
    }
    let now = Timestamp::now().as_microseconds();
    match store.record_workspace_activity(computer, now).await {
        Ok(true) => {
            if let Some(runtime) = runtime {
                let mut memory = runtime.archive_memory();
                if let Some(row) = memory.rows.get_mut(&computer) {
                    row.last_awake_at = now;
                    row.updated_at = now;
                }
            }
        }
        Ok(false) => {}
        Err(error) => tracing::warn!(
            target: "neha::worker",
            event = "worker.archive.stop_failed",
            computer_id = %computer,
            error_message = scrub_error(&error.to_string()).as_str(),
            "a Worker stop could not refresh the archive activity time"
        ),
    }
}

/// Runs the archive lifecycle when it owns this tick, or returns `None` for an
/// active Computer with no archive due so the normal Worker logic decides.
pub(super) async fn tick(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    tick: &ComputerTick,
) -> Option<ComputerTickOutcome> {
    let row = runtime.workspace_archive_row(tick.computer)?;
    match row.state {
        WorkspaceArchiveState::Active => active_tick(server, runtime, tick, row).await,
        WorkspaceArchiveState::Archiving => {
            Some(advance_archive(server, runtime, tick, row, tick.stopped).await)
        }
        WorkspaceArchiveState::Archived => Some(archived_tick(server, runtime, tick, row).await),
        WorkspaceArchiveState::Restoring => Some(advance_restore(server, runtime, tick, row).await),
    }
}

/// The outcome of a tick whose lifecycle the archive state machine owns.
fn outcome(
    computer: Id,
    phase: WorkerPhase,
    provisioned: bool,
    running: bool,
    stopped: bool,
    last_work_active: Option<Instant>,
    error: Option<String>,
) -> ComputerTickOutcome {
    ComputerTickOutcome {
        computer,
        provisioned,
        running,
        stopped,
        last_work_active,
        phase: Some(phase),
        start_attempted: None,
        error,
        gone: false,
        skipped: false,
    }
}

fn now_micros() -> i64 {
    Timestamp::now().as_microseconds()
}

/// Whether `budget` has elapsed since a wall-clock microsecond start.
fn elapsed(start_micros: i64, budget: Duration) -> bool {
    let budget = i64::try_from(budget.as_micros()).unwrap_or(i64::MAX);
    now_micros() >= start_micros.saturating_add(budget)
}

/// A wall-clock instant `delay` from now.
fn retry_at(delay: Duration) -> Timestamp {
    let delay = i64::try_from(delay.as_micros()).unwrap_or(i64::MAX);
    Timestamp::from_microseconds(now_micros().saturating_add(delay)).unwrap_or_else(Timestamp::now)
}

fn retry_blocked(retry_after: Option<Timestamp>) -> bool {
    retry_after.is_some_and(|retry| Timestamp::now() < retry)
}

/// Whether the manager may poll one transfer status now.
fn poll_due(run: &crate::workers::TransferRun, interval: Duration) -> bool {
    run.last_poll.is_none_or(|last| last.elapsed() >= interval)
}

fn mark_polled(
    runtime: &WorkerRuntime,
    computer: Id,
    generation: Option<i64>,
    restore: bool,
) -> crate::workers::TransferRun {
    let mut memory = runtime.archive_memory();
    let run = memory.runs.entry(computer).or_default();
    run.last_poll = Some(Instant::now());
    if let Some(generation) = generation {
        if restore {
            run.restore_generation = Some(generation);
        } else {
            run.archive_generation = Some(generation);
        }
    }
    run.clone()
}

/// The mirror row currently stored for one Computer.
fn mirrored_row(runtime: &WorkerRuntime, computer: Id) -> Option<WorkspaceArchiveRow> {
    runtime.workspace_archive_row(computer)
}

/// Re-reads one row after a store transition and updates the mirror.
async fn refresh_row(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    computer: Id,
) -> Option<WorkspaceArchiveRow> {
    match server.store.computer_workspace_archive(computer).await {
        Ok(Some(row)) => {
            runtime.set_workspace_archive_row(row.clone());
            Some(row)
        }
        Ok(None) => {
            runtime.forget_workspace_archive(computer);
            None
        }
        Err(error) => {
            tracing::warn!(
                target: "neha::worker",
                event = "worker.archive.read_failed",
                computer_id = %computer,
                error_message = scrub_error(&error.to_string()).as_str(),
                "a Workspace archive row could not be read"
            );
            mirrored_row(runtime, computer)
        }
    }
}

/// Defers one active Computer's archive attempt to the next idle window.
///
/// The Store sets `last_awake_at = now`, clears `unassigned_since`, and
/// refreshes the authoritative wakeup in the same transaction, so neither a
/// passivated Space nor a restart retries immediately. A failure of the defer
/// itself is surfaced to the manager (which backs off the Computer).
async fn defer_active_archive(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    computer: Id,
    now: i64,
) -> Result<(), String> {
    match server.store.defer_workspace_archive(computer, now).await {
        Ok(true) => {
            if let Some(mut row) = runtime.workspace_archive_row(computer) {
                row.last_awake_at = now;
                row.unassigned_since = None;
                row.updated_at = now;
                runtime.set_workspace_archive_row(row);
            }
            Ok(())
        }
        Ok(false) => {
            refresh_row(server, runtime, computer).await;
            Ok(())
        }
        Err(error) => {
            let message = scrub_error(&error.to_string());
            tracing::warn!(
                target: "neha::worker",
                event = "worker.archive.defer_failed",
                computer_id = %computer,
                error_message = message.as_str(),
                "a failed Workspace archive could not defer its next idle window"
            );
            Err(message)
        }
    }
}

/// The archive object keys the durable ledger still references.
fn archive_referenced_keys(rows: &[WorkspaceArchiveRow]) -> HashSet<String> {
    rows.iter()
        .filter_map(|row| match row.state {
            WorkspaceArchiveState::Archived
            | WorkspaceArchiveState::Restoring
            | WorkspaceArchiveState::Archiving => row.object_key.clone(),
            WorkspaceArchiveState::Active => None,
        })
        .collect()
}

/// Records a wake when the manager observes the Worker come online.
pub(super) async fn note_awake(server: &SpaceServer, runtime: &WorkerRuntime, computer: Id) {
    record_workspace_awake(server.store.as_ref(), Some(runtime), computer).await;
}

/// Records a Worker stop without clearing a last-Bot `unassigned_since`.
pub(super) async fn note_stop(server: &SpaceServer, runtime: &WorkerRuntime, computer: Id) {
    record_workspace_stop(server.store.as_ref(), Some(runtime), computer).await;
}

/// Decides whether one active Computer may start archiving now.
async fn active_tick(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    tick: &ComputerTick,
    row: WorkspaceArchiveRow,
) -> Option<ComputerTickOutcome> {
    let computer = tick.computer;
    let policy = server.store.workspace_archive_policy();
    if !policy.is_active() || runtime.always_on() {
        return None;
    }
    let due = row.archive_due_at(policy.idle_days)?;
    if due.as_microseconds() > now_micros() {
        return None;
    }
    if (tick.running && !tick.reconcile_pending)
        || server.links.online(computer)
        || runtime.is_draining(computer)
    {
        return None;
    }
    if tick.provisioned && !tick.stopped {
        // The normal idle path owns stopping a Worker that is still recorded
        // as running; the archive starts on a later tick once it is asleep.
        return None;
    }
    let resetting = server
        .runtime
        .lock()
        .map(|runtime| runtime.is_resetting(computer))
        .unwrap_or(true);
    if resetting {
        return None;
    }
    if demanded(server, runtime, computer) {
        return None;
    }
    if !matches!(server.store.workspace_archives_ready().await, Ok(true)) {
        return None;
    }
    // The Supervisor is the only evidence that a PVC exists: a Worker that
    // was never provisioned has nothing to archive, and an older Supervisor
    // answers the route with 404. Every preflight failure defers the durable
    // idle clock (active last_awake_at = now) instead of polling in a storm;
    // the next archive attempt waits for the next idle window, a Wake, or a
    // Bot assignment.
    let deferred = now_micros();
    match runtime.workspace_archive_status(computer).await {
        TransferStatusOutcome::Missing => {
            let error = defer_active_archive(server, runtime, computer, deferred)
                .await
                .err();
            return Some(outcome(
                computer,
                WorkerPhase::Asleep,
                tick.provisioned,
                false,
                tick.stopped,
                tick.last_work_active,
                error,
            ));
        }
        TransferStatusOutcome::Unavailable(message) | TransferStatusOutcome::Invalid(message) => {
            let error = defer_active_archive(server, runtime, computer, deferred)
                .await
                .err()
                .or(Some(message));
            return Some(outcome(
                computer,
                WorkerPhase::Asleep,
                tick.provisioned,
                false,
                tick.stopped,
                tick.last_work_active,
                error,
            ));
        }
        TransferStatusOutcome::Status(status) => {
            if status.state == TransferState::Running {
                let error = defer_active_archive(server, runtime, computer, deferred)
                    .await
                    .err();
                return Some(outcome(
                    computer,
                    WorkerPhase::Asleep,
                    tick.provisioned,
                    false,
                    tick.stopped,
                    tick.last_work_active,
                    error,
                ));
            }
        }
    }

    // A Worker Pod left over from before a Space restart would make the
    // Supervisor's archive request conflict; stopping it is harmless for a
    // Computer with no demand and guarantees the PVC is not mounted twice.
    let mut stopped = tick.stopped;
    if !stopped {
        match supervised(computer, "stop", runtime.stop_worker(computer)).await {
            Ok(()) => stopped = true,
            Err(failure) => {
                return Some(outcome(
                    computer,
                    WorkerPhase::Asleep,
                    tick.provisioned,
                    false,
                    stopped,
                    tick.last_work_active,
                    Some(failure),
                ));
            }
        }
    }
    if demanded(server, runtime, computer) {
        return Some(outcome(
            computer,
            WorkerPhase::Starting,
            tick.provisioned,
            false,
            stopped,
            tick.last_work_active,
            None,
        ));
    }

    let now = now_micros();
    let next_generation = row.archive_generation.saturating_add(1).max(1);
    let nonce = runtime.new_workspace_archive_nonce();
    let key = workspace_archive_key(
        computer,
        u64::try_from(next_generation).unwrap_or(u64::MAX),
        &nonce,
    );
    let generation = match server
        .store
        .begin_workspace_archive(computer, now, &key)
        .await
    {
        Ok(Some(generation)) => generation,
        Ok(None) => {
            refresh_row(server, runtime, computer).await;
            return Some(outcome(
                computer,
                WorkerPhase::Asleep,
                tick.provisioned,
                false,
                stopped,
                tick.last_work_active,
                None,
            ));
        }
        Err(error) => {
            return Some(outcome(
                computer,
                WorkerPhase::Asleep,
                tick.provisioned,
                false,
                stopped,
                tick.last_work_active,
                Some(scrub_error(&error.to_string())),
            ));
        }
    };
    let mut archiving = row;
    archiving.state = WorkspaceArchiveState::Archiving;
    archiving.archive_generation = generation;
    // The key generated for the new generation is persisted by the begin CAS
    // and carried by the ledger/mirror through crash recovery, presign, POST,
    // HEAD, and complete. Under a single writer the returned generation always
    // matches `next_generation`; a mismatch would mean another writer moved
    // the row, so reload it instead of trusting a mismatched key.
    if generation != next_generation {
        refresh_row(server, runtime, computer).await;
        return Some(outcome(
            computer,
            WorkerPhase::Asleep,
            tick.provisioned,
            false,
            stopped,
            tick.last_work_active,
            Some("the Workspace archive generation moved concurrently".to_owned()),
        ));
    }
    archiving.object_key = Some(key.clone());
    archiving.sha256 = None;
    archiving.bytes = None;
    archiving.updated_at = now;
    runtime.set_workspace_archive_row(archiving.clone());
    {
        let mut memory = runtime.archive_memory();
        let run = memory.runs.entry(computer).or_default();
        run.started_at = now;
        run.last_poll = None;
        run.archive_generation = Some(generation);
        run.retry_after = None;
    }
    let signed = match server
        .blobs
        .presign_workspace_archive_write(&key, WORKSPACE_ARCHIVE_PRESIGN_TTL)
        .await
    {
        Ok(signed) => signed,
        Err(error) => {
            return Some(
                fail_archive(
                    server,
                    runtime,
                    tick,
                    &archiving,
                    stopped,
                    format!("the archive upload could not be signed: {error}"),
                )
                .await,
            );
        }
    };
    Some(
        start_archive_job(
            server,
            runtime,
            tick,
            &archiving,
            stopped,
            &signed.uri,
            &signed.headers,
        )
        .await,
    )
}

/// Sends `POST /archive` for one `archiving` row and classifies the answer.
async fn start_archive_job(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    tick: &ComputerTick,
    row: &WorkspaceArchiveRow,
    stopped: bool,
    url: &str,
    headers: &BTreeMap<String, String>,
) -> ComputerTickOutcome {
    let computer = tick.computer;
    let generation = row.archive_generation;
    let result = runtime
        .workspace_archive_start(computer, generation, &tick.workspace, url, headers)
        .await;
    match result {
        TransferPostOutcome::Accepted => {
            mark_polled(runtime, computer, Some(generation), false);
            outcome(
                computer,
                if demanded(server, runtime, computer) {
                    WorkerPhase::Starting
                } else {
                    WorkerPhase::Asleep
                },
                tick.provisioned,
                false,
                stopped,
                tick.last_work_active,
                None,
            )
        }
        TransferPostOutcome::Missing => {
            tracing::info!(
                target: "neha::worker",
                event = "worker.archive.unsupported",
                computer_id = %computer,
                "the Supervisor has no archive endpoint or no volume for this Worker; skipping archive"
            );
            fail_archive(
                server,
                runtime,
                tick,
                row,
                stopped,
                "archive is unavailable".to_owned(),
            )
            .await
        }
        TransferPostOutcome::Conflict(message)
        | TransferPostOutcome::Rejected(message)
        | TransferPostOutcome::Unavailable(message) => {
            // A lost POST answer may still have accepted the Job, but keeping
            // `archiving` would retry forever without a durable defer; rolling
            // back to active keeps the PVC, defers the next idle window, and
            // queues this exact nonce key for best-effort cleanup.
            fail_archive(server, runtime, tick, row, stopped, message).await
        }
    }
}

/// Polls the archive Job until it is terminal, verifies S3, and releases the
/// PVC only after the verified `archived` row is durable.
async fn advance_archive(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    tick: &ComputerTick,
    mut row: WorkspaceArchiveRow,
    stopped: bool,
) -> ComputerTickOutcome {
    let computer = tick.computer;
    let timing = runtime.config.workspace_archive;
    let generation = row.archive_generation;
    let run = {
        let mut memory = runtime.archive_memory();
        let run = memory.runs.entry(computer).or_default();
        if run.archive_generation != Some(generation) {
            run.started_at = row.updated_at;
            run.archive_generation = Some(generation);
            run.last_poll = None;
        }
        run.clone()
    };
    let waiting = |error: Option<String>| {
        outcome(
            computer,
            if demanded(server, runtime, computer) {
                WorkerPhase::Starting
            } else {
                WorkerPhase::Asleep
            },
            tick.provisioned,
            false,
            stopped,
            tick.last_work_active,
            error,
        )
    };
    if elapsed(run.started_at, timing.archive_timeout) {
        return fail_archive(
            server,
            runtime,
            tick,
            &row,
            stopped,
            "the archive job did not finish in time".to_owned(),
        )
        .await;
    }
    if !poll_due(&run, timing.poll) {
        return waiting(None);
    }
    mark_polled(runtime, computer, Some(generation), false);
    match runtime.workspace_archive_status(computer).await {
        TransferStatusOutcome::Missing => {
            if row.object_key.is_some() && row.sha256.is_some() && row.bytes.is_some() {
                return complete_verified_archive(server, runtime, tick, row, stopped).await;
            }
            fail_archive(
                server,
                runtime,
                tick,
                &row,
                stopped,
                "the Supervisor no longer holds the Worker volume".to_owned(),
            )
            .await
        }
        TransferStatusOutcome::Unavailable(message) | TransferStatusOutcome::Invalid(message) => {
            fail_archive(server, runtime, tick, &row, stopped, message).await
        }
        TransferStatusOutcome::Status(status) => {
            if status.generation != generation as u64 {
                if status.generation > generation as u64 {
                    return fail_archive(
                        server,
                        runtime,
                        tick,
                        &row,
                        stopped,
                        "the Supervisor reports a newer archive generation".to_owned(),
                    )
                    .await;
                }
                // The Supervisor has not recorded this generation yet (a lost
                // POST answer or a generation recorded by an earlier attempt),
                // so ask again for the same generation, which is idempotent.
                let Some(key) = row.object_key.clone() else {
                    return fail_archive(
                        server,
                        runtime,
                        tick,
                        &row,
                        stopped,
                        "the archiving row lost its persisted object key".to_owned(),
                    )
                    .await;
                };
                let signed = match server
                    .blobs
                    .presign_workspace_archive_write(&key, WORKSPACE_ARCHIVE_PRESIGN_TTL)
                    .await
                {
                    Ok(signed) => signed,
                    Err(error) => {
                        return fail_archive(
                            server,
                            runtime,
                            tick,
                            &row,
                            stopped,
                            format!("the archive upload could not be signed: {error}"),
                        )
                        .await;
                    }
                };
                return start_archive_job(
                    server,
                    runtime,
                    tick,
                    &row,
                    stopped,
                    &signed.uri,
                    &signed.headers,
                )
                .await;
            }
            match status.state {
                TransferState::None => {
                    let Some(key) = row.object_key.clone() else {
                        return fail_archive(
                            server,
                            runtime,
                            tick,
                            &row,
                            stopped,
                            "the archiving row lost its persisted object key".to_owned(),
                        )
                        .await;
                    };
                    let signed = match server
                        .blobs
                        .presign_workspace_archive_write(&key, WORKSPACE_ARCHIVE_PRESIGN_TTL)
                        .await
                    {
                        Ok(signed) => signed,
                        Err(error) => {
                            return fail_archive(
                                server,
                                runtime,
                                tick,
                                &row,
                                stopped,
                                format!("the archive upload could not be signed: {error}"),
                            )
                            .await;
                        }
                    };
                    start_archive_job(
                        server,
                        runtime,
                        tick,
                        &row,
                        stopped,
                        &signed.uri,
                        &signed.headers,
                    )
                    .await
                }
                TransferState::Running => waiting(None),
                TransferState::Complete => {
                    let Some(sha256) = status.sha256.clone() else {
                        return fail_archive(
                            server,
                            runtime,
                            tick,
                            &row,
                            stopped,
                            "the archive job reported no checksum".to_owned(),
                        )
                        .await;
                    };
                    let Some(bytes) = status.bytes else {
                        return fail_archive(
                            server,
                            runtime,
                            tick,
                            &row,
                            stopped,
                            "the archive job reported no size".to_owned(),
                        )
                        .await;
                    };
                    if bytes < MIN_WORKSPACE_ARCHIVE_BYTES {
                        return fail_archive(
                            server,
                            runtime,
                            tick,
                            &row,
                            stopped,
                            format!(
                                "the archive job reported an impossibly small object of {bytes} bytes"
                            ),
                        )
                        .await;
                    }
                    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                        return fail_archive(
                            server,
                            runtime,
                            tick,
                            &row,
                            stopped,
                            "the archive job reported an invalid checksum".to_owned(),
                        )
                        .await;
                    }
                    let Some(key) = row.object_key.clone() else {
                        return fail_archive(
                            server,
                            runtime,
                            tick,
                            &row,
                            stopped,
                            "the archiving row lost its persisted object key".to_owned(),
                        )
                        .await;
                    };
                    match server.blobs.workspace_archive_head(&key).await {
                        Ok(length) if length == bytes => {
                            row.object_key = Some(key);
                            row.sha256 = Some(sha256);
                            row.bytes = Some(i64::try_from(bytes).unwrap_or(i64::MAX));
                            complete_verified_archive(server, runtime, tick, row, stopped).await
                        }
                        Ok(length) => fail_archive(
                            server,
                            runtime,
                            tick,
                            &row,
                            stopped,
                            format!(
                                "the archived object length {length} does not match the reported {bytes}"
                            ),
                        )
                        .await,
                        Err(error) => fail_archive(
                            server,
                            runtime,
                            tick,
                            &row,
                            stopped,
                            format!("the archive object could not be verified: {error}"),
                        )
                        .await,
                    }
                }
                TransferState::Failed => {
                    fail_archive(
                        server,
                        runtime,
                        tick,
                        &row,
                        stopped,
                        "the archive job failed".to_owned(),
                    )
                    .await
                }
            }
        }
    }
}

/// Records one verified archive, releases the Worker PVC, and reports the
/// outcome.
async fn complete_verified_archive(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    tick: &ComputerTick,
    mut row: WorkspaceArchiveRow,
    stopped: bool,
) -> ComputerTickOutcome {
    let computer = tick.computer;
    let now = now_micros();
    let generation = row.archive_generation;
    let (Some(key), Some(sha256), Some(bytes)) =
        (row.object_key.clone(), row.sha256.clone(), row.bytes)
    else {
        return fail_archive(
            server,
            runtime,
            tick,
            &row,
            stopped,
            "the archive row has no verified metadata".to_owned(),
        )
        .await;
    };
    match server
        .store
        .complete_workspace_archive(
            computer,
            generation,
            key.clone(),
            sha256.clone(),
            bytes,
            now,
        )
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            refresh_row(server, runtime, computer).await;
            return outcome(
                computer,
                WorkerPhase::Asleep,
                tick.provisioned,
                false,
                stopped,
                tick.last_work_active,
                None,
            );
        }
        Err(error) => {
            return outcome(
                computer,
                WorkerPhase::Asleep,
                tick.provisioned,
                false,
                stopped,
                tick.last_work_active,
                Some(scrub_error(&error.to_string())),
            );
        }
    }
    row.state = WorkspaceArchiveState::Archived;
    row.object_key = Some(key);
    row.sha256 = Some(sha256);
    row.bytes = Some(bytes);
    row.updated_at = now;
    runtime.set_workspace_archive_row(row.clone());
    crate::metrics::install().workspace_archive_bytes(u64::try_from(bytes).unwrap_or(0));
    {
        let mut memory = runtime.archive_memory();
        let run = memory.runs.entry(computer).or_default();
        run.archive_generation = None;
        run.last_poll = None;
        run.failures = 0;
        run.retry_after = None;
        run.restore_timeout_reported = false;
        run.restore_unsupported = false;
        run.pending_cleanup = false;
        run.cleanup_pending_since = None;
    }
    // Delete only the Supervisor resources: a Wake hold or Run demand that
    // arrived while the archive Job ran must survive so the Computer is
    // restored from the verified object right after the release.
    let released = runtime.delete_supervisor_worker(computer).await;
    if let Err(error) = &released {
        let mut memory = runtime.archive_memory();
        let run = memory.runs.entry(computer).or_default();
        run.pending_cleanup = true;
        if run.cleanup_pending_since.is_none() {
            run.cleanup_pending_since = Some(now_micros());
        }
        tracing::warn!(
            target: "neha::worker",
            event = "worker.archive.release_failed",
            computer_id = %computer,
            error_message = scrub_error(error).as_str(),
            "the archived Workspace was verified but its Worker volume could not be deleted yet"
        );
    }
    outcome(
        computer,
        if demanded(server, runtime, computer) {
            WorkerPhase::Starting
        } else {
            WorkerPhase::Asleep
        },
        if released.is_ok() {
            false
        } else {
            tick.provisioned
        },
        false,
        false,
        tick.last_work_active,
        released.err(),
    )
}

/// Rolls one failed or timed-out archive back to `active` while keeping the
/// PVC, and schedules a later retry.
async fn fail_archive(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    tick: &ComputerTick,
    row: &WorkspaceArchiveRow,
    stopped: bool,
    reason: String,
) -> ComputerTickOutcome {
    let computer = tick.computer;
    let now = now_micros();
    let mut active = row.clone();
    // Only an explicit successful CAS proves the ledger no longer references
    // this generation's object. If the CAS reports false (the commit already
    // moved the row to archived, e.g. after an ambiguous earlier commit error)
    // or fails, the object must be kept: deleting it would strand an archived
    // ledger row with no bytes. The orphan sweep decides from authoritative
    // references in that case.
    let ledger_cleared = match server
        .store
        .fail_workspace_archive(computer, row.archive_generation, now)
        .await
    {
        Ok(true) => {
            active.state = WorkspaceArchiveState::Active;
            active.last_awake_at = now;
            active.unassigned_since = None;
            active.object_key = None;
            active.sha256 = None;
            active.bytes = None;
            active.updated_at = now;
            runtime.set_workspace_archive_row(active.clone());
            true
        }
        Ok(false) => {
            refresh_row(server, runtime, computer).await;
            false
        }
        Err(error) => {
            let message = scrub_error(&error.to_string());
            return outcome(
                computer,
                WorkerPhase::Asleep,
                tick.provisioned,
                false,
                stopped,
                tick.last_work_active,
                Some(message),
            );
        }
    };
    {
        let mut memory = runtime.archive_memory();
        let run = memory.runs.entry(computer).or_default();
        run.archive_generation = None;
        run.last_poll = None;
        run.failures = 0;
        run.retry_after = None;
    }
    let scrubbed = scrub_error(&reason);
    tracing::warn!(
        target: "neha::worker",
        event = "worker.archive.failed",
        computer_id = %computer,
        error_message = scrubbed.as_str(),
        "a Workspace archive failed; the PVC is kept and the next attempt waits for the next idle window"
    );
    // The failed generation's object may exist (an upload that failed HEAD,
    // or a Job that completed after a Space-side timeout). Queue only the
    // persisted nonce key, and only when the ledger CAS above confirmed the
    // row moved back to active; otherwise it may still back an archived row
    // and is left to the authoritative orphan sweep.
    if ledger_cleared && let Some(failed_key) = row.object_key.clone() {
        cleanup_archive_object(runtime, &failed_key);
    }
    outcome(
        computer,
        if demanded(server, runtime, computer) {
            WorkerPhase::Starting
        } else {
            WorkerPhase::Asleep
        },
        tick.provisioned,
        false,
        stopped,
        tick.last_work_active,
        Some(scrubbed),
    )
}

/// Drives one `archived` Computer: a residual PVC is cleaned when a restore
/// starts, and no demand leaves the Computer asleep with no Supervisor call.
async fn archived_tick(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    tick: &ComputerTick,
    row: WorkspaceArchiveRow,
) -> ComputerTickOutcome {
    let computer = tick.computer;
    let demand = demanded(server, runtime, computer);
    if !demand {
        let pending_cleanup = runtime
            .archive_memory()
            .runs
            .get(&computer)
            .is_some_and(|run| run.pending_cleanup);
        if pending_cleanup {
            match runtime.delete_supervisor_worker(computer).await {
                Ok(()) => {
                    let mut memory = runtime.archive_memory();
                    let run = memory.runs.entry(computer).or_default();
                    run.pending_cleanup = false;
                    run.cleanup_pending_since = None;
                    return outcome(
                        computer,
                        WorkerPhase::Asleep,
                        false,
                        false,
                        false,
                        tick.last_work_active,
                        None,
                    );
                }
                Err(error) => {
                    return outcome(
                        computer,
                        WorkerPhase::Asleep,
                        tick.provisioned,
                        false,
                        false,
                        tick.last_work_active,
                        Some(error),
                    );
                }
            }
        }
        return outcome(
            computer,
            WorkerPhase::Asleep,
            false,
            false,
            false,
            tick.last_work_active,
            None,
        );
    }
    if let Some(refusal) = compute_admission(server, runtime, computer).await {
        refuse_compute_start(runtime, computer, refusal);
        return refused_outcome(server, computer, false, false, false, tick.last_work_active);
    }
    let run = runtime
        .archive_memory()
        .runs
        .get(&computer)
        .cloned()
        .unwrap_or_default();
    if retry_blocked(run.retry_after) {
        return outcome(
            computer,
            WorkerPhase::Asleep,
            false,
            false,
            false,
            tick.last_work_active,
            None,
        );
    }
    let now = now_micros();
    match server.store.begin_workspace_restore(computer, now).await {
        Ok(true) => {}
        Ok(false) => {
            refresh_row(server, runtime, computer).await;
            return outcome(
                computer,
                WorkerPhase::Asleep,
                false,
                false,
                false,
                tick.last_work_active,
                None,
            );
        }
        Err(error) => {
            return outcome(
                computer,
                WorkerPhase::Asleep,
                false,
                false,
                false,
                tick.last_work_active,
                Some(scrub_error(&error.to_string())),
            );
        }
    }
    let mut restoring = row;
    restoring.state = WorkspaceArchiveState::Restoring;
    restoring.updated_at = now;
    runtime.set_workspace_archive_row(restoring.clone());
    {
        let mut memory = runtime.archive_memory();
        let run = memory.runs.entry(computer).or_default();
        run.started_at = now;
        run.last_poll = None;
        run.restore_generation = Some(restoring.archive_generation);
        run.restore_timeout_reported = false;
        run.pending_cleanup = false;
        run.cleanup_pending_since = None;
    }
    runtime.clear_start_failure(computer);
    advance_restore(server, runtime, tick, restoring).await
}

/// Advances one `restoring` Workspace: queries the restore Job, verifies its
/// state, cleans a partial PVC, and starts the next generation when needed.
async fn advance_restore(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    tick: &ComputerTick,
    row: WorkspaceArchiveRow,
) -> ComputerTickOutcome {
    let computer = tick.computer;
    let timing = runtime.config.workspace_archive;
    let generation = row.archive_generation;
    let run = {
        let mut memory = runtime.archive_memory();
        let run = memory.runs.entry(computer).or_default();
        if run.restore_generation != Some(generation) {
            run.started_at = if run.started_at == 0 {
                row.updated_at
            } else {
                now_micros()
            };
            run.restore_generation = Some(generation);
            run.last_poll = None;
            run.restore_timeout_reported = false;
        }
        if run.started_at == 0 {
            run.started_at = now_micros();
        }
        run.clone()
    };
    let timed_out = elapsed(run.started_at, timing.restore_timeout);
    let timeout_reported_before = run.restore_timeout_reported;
    let first_timeout = timed_out && !timeout_reported_before;
    let restoring_outcome = |error: Option<String>| {
        outcome(
            computer,
            WorkerPhase::Starting,
            false,
            false,
            false,
            tick.last_work_active,
            error,
        )
    };
    if timed_out && !run.restore_timeout_reported {
        runtime.record_start_failure(
            computer,
            "the Computer's Workspace restore did not finish in time",
        );
        let mut memory = runtime.archive_memory();
        memory
            .runs
            .entry(computer)
            .or_default()
            .restore_timeout_reported = true;
    }
    // The first timeout tick always observes the Job so cleanup can start even
    // when the poll interval has not elapsed; later timeout ticks retry the
    // cleanup on the ordinary poll cadence until the Supervisor releases the
    // delete or the Job reaches a terminal state.
    if !poll_due(&run, timing.poll) && !first_timeout {
        return restoring_outcome(None);
    }
    mark_polled(runtime, computer, Some(generation), true);
    match runtime.workspace_restore_status(computer).await {
        TransferStatusOutcome::Status(status) if status.generation == generation as u64 => {
            match status.state {
                TransferState::Running => {
                    if timed_out {
                        match runtime.delete_supervisor_worker(computer).await {
                            Ok(()) => {
                                abort_restore(
                                    server,
                                    runtime,
                                    tick,
                                    "the Workspace restore did not finish in time".to_owned(),
                                    true,
                                    None,
                                )
                                .await
                            }
                            Err(error) => {
                                tracing::warn!(
                                    target: "neha::worker",
                                    event = "worker.restore.cleanup_deferred",
                                    computer_id = %computer,
                                    error_message = scrub_error(&error).as_str(),
                                    "the restore Job is still active; its cleanup is retried"
                                );
                                restoring_outcome(None)
                            }
                        }
                    } else {
                        restoring_outcome(None)
                    }
                }
                TransferState::Complete => complete_restore(server, runtime, tick, &row).await,
                TransferState::Failed => match runtime.delete_supervisor_worker(computer).await {
                    Ok(()) => {
                        abort_restore(
                            server,
                            runtime,
                            tick,
                            "the Workspace restore job failed".to_owned(),
                            true,
                            None,
                        )
                        .await
                    }
                    Err(error) => restoring_outcome(Some(error)),
                },
                TransferState::None => start_restore(server, runtime, tick, &row).await,
            }
        }
        TransferStatusOutcome::Status(status) if status.generation != 0 => {
            // An unexpected generation is cleaned up and replaced by the
            // next one instead of leaving a half-restored PVC.
            match runtime.delete_supervisor_worker(computer).await {
                Ok(()) => {
                    abort_restore(
                        server,
                        runtime,
                        tick,
                        "the Supervisor reported a different restore generation".to_owned(),
                        true,
                        None,
                    )
                    .await
                }
                Err(error) => restoring_outcome(Some(error)),
            }
        }
        TransferStatusOutcome::Status(_) | TransferStatusOutcome::Missing => {
            if timed_out {
                abort_restore(
                    server,
                    runtime,
                    tick,
                    "the Workspace restore did not finish in time".to_owned(),
                    false,
                    None,
                )
                .await
            } else {
                start_restore(server, runtime, tick, &row).await
            }
        }
        TransferStatusOutcome::Unavailable(message) | TransferStatusOutcome::Invalid(message) => {
            restoring_outcome(Some(message))
        }
    }
}

/// Starts one restore generation: deletes any residual PVC, signs one S3
/// `GET`, and posts the independent Supervisor restore request.
async fn start_restore(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    tick: &ComputerTick,
    row: &WorkspaceArchiveRow,
) -> ComputerTickOutcome {
    let computer = tick.computer;
    let restoring_outcome = |error: Option<String>| {
        outcome(
            computer,
            WorkerPhase::Starting,
            false,
            false,
            false,
            tick.last_work_active,
            error,
        )
    };
    let (Some(object_key), Some(sha256)) = (row.object_key.clone(), row.sha256.clone()) else {
        return abort_restore(
            server,
            runtime,
            tick,
            "the Computer's archive record is incomplete".to_owned(),
            false,
            Some(runtime.config.workspace_archive.restore_unsupported_retry),
        )
        .await;
    };
    // A residual old PVC (an archive release that crashed before the delete
    // finished) must never be trusted or block the fresh restore with a 409.
    if let Err(error) = runtime.delete_supervisor_worker(computer).await {
        return restoring_outcome(Some(error));
    }
    let token = match token_for(server, computer).await {
        Ok(token) => token,
        Err(error) => return restoring_outcome(Some(error)),
    };
    let signed = match server
        .blobs
        .presign_workspace_archive_read(&object_key, WORKSPACE_ARCHIVE_PRESIGN_TTL)
        .await
    {
        Ok(signed) => signed,
        Err(error) => {
            return restoring_outcome(Some(format!(
                "the archive download could not be signed: {error}"
            )));
        }
    };
    let generation = row.archive_generation;
    let result = runtime
        .workspace_restore_start(
            computer,
            RestoreStart {
                generation,
                workspace: &tick.workspace,
                token: &token,
                download_url: &signed.uri,
                download_headers: &signed.headers,
                sha256: &sha256,
            },
        )
        .await;
    match result {
        TransferPostOutcome::Accepted => {
            mark_polled(runtime, computer, Some(generation), true);
            restoring_outcome(None)
        }
        TransferPostOutcome::Missing => {
            // Independent endpoint means an older Supervisor answers 404. The
            // Computer stays archived and no empty PVC is ever created.
            tracing::warn!(
                target: "neha::worker",
                event = "worker.restore.unsupported",
                computer_id = %computer,
                "the Supervisor does not implement the restore endpoint; the Workspace stays archived"
            );
            let message = "the Supervisor does not support restoring this Workspace".to_owned();
            abort_restore(
                server,
                runtime,
                tick,
                message,
                false,
                Some(runtime.config.workspace_archive.restore_unsupported_retry),
            )
            .await
        }
        TransferPostOutcome::Conflict(message) => {
            // A restore Job or PVC still occupies the Worker; clean it so the
            // next generation starts from a clean slate.
            let _ = runtime.delete_supervisor_worker(computer).await;
            abort_restore(server, runtime, tick, message, true, None).await
        }
        TransferPostOutcome::Rejected(message) => {
            abort_restore(
                server,
                runtime,
                tick,
                message,
                true,
                Some(runtime.config.workspace_archive.restore_retry),
            )
            .await
        }
        TransferPostOutcome::Unavailable(message) => restoring_outcome(Some(message)),
    }
}

/// Completes one restore: records `active`, clears the archived metadata, and
/// lets the normal lifecycle create and start the Worker.
async fn complete_restore(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    tick: &ComputerTick,
    row: &WorkspaceArchiveRow,
) -> ComputerTickOutcome {
    let computer = tick.computer;
    let now = now_micros();
    let restored_archive_key = row.object_key.clone();
    match server.store.complete_workspace_restore(computer, now).await {
        Ok(true) => {}
        Ok(false) => {
            refresh_row(server, runtime, computer).await;
            return outcome(
                computer,
                WorkerPhase::Asleep,
                false,
                false,
                false,
                tick.last_work_active,
                None,
            );
        }
        Err(error) => {
            return outcome(
                computer,
                WorkerPhase::Starting,
                false,
                false,
                false,
                tick.last_work_active,
                Some(scrub_error(&error.to_string())),
            );
        }
    }
    let mut active = row.clone();
    active.state = WorkspaceArchiveState::Active;
    active.last_awake_at = now;
    active.unassigned_since = None;
    active.object_key = None;
    active.sha256 = None;
    active.bytes = None;
    active.updated_at = now;
    runtime.set_workspace_archive_row(active);
    {
        let mut memory = runtime.archive_memory();
        let run = memory.runs.entry(computer).or_default();
        run.failures = 0;
        run.retry_after = None;
        run.restore_generation = None;
        run.started_at = 0;
        run.last_poll = None;
        run.restore_timeout_reported = false;
        run.restore_unsupported = false;
        run.pending_cleanup = false;
        run.cleanup_pending_since = None;
    }
    runtime.clear_wake_failures(computer);
    // The Workspace is live in its PVC again; the archive object is obsolete.
    // Delete it best effort so a failed S3 delete never blocks the restore;
    // the retry queue and hourly orphan sweep clean it later.
    if let Some(key) = restored_archive_key {
        cleanup_archive_object(runtime, &key);
    }
    outcome(
        computer,
        if demanded(server, runtime, computer) {
            WorkerPhase::Starting
        } else {
            WorkerPhase::Asleep
        },
        false,
        false,
        false,
        tick.last_work_active,
        None,
    )
}

/// Rolls a failed restore back to `archived` (with the archive metadata
/// intact), advances the restore generation, and schedules the next attempt.
async fn abort_restore(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    tick: &ComputerTick,
    reason: String,
    bump_generation: bool,
    force_backoff: Option<Duration>,
) -> ComputerTickOutcome {
    let computer = tick.computer;
    let now = now_micros();
    let timing = runtime.config.workspace_archive;
    let archived = match server
        .store
        .fail_workspace_restore(computer, bump_generation, now)
        .await
    {
        Ok(Some(updated)) => updated,
        Ok(None) => {
            // The row was deleted or left `restoring` concurrently (for
            // example an archived reset removed it). Never resurrect or
            // overwrite it; reload the mirror and forget the stale attempt
            // without charging a retry failure.
            refresh_row(server, runtime, computer).await;
            let mut memory = runtime.archive_memory();
            if let Some(run) = memory.runs.get_mut(&computer) {
                run.restore_generation = None;
                run.last_poll = None;
                run.restore_timeout_reported = false;
            }
            drop(memory);
            return outcome(
                computer,
                WorkerPhase::Asleep,
                false,
                false,
                false,
                tick.last_work_active,
                None,
            );
        }
        Err(error) => {
            return outcome(
                computer,
                WorkerPhase::Starting,
                false,
                false,
                false,
                tick.last_work_active,
                Some(scrub_error(&error.to_string())),
            );
        }
    };
    runtime.set_workspace_archive_row(archived);
    let scrubbed = scrub_error(&reason);
    let mut memory = runtime.archive_memory();
    let run = memory.runs.entry(computer).or_default();
    run.restore_generation = None;
    run.last_poll = None;
    run.restore_timeout_reported = false;
    run.failures = run.failures.saturating_add(1);
    let exhausted = run.failures >= timing.restore_max_attempts.max(1);
    if let Some(delay) = force_backoff {
        run.failures = 0;
        run.retry_after = Some(retry_at(delay));
    } else if exhausted {
        run.failures = 0;
        run.retry_after = Some(retry_at(timing.restore_retry));
    } else {
        run.retry_after = None;
    }
    let retry = run.retry_after;
    drop(memory);
    if retry.is_some() || force_backoff.is_some() {
        runtime.record_start_failure(computer, &scrubbed);
    }
    tracing::warn!(
        target: "neha::worker",
        event = "worker.restore.failed",
        computer_id = %computer,
        error_message = scrubbed.as_str(),
        "a Workspace restore failed; the Computer stays archived and retries later"
    );
    outcome(
        computer,
        if retry.is_none() && demanded(server, runtime, computer) {
            WorkerPhase::Starting
        } else {
            WorkerPhase::Asleep
        },
        false,
        false,
        false,
        tick.last_work_active,
        Some(scrubbed),
    )
}

/// Cleans archive ledger rows whose Computer no longer exists in the working
/// state (for example a crash after the delete event was appended but before
/// its ledger row was removed). Such a row can never be restored or reset, so
/// its nonce object is queued as an orphan and the row is deleted.
///
/// Runs from the manager's startup task and the hourly sweep, under the live
/// owner check. Archiving/restoring rows additionally attempt one idempotent
/// Supervisor delete so their Job/PVC is not left behind.
pub(crate) async fn cleanup_deleted_computer_archives(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
) {
    if server.is_closed() || !server.is_live_owner() {
        return;
    }
    let computers: HashSet<Id> = match server.state.read() {
        Ok(state) => state.computers.keys().copied().collect(),
        Err(_) => return,
    };
    let rows = match server.store.computer_workspace_archives().await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                target: "neha::worker",
                event = "worker.archive.deleted_cleanup_ledger_failed",
                error_message = scrub_error(&error.to_string()).as_str(),
                "the Workspace archive ledger could not be read for deleted Computers"
            );
            return;
        }
    };
    for row in rows {
        if computers.contains(&row.computer_id) {
            continue;
        }
        if server.is_closed() || !server.is_live_owner() {
            return;
        }
        if matches!(
            row.state,
            WorkspaceArchiveState::Archiving | WorkspaceArchiveState::Restoring
        ) {
            let _ = runtime.delete_supervisor_worker(row.computer_id).await;
            if server.is_closed() || !server.is_live_owner() {
                return;
            }
        }
        match server
            .store
            .delete_computer_workspace_archive(row.computer_id)
            .await
        {
            Ok(()) => {
                if let Some(key) = row.object_key {
                    runtime.queue_orphan_object(&key);
                }
                runtime.forget_workspace_archive(row.computer_id);
                tracing::info!(
                    target: "neha::worker",
                    event = "worker.archive.deleted_row_cleaned",
                    computer_id = %row.computer_id,
                    "removed an archive ledger row whose Computer no longer exists"
                );
            }
            Err(error) => tracing::warn!(
                target: "neha::worker",
                event = "worker.archive.deleted_cleanup_failed",
                computer_id = %row.computer_id,
                error_message = scrub_error(&error.to_string()).as_str(),
                "an archive ledger row for a deleted Computer could not be removed"
            ),
        }
    }
}

/// Clears residual Supervisor volumes left by an archive release interrupted
/// before its DELETE on a restart, once and bounded.
///
/// Only archived rows are touched, each under its Computer's lifecycle lock
/// and re-read from the durable ledger; a demand restore or reset that raced
/// this cleanup has already changed the row and takes over. A failure is
/// recorded and leaves the in-process `pending_cleanup` flag for the manager's
/// existing retry, without blocking startup.
pub(crate) async fn cleanup_archived_on_startup(server: &SpaceServer, runtime: &WorkerRuntime) {
    if server.is_closed() || !server.is_live_owner() {
        return;
    }
    let computers: Vec<Id> = runtime
        .archive_memory()
        .rows
        .values()
        .filter(|row| row.state == WorkspaceArchiveState::Archived)
        .map(|row| row.computer_id)
        .collect();
    for computer in computers {
        if server.is_closed() || !server.is_live_owner() {
            return;
        }
        let _lifecycle = runtime.lock_lifecycle(computer).await;
        let row = match server.store.computer_workspace_archive(computer).await {
            Ok(Some(row)) => row,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(
                    target: "neha::worker",
                    event = "worker.archive.startup_cleanup_failed",
                    computer_id = %computer,
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "an archived Computer's row could not be read for startup cleanup"
                );
                continue;
            }
        };
        if row.state != WorkspaceArchiveState::Archived {
            continue;
        }
        match runtime.delete_supervisor_worker(computer).await {
            Ok(()) => tracing::debug!(
                target: "neha::worker",
                event = "worker.archive.startup_cleanup",
                computer_id = %computer,
                "cleared any residual Worker volume for an archived Computer"
            ),
            Err(error) => {
                tracing::warn!(
                    target: "neha::worker",
                    event = "worker.archive.startup_cleanup_failed",
                    computer_id = %computer,
                    error_message = scrub_error(&error).as_str(),
                    "a residual Worker volume for an archived Computer could not be cleared yet"
                );
                let mut memory = runtime.archive_memory();
                let run = memory.runs.entry(computer).or_default();
                run.pending_cleanup = true;
                if run.cleanup_pending_since.is_none() {
                    run.cleanup_pending_since = Some(now_micros());
                }
            }
        }
    }
}

/// Deletes Workspace archive objects that no durable ledger row references.
///
/// Called at a low frequency by the manager (and by tests directly). It lists
/// only this Space's `workspaces/` prefix, keeps every key referenced by an
/// `archived` row's metadata and every current/in-flight `archiving` or
/// `restoring` generation, and deletes at most [`ORPHAN_SWEEP_MAX`] keys per
/// pass. A listing or deletion failure is logged and does not disturb the
/// manager loop.
pub(crate) async fn sweep_orphans(server: &SpaceServer, runtime: &WorkerRuntime) {
    if server.is_closed() || !server.is_live_owner() {
        return;
    }
    if !matches!(server.store.workspace_archives_ready().await, Ok(true)) {
        return;
    }
    cleanup_deleted_computer_archives(server, runtime).await;
    if server.is_closed() || !server.is_live_owner() {
        return;
    }
    let policy = server.store.workspace_archive_policy();
    // References come from the durable ledger under the live owner check:
    // a stale mirror from an old owner must never delete the new owner's
    // in-flight or archived object. The waterline is the instant this ledger
    // snapshot starts: every object created after it (a new owner's archive)
    // is skipped for at least the clock margin.
    let snapshot_started_at = now_micros();
    let rows = match server.store.computer_workspace_archives().await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                target: "neha::worker",
                event = "worker.archive.sweep_ledger_failed",
                error_message = scrub_error(&error.to_string()).as_str(),
                "the Workspace archive ledger could not be read for orphan cleanup"
            );
            return;
        }
    };
    let orphan_queue_empty = runtime.archive_memory().orphan_objects.is_empty();
    if !policy.is_active() && rows.is_empty() && orphan_queue_empty {
        return;
    }
    let referenced = archive_referenced_keys(&rows);
    let listed = match server.blobs.list_workspace_archive_objects().await {
        Ok(listed) => listed,
        Err(error) => {
            tracing::warn!(
                target: "neha::worker",
                event = "worker.archive.sweep_list_failed",
                error_message = scrub_error(&error.to_string()).as_str(),
                "the Workspace archive prefix could not be listed for orphan cleanup"
            );
            return;
        }
    };
    let mut deleted = 0_usize;
    for object in listed {
        if deleted >= ORPHAN_SWEEP_MAX {
            break;
        }
        if server.is_closed() || !server.is_live_owner() {
            return;
        }
        if referenced.contains(&object.key)
            || worker_archive_key_generation(&object.key).is_none()
            || !sweep_object_is_old_enough(object.last_modified_micros, snapshot_started_at)
        {
            continue;
        }
        let key = object.key;
        match server.blobs.delete_workspace_archive(&key).await {
            Ok(()) => {
                deleted += 1;
                runtime
                    .archive_memory()
                    .orphan_objects
                    .retain(|entry| entry.key != key);
            }
            Err(error) => tracing::warn!(
                target: "neha::worker",
                event = "worker.archive.sweep_delete_failed",
                error_message = scrub_error(&error.to_string()).as_str(),
                "an unreferenced Workspace archive object could not be deleted"
            ),
        }
    }
}
