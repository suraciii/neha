//! SQL implementations of the Record backend contracts.
//!
//! The backend-neutral traits, DTOs, and rules stay in `neha-record`; the
//! SQLite/PostgreSQL implementations, the concrete [`Store`] handle, and their
//! SQL helpers live here.

pub use neha_record::store::{
    AppendPlanner, AppendRequest, AppendResult, ApprovalRouting, ArchiveStore, ChannelStore,
    CommandRecord, CommitReactor, Confirmation, ContinuationWrite, DeferredWakeClaim,
    DeferredWakeStore, DigestWatermark, EventPage, EventPublisher, FileSearchMatch, InboundClaim,
    MAX_REASONING_BYTES, MAX_REASONING_PREVIEW_CHARS, MemberQuotaWrite, P2pPeer, P2pPeerKind,
    PageLibraryRows, PageRouting, PlannedAppend, ProcessStore, ProjectedStore, Projection,
    QuotaPolicyWrite, RawEvent, RawEventPage, ReadBackend, ReasoningRow, ReasoningSummary,
    ReasoningWrite, RecordBackend, Routing, RoutingIds, RunMetadataWrite, RunRouting, SecretWrite,
    StoreError, StoreReader, StoredChannelConnection, StoredChannelDeliveredCard,
    StoredChannelMissedNotice, StoredPushSubscription, StoredReasoning, StoredRunMetadata,
    StoredVaultValue, TaskRouting, ThreadReadClear, ThreadSnapshot, UsageLedger,
    VaultRequestRouting, VaultValueWrite, WakeupBaseProvider, WakeupContext, projected,
    thinking_level_from_text, thinking_level_to_text,
};

pub(crate) mod append;
pub mod archive;
pub mod auxiliary;
pub mod background;
pub mod billing;
pub mod channel;
#[cfg(test)]
mod contract;
pub mod deferred_wake;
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

pub use auxiliary::backfill_command_actor_ids;
pub use handle::{Store, StoreDbPath};
pub use sql_error::{SqlError, sql_error};
pub use sqlite::{SqliteDurability, SqliteOpenOptions};

/// The wall clock of a record handle that was opened without an injected one.
///
/// Production Spaces pass their own [`neha_record::clock::Clock`] through
/// [`Store::open_projected_with_clock`](Store::open_projected_with_clock);
/// this system clock keeps test fixtures, benchmarks, and offline tools that
/// call the plain open path zero-change.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl neha_record::clock::Clock for SystemClock {
    fn now(&self) -> neha::time::Timestamp {
        neha::time::Timestamp::now()
    }

    fn monotonic_now(&self) -> std::time::Instant {
        std::time::Instant::now()
    }

    fn sleep_until(
        &self,
        at: neha::time::Timestamp,
    ) -> futures_util::future::BoxFuture<'static, ()> {
        let delay = at
            .as_microseconds()
            .saturating_sub(neha::time::Timestamp::now().as_microseconds())
            .max(0);
        Box::pin(tokio::time::sleep(std::time::Duration::from_micros(
            u64::try_from(delay).unwrap_or(0),
        )))
    }

    fn sleep_until_monotonic(
        &self,
        at: std::time::Instant,
    ) -> futures_util::future::BoxFuture<'static, ()> {
        Box::pin(tokio::time::sleep_until(tokio::time::Instant::from_std(at)))
    }

    fn sleep(&self, duration: std::time::Duration) -> futures_util::future::BoxFuture<'static, ()> {
        Box::pin(tokio::time::sleep(duration))
    }
}

/// Verifies one specified Space or every Space registered in `host_spaces` on
/// a PostgreSQL deployment.
///
/// Unconditionally compiled so callers need no PostgreSQL feature gate; a
/// build without the `postgres` feature returns [`SqlError::UnsupportedBackend`].
pub async fn verify_postgres_database(
    url: &str,
    space: Option<neha::id::Id>,
) -> Result<
    Vec<(
        neha::id::Id,
        Result<projection_metadata::SpaceVerifyReport, SqlError>,
    )>,
    SqlError,
> {
    #[cfg(feature = "postgres")]
    {
        postgres::verify_database(url, space).await
    }
    #[cfg(not(feature = "postgres"))]
    {
        let _ = (url, space);
        Err(SqlError::UnsupportedBackend)
    }
}

/// Radix used to store a non-negative 64-bit counter as an `(hi, lo)` pair.
///
/// Every usage summary column is `BIGINT NOT NULL`; two `i64::MAX` values can
/// never be added in SQL, so a counter is kept as `hi = value / radix` and
/// `lo = value % radix` with `0 <= lo < radix`. The schema module owns both
/// split constants.
pub(crate) const USAGE_SPLIT_RADIX: i64 = crate::schema::USAGE_TOTALS_RADIX;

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

/// Splits one non-negative counter into the `(hi, lo)` pair a schema 69 usage
/// summary column stores.
pub(crate) fn split_usage_u64(value: u64) -> (i64, i64) {
    let radix = u64::try_from(USAGE_SPLIT_RADIX).unwrap_or(u64::MAX);
    let hi = i64::try_from(value / radix).unwrap_or(i64::MAX);
    let lo = i64::try_from(value % radix).unwrap_or(0);
    (hi, lo)
}

/// Decodes one stored `(hi, lo)` usage summary counter.
///
/// A negative half, or a `lo` that does not fit the radix, is corruption: the
/// writer only ever stores the split of a non-negative `u64`. The decoded
/// value saturates at `u64::MAX` so a total pushed past the exact range by
/// repeated increments still reads as the documented saturation value.
pub(crate) fn read_split_usage_u64(
    row: &crate::db::DbRow,
    hi_alias: &str,
    lo_alias: &str,
) -> Result<u64, SqlError> {
    let hi_i = row.get_i64(hi_alias)?;
    let lo_i = row.get_i64(lo_alias)?;
    let (Ok(hi), Ok(lo)) = (u64::try_from(hi_i), u64::try_from(lo_i)) else {
        return Err(SqlError::Corrupt(format!(
            "invalid split usage counter ({hi_alias}={hi_i}, {lo_alias}={lo_i})"
        )));
    };
    if lo >= u64::try_from(USAGE_SPLIT_RADIX).unwrap_or(u64::MAX) {
        return Err(SqlError::Corrupt(format!(
            "invalid split usage counter ({hi_alias}={hi_i}, {lo_alias}={lo_i})"
        )));
    }
    let total = u128::from(hi)
        .saturating_mul(u128::try_from(USAGE_SPLIT_RADIX).unwrap_or(u128::MAX))
        .saturating_add(u128::from(lo));
    Ok(u64::try_from(total).unwrap_or(u64::MAX))
}

/// The `(hi, lo)` column names of the six usage counters `bot_usage_totals`
/// stores.
pub(crate) const BOT_USAGE_TOTAL_SPLIT_COLUMNS: [(&str, &str); 6] = [
    ("uncached_input_hi", "uncached_input_lo"),
    ("cache_read_hi", "cache_read_lo"),
    ("cache_write_hi", "cache_write_lo"),
    ("output_hi", "output_lo"),
    ("reasoning_hi", "reasoning_lo"),
    ("web_search_requests_hi", "web_search_requests_lo"),
];

/// Decodes the six usage counters of one `bot_usage_totals` row.
pub(crate) fn read_split_usage_totals(
    row: &crate::db::DbRow,
) -> Result<neha::usage::Usage, SqlError> {
    let mut decoded = [0_u64; 6];
    for (decoded, (hi_alias, lo_alias)) in decoded.iter_mut().zip(BOT_USAGE_TOTAL_SPLIT_COLUMNS) {
        *decoded = read_split_usage_u64(row, hi_alias, lo_alias)?;
    }
    Ok(neha::usage::Usage {
        uncached_input: decoded[0],
        cache_read: decoded[1],
        cache_write: decoded[2],
        output: decoded[3],
        reasoning: decoded[4],
        web_search_requests: decoded[5],
    })
}

/// Appends the `col_hi`/`col_lo` atomic increment assignments of one split
/// counter (`col_hi = ..., col_lo = ...`, with no leading separator).
///
/// The increment comes from `EXCLUDED`, the stored half pairs are prefixed with
/// the target table name (`prefix`), and `hi` saturates at
/// [`crate::schema::USAGE_TOTALS_SAT_HI`] while `lo` resets to zero on the clamp. The maximum
/// intermediate (`~36.9e9`) fits either dialect's `BIGINT`.
pub(crate) fn push_split_increment_columns(
    q: &mut crate::db::Sql<'_>,
    prefix: &'static str,
    column: &'static str,
) {
    let push_sum = |q: &mut crate::db::Sql<'_>| {
        q.push(prefix)
            .push(column)
            .push("_hi + EXCLUDED.")
            .push(column)
            .push("_hi + ((")
            .push(prefix)
            .push(column)
            .push("_lo + EXCLUDED.")
            .push(column)
            .push("_lo) / 1000000000)");
    };
    q.push(column).push("_hi = CASE WHEN ");
    push_sum(q);
    q.push(" > 18446744074 THEN 18446744074 ELSE ");
    push_sum(q);
    q.push(" END, ").push(column).push("_lo = CASE WHEN ");
    push_sum(q);
    q.push(" > 18446744074 THEN 0 ELSE (")
        .push(prefix)
        .push(column)
        .push("_lo + EXCLUDED.")
        .push(column)
        .push("_lo) % 1000000000 END");
}

/// Returns whether schema 79 Workspace archive multipart uploads may be
/// started and recorded right now.
///
/// SQLite migrates synchronously on open, so it always may. PostgreSQL runs a
/// rolling upgrade: a Schema-79 Pod may serve a database whose
/// `min_reader_version` is still 78 until `migrate-schema --contract` advances
/// it, so a multipart archive must wait until every N-1 Pod is gone.
pub(crate) async fn workspace_archive_multipart_writable(
    exec: &mut crate::db::DbExec<'_>,
) -> Result<bool, SqlError> {
    match exec.dialect() {
        crate::db::Dialect::Sqlite => Ok(true),
        crate::db::Dialect::Postgres => {
            let mut q = exec.sql();
            q.push("SELECT min_reader_version FROM neha_schema LIMIT 1");
            Ok(
                exec.fetch_i64(q).await?
                    >= neha::schema::WORKSPACE_ARCHIVE_MULTIPART_SCHEMA_VERSION,
            )
        }
    }
}

/// Returns whether schema 80 Space concurrency-limit writes may be recorded
/// right now.
///
/// SQLite migrates synchronously on open, so it always may — including a
/// Space restored from a schema 79 SQLite archive, whose preserved
/// `meta.min_reader_version` cannot be raised by `migrate-schema` because that
/// command does not exist for SQLite. PostgreSQL runs a rolling upgrade: an
/// older reader treats `SpaceLimitsUpdated` (an Authority event) as
/// `UpgradeRequired`, so writes wait until `neha_schema.min_reader_version`
/// reaches schema 80.
pub(crate) async fn space_limits_writable(
    exec: &mut crate::db::DbExec<'_>,
) -> Result<bool, SqlError> {
    match exec.dialect() {
        crate::db::Dialect::Sqlite => Ok(true),
        crate::db::Dialect::Postgres => {
            let mut q = exec.sql();
            q.push("SELECT min_reader_version FROM neha_schema LIMIT 1");
            Ok(exec.fetch_i64(q).await? >= neha::schema::SPACE_LIMITS_SCHEMA_VERSION)
        }
    }
}

/// Returns whether schema 81 Task status honesty writes may be recorded now.
///
/// SQLite migrates synchronously on open, so it always may. PostgreSQL runs a
/// rolling upgrade: a Schema-81 Pod may serve a database whose
/// `min_reader_version` is still 80 until `migrate-schema --contract` advances
/// it. `TaskStateChanged` rejects unknown fields and `TaskState` is a closed
/// enum, so `source`, `TaskState::InProgress`, and an unbound `Blocked` wait
/// until every N-1 reader is gone.
pub(crate) async fn task_status_honesty_writable(
    exec: &mut crate::db::DbExec<'_>,
) -> Result<bool, SqlError> {
    match exec.dialect() {
        crate::db::Dialect::Sqlite => Ok(true),
        crate::db::Dialect::Postgres => {
            let mut q = exec.sql();
            q.push("SELECT min_reader_version FROM neha_schema LIMIT 1");
            Ok(exec.fetch_i64(q).await? >= neha::schema::TASK_STATUS_HONESTY_SCHEMA_VERSION)
        }
    }
}

/// Returns whether schema 85 paused Task and User Stop writes may be recorded
/// right now.
///
/// SQLite migrates synchronously on open, so it always may. PostgreSQL runs a
/// rolling upgrade: a Schema-85 Pod may serve a database whose
/// `min_reader_version` is still 84 until `migrate-schema --contract` advances
/// it. `RunFinished` carries `#[serde(deny_unknown_fields)]` and `TaskState` is
/// a closed enum, so `RunFinished.stop_cause` and `TaskState::Paused` wait
/// until every N-1 reader is gone.
pub(crate) async fn paused_task_writable(
    exec: &mut crate::db::DbExec<'_>,
) -> Result<bool, SqlError> {
    match exec.dialect() {
        crate::db::Dialect::Sqlite => Ok(true),
        crate::db::Dialect::Postgres => {
            let mut q = exec.sql();
            q.push("SELECT min_reader_version FROM neha_schema LIMIT 1");
            Ok(exec.fetch_i64(q).await? >= neha::schema::PAUSED_TASK_SCHEMA_VERSION)
        }
    }
}

/// Returns whether schema 86 per-member MCP OAuth client overrides may be
/// recorded right now.
///
/// SQLite migrates synchronously on open, so it always may. PostgreSQL runs a
/// rolling upgrade: a schema 85 Pod may serve a database whose
/// `min_reader_version` is still 85 until `migrate-schema --contract` advances
/// it. `McpOAuthClientSet` and `McpOAuthClientCleared` carry
/// `#[serde(deny_unknown_fields)]`, so a `user` field waits until every N-1
/// reader is gone.
pub(crate) async fn mcp_user_oauth_clients_writable(
    exec: &mut crate::db::DbExec<'_>,
) -> Result<bool, SqlError> {
    match exec.dialect() {
        crate::db::Dialect::Sqlite => Ok(true),
        crate::db::Dialect::Postgres => {
            let mut q = exec.sql();
            q.push("SELECT min_reader_version FROM neha_schema LIMIT 1");
            Ok(exec.fetch_i64(q).await? >= neha::schema::MCP_USER_OAUTH_CLIENTS_SCHEMA_VERSION)
        }
    }
}

/// Returns whether schema 82 Local Computer application policy writes may be
/// recorded right now.
///
/// SQLite migrates synchronously on open, so it always may — including a
/// Space restored from an older SQLite archive. PostgreSQL runs a rolling
/// upgrade: an older reader treats `ComputerAppGrantSet`,
/// `ComputerAppGrantRevoked`, and `ComputerAppForegroundPolicySet` (Authority
/// events) as `UpgradeRequired`, so writes wait until
/// `neha_schema.min_reader_version` reaches schema 82.
pub(crate) async fn computer_app_policy_writable(
    exec: &mut crate::db::DbExec<'_>,
) -> Result<bool, SqlError> {
    match exec.dialect() {
        crate::db::Dialect::Sqlite => Ok(true),
        crate::db::Dialect::Postgres => {
            let mut q = exec.sql();
            q.push("SELECT min_reader_version FROM neha_schema LIMIT 1");
            Ok(exec.fetch_i64(q).await? >= neha::schema::COMPUTER_APP_POLICY_SCHEMA_VERSION)
        }
    }
}

/// Returns whether schema 84 Thread archive writes may be recorded now.
///
/// SQLite migrates synchronously on open, so it always may. PostgreSQL runs a
/// rolling upgrade: an N-1 reader treats `ThreadArchived` (an Authority
/// event) as `UpgradeRequired`, so writes wait until
/// `neha_schema.min_reader_version` reaches schema 84.
pub(crate) async fn thread_archive_writable(
    exec: &mut crate::db::DbExec<'_>,
) -> Result<bool, SqlError> {
    match exec.dialect() {
        crate::db::Dialect::Sqlite => Ok(true),
        crate::db::Dialect::Postgres => {
            let mut q = exec.sql();
            q.push("SELECT min_reader_version FROM neha_schema LIMIT 1");
            Ok(exec.fetch_i64(q).await? >= neha::schema::THREAD_ARCHIVE_SCHEMA_VERSION)
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
static REFUSED_BACKGROUND_INSERTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<(neha::id::Id, String)>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

/// Removes a scoped background-insert refusal on drop so a panicking test
/// cannot leave fault injection active.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub struct RefuseBackgroundInsertGuard {
    key: (neha::id::Id, String),
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for RefuseBackgroundInsertGuard {
    fn drop(&mut self) {
        REFUSED_BACKGROUND_INSERTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

/// Makes the next background-row insert for `(computer_id, session_id)` fail
/// once, for a test; dropping the returned guard cleans up even on panic.
#[cfg(any(test, feature = "test-support"))]
pub fn refuse_next_background_insert_for_test(
    computer_id: neha::id::Id,
    session_id: impl Into<String>,
) -> RefuseBackgroundInsertGuard {
    let key = (computer_id, session_id.into());
    REFUSED_BACKGROUND_INSERTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(key.clone());
    RefuseBackgroundInsertGuard { key }
}

/// Consumes a pending test refusal for the given `(computer_id, session_id)`.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn take_refuse_background_insert_for_test(
    computer_id: neha::id::Id,
    session_id: &str,
) -> bool {
    REFUSED_BACKGROUND_INSERTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&(computer_id, session_id.to_owned()))
}

#[cfg(any(test, feature = "test-support"))]
static REFUSED_BACKGROUND_LISTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<neha::id::Id>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

/// Removes a scoped background-list refusal on drop so a panicking test
/// cannot leave fault injection active.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub struct RefuseBackgroundListGuard {
    computer_id: neha::id::Id,
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for RefuseBackgroundListGuard {
    fn drop(&mut self) {
        REFUSED_BACKGROUND_LISTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.computer_id);
    }
}

/// Makes the next background-row listing for `computer_id` fail once, for a
/// test; dropping the returned guard cleans up even on panic.
#[cfg(any(test, feature = "test-support"))]
pub fn refuse_next_background_computer_list_for_test(
    computer_id: neha::id::Id,
) -> RefuseBackgroundListGuard {
    REFUSED_BACKGROUND_LISTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(computer_id);
    RefuseBackgroundListGuard { computer_id }
}

/// Consumes a pending test refusal for the given Computer.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn take_refuse_background_computer_list_for_test(computer_id: neha::id::Id) -> bool {
    REFUSED_BACKGROUND_LISTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&computer_id)
}
