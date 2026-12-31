//! Workspace archive activity bookkeeping shared with Tier 3 command handlers.
//!
//! The archive state machine lives in the manager (`space::workers::archive`);
//! these two writes refresh the durable ledger and the process-local mirror
//! from a Wake, start, or stop without pulling Tier 3 into the Tier 2 seam.

use neha::diagnostics::scrub_error;
use neha::id::Id;
use neha::time::Timestamp;
use neha_record_sql::store::ProjectedStore;
use neha_record_sql::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

use super::WorkerRuntime;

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
    if !store.archives().workspace_archive_policy().is_active() {
        return;
    }
    let now = runtime
        .map_or_else(Timestamp::now, |runtime| runtime.clock().now())
        .as_microseconds();
    if let Err(error) = store.archives().record_workspace_awake(computer, now).await {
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
                        multipart_upload_id: None,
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
    if !store.archives().workspace_archive_policy().is_active() {
        return;
    }
    let now = runtime
        .map_or_else(Timestamp::now, |runtime| runtime.clock().now())
        .as_microseconds();
    match store
        .archives()
        .record_workspace_activity(computer, now)
        .await
    {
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
