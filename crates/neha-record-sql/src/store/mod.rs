//! SQL implementations of the Record backend contracts.
//!
//! The backend-neutral traits, DTOs, and rules stay in `neha-record`; the
//! SQLite/PostgreSQL implementations, the concrete [`Store`] handle, and their
//! SQL helpers live here.

pub use neha_record::store::{
    AppendPlanner, AppendRequest, AppendResult, ApprovalRouting, CommandRecord, CommitReactor,
    Confirmation, ContinuationWrite, DigestWatermark, EventPage, EventPublisher, FileSearchMatch,
    InboundClaim, MAX_REASONING_BYTES, MAX_REASONING_PREVIEW_CHARS, MemberQuotaWrite,
    PageLibraryRows, PageRouting, PlannedAppend, ProjectedStore, Projection, QuotaPolicyWrite,
    RawEvent, RawEventPage, ReadBackend, ReasoningRow, ReasoningSummary, ReasoningWrite,
    RecordBackend, Routing, RoutingIds, RunMetadataWrite, RunRouting, SecretWrite, StoreError,
    StoreReader, StoredChannelConnection, StoredChannelDeliveredCard, StoredChannelMissedNotice,
    StoredPushSubscription, StoredReasoning, StoredRunMetadata, StoredSecret, StoredVaultValue,
    TaskRouting, ThreadSnapshot, VaultRequestRouting, VaultValueWrite, WakeupBaseProvider,
    WakeupContext, projected, thinking_level_from_text, thinking_level_to_text,
};

pub mod append;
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
#[cfg(test)]
mod projected_tests;
pub mod projection_metadata;
#[cfg(test)]
mod projection_recovery;
pub mod read;
pub mod reads;
pub mod rows;
mod shared;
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

/// Radix used to split non-negative 64-bit integers in SQLite `SUM(...)`
/// queries so sums exceeding `i64::MAX` never raise SQLite integer-overflow
/// errors and avoid `TOTAL()`'s `f64` precision loss.
const SQLITE_SUM_RADIX: u128 = 1_000_000_000;

/// Appends a dialect-safe saturating non-negative integer `SUM` column (or
/// `(hi, lo)` pair on SQLite) to `q`.
pub(crate) fn push_saturating_sum<'a>(
    q: &mut crate::db::Sql<'a>,
    dialect: crate::db::Dialect,
    expr: &'static str,
    pg_alias: &'static str,
    hi_alias: &'static str,
    lo_alias: &'static str,
) {
    match dialect {
        crate::db::Dialect::Sqlite => {
            let _ = pg_alias;
            q.push(", COALESCE(SUM((")
                .push(expr)
                .push(") / 1000000000), 0) AS ")
                .push(hi_alias)
                .push(", COALESCE(SUM((")
                .push(expr)
                .push(") % 1000000000), 0) AS ")
                .push(lo_alias);
        }
        #[cfg(feature = "postgres")]
        crate::db::Dialect::Postgres => {
            let _ = (hi_alias, lo_alias);
            q.push(", CAST(COALESCE(SUM(")
                .push(expr)
                .push("), 0) AS TEXT) AS ")
                .push(pg_alias);
        }
    }
}

/// Decodes a sum column written by [`push_saturating_sum`] into a saturating `u64`.
pub(crate) fn read_saturating_sum(
    row: &crate::db::DbRow,
    dialect: crate::db::Dialect,
    pg_alias: &str,
    hi_alias: &str,
    lo_alias: &str,
) -> Result<u64, SqlError> {
    match dialect {
        crate::db::Dialect::Sqlite => {
            let _ = pg_alias;
            let hi = row.get_i64(hi_alias)?;
            let lo = row.get_i64(lo_alias)?;
            if hi < 0 || lo < 0 {
                return Err(SqlError::Corrupt(format!(
                    "negative split sum in sqlite aggregation ({hi_alias}={hi}, {lo_alias}={lo})"
                )));
            }
            let total = (hi as u128)
                .saturating_mul(SQLITE_SUM_RADIX)
                .saturating_add(lo as u128);
            Ok(u64::try_from(total).unwrap_or(u64::MAX))
        }
        #[cfg(feature = "postgres")]
        crate::db::Dialect::Postgres => {
            let _ = (hi_alias, lo_alias);
            let text = row.get_str(pg_alias)?;
            let trimmed = text.trim();
            if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
                return Err(SqlError::Corrupt(format!(
                    "invalid numeric sum in postgres aggregation ({pg_alias}={trimmed})"
                )));
            }
            Ok(trimmed.parse::<u64>().unwrap_or(u64::MAX))
        }
    }
}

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
