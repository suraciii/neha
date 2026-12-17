//! SQL implementations of the Record backend contracts.
//!
//! The backend-neutral traits, DTOs, and rules stay in `neha-record`; the
//! SQLite/PostgreSQL implementations, the concrete [`Store`] handle, and their
//! SQL helpers live here.

pub use neha_record::store::{
    AppendPlanner, AppendRequest, AppendResult, ApprovalRouting, CommandRecord, CommitReactor,
    Confirmation, ContinuationWrite, EventPage, EventPublisher, FileSearchMatch, InboundClaim,
    MAX_REASONING_BYTES, MAX_REASONING_PREVIEW_CHARS, MemberQuotaWrite, PageLibraryRows,
    PageRouting, PlannedAppend, ProjectedStore, Projection, QuotaPolicyWrite, RawEvent,
    RawEventPage, ReadBackend, ReasoningRow, ReasoningSummary, ReasoningWrite, RecordBackend,
    Routing, RoutingIds, RunMetadataWrite, RunRouting, SecretWrite, StoreError, StoreReader,
    StoredChannelConnection, StoredPushSubscription, StoredReasoning, StoredRunMetadata,
    StoredSecret, StoredVaultValue, TaskRouting, ThreadSnapshot, VaultValueWrite,
    WakeupBaseProvider, WakeupContext, projected, thinking_level_from_text, thinking_level_to_text,
};

pub mod append;
pub mod append_rules;
pub mod archive;
pub mod auxiliary;
pub mod background;
pub mod billing;
pub mod channel;
#[cfg(test)]
mod contract;
mod handle;
#[cfg(feature = "postgres")]
pub mod postgres;
pub mod preload;
#[cfg(test)]
mod projected_tests;
pub mod projection_metadata;
#[cfg(test)]
mod projection_recovery;
pub mod read;
pub mod reads;
pub mod rows;
pub mod sql_error;
pub mod sqlite;
#[cfg(test)]
mod sqlite_history_test;
#[cfg(test)]
mod tests;

#[cfg(feature = "postgres")]
pub use handle::ProjectedStorePostgresExt;
#[cfg(any(test, feature = "test-support"))]
pub use handle::raw_store;
pub use handle::{Store, StoreDbPath};
pub use sql_error::{SqlError, sql_error};

#[cfg(any(test, feature = "test-support"))]
static FAIL_LEGACY_MARKER: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<std::path::PathBuf>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

/// Returns whether a test asked the next legacy-marker write for `path` to fail.
#[cfg(any(test, feature = "test-support"))]
pub fn legacy_marker_fails_for_test(path: &std::path::Path) -> bool {
    FAIL_LEGACY_MARKER.lock().unwrap().contains(path)
}

/// Makes the next legacy-marker write for `path` fail, once, for a test.
#[cfg(any(test, feature = "test-support"))]
pub fn fail_legacy_import_done_for_test(path: &std::path::Path) {
    FAIL_LEGACY_MARKER
        .lock()
        .unwrap()
        .insert(path.to_path_buf());
}

/// Clears a pending legacy-marker failure for `path`.
#[cfg(any(test, feature = "test-support"))]
pub fn reset_legacy_import_done_for_test(path: &std::path::Path) {
    FAIL_LEGACY_MARKER.lock().unwrap().remove(path);
}

#[cfg(any(test, feature = "test-support"))]
static REFUSE_BACKGROUND_INSERT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Makes the next background-row insert fail once, for a test.
#[cfg(any(test, feature = "test-support"))]
pub fn refuse_next_background_insert_for_test() {
    REFUSE_BACKGROUND_INSERT.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Consumes a pending test refusal for the next background-row insert.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn take_refuse_background_insert_for_test() -> bool {
    REFUSE_BACKGROUND_INSERT.swap(false, std::sync::atomic::Ordering::SeqCst)
}
