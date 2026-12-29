//! Unified SQLite + PostgreSQL projection writes inside the caller's append transaction.

use std::collections::{BTreeMap, BTreeSet};

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::usage::Usage;
use neha_record::projection::projection_markers_retired;
use sqlx::Row as _;
use sqlx::SqliteConnection;
use sqlx::sqlite::{Sqlite, SqliteArguments};

use super::{
    BotTemplateLinkProjectionRow, HOT_STATE_MANIFEST_VERSION, MAX_AUTHORITY_KIND_VERSION,
    ProjectionKey, ProjectionMutation, ProjectionRowData, ProjectionTable, ProjectionValue,
    RunScope,
};
use crate::db::{DbExec, DbVal, Dialect, Sql, batch_chunks};
use crate::store::auxiliary;
use crate::store::sql_error::SqlError as StoreError;
use crate::store::{BOT_USAGE_TOTAL_SPLIT_COLUMNS, push_split_increment_columns, split_usage_u64};

const MAX_BATCH_ROWS: usize = 500;
const SQLITE_MAX_BINDS: usize = 999;
const POSTGRES_MAX_BINDS: usize = 65_535;

/// The six `bot_usage_totals` counters, in the order of the `Usage` fields the
/// delta upsert binds. Each stores its `<name>_hi`/`<name>_lo` pair.
const BOT_USAGE_TOTAL_COUNTERS: [&str; 6] = [
    "uncached_input",
    "cache_read",
    "cache_write",
    "output",
    "reasoning",
    "web_search_requests",
];

fn ensure_scoped(exec: &DbExec<'_>) -> Result<(), StoreError> {
    #[cfg(feature = "postgres")]
    if exec.dialect().is_postgres() && exec.space_id().is_none() {
        return Err(StoreError::Corrupt(
            "PostgreSQL projection writes require a Space-scoped transaction".to_owned(),
        ));
    }
    #[cfg(not(feature = "postgres"))]
    let _ = exec;
    Ok(())
}

/// Writes the legacy projection trust markers while this Space still admits
/// pre-78 readers. Missing or malformed `meta.min_reader_version` keeps the
/// legacy writes enabled; PostgreSQL reads the gate from this Space's scoped
/// `meta` row, not the database-wide rollout gate.
pub async fn write_marker(exec: &mut DbExec<'_>, seq: Seq) -> Result<(), StoreError> {
    ensure_scoped(exec)?;
    let min_reader_version = read_min_reader_version(exec).await?;
    write_marker_with_min_reader(exec, seq, min_reader_version).await
}

/// Same as [`write_marker`], reusing a `meta.min_reader_version` already read
/// inside the caller's transaction.
pub(crate) async fn write_marker_with_min_reader(
    exec: &mut DbExec<'_>,
    seq: Seq,
    min_reader_version: Option<i64>,
) -> Result<(), StoreError> {
    ensure_scoped(exec)?;
    if projection_markers_retired(min_reader_version) {
        return Ok(());
    }
    let seq_text = seq.as_i64().to_string();
    let authority_text = MAX_AUTHORITY_KIND_VERSION.to_string();
    if exec.dialect().is_postgres() {
        #[cfg(feature = "postgres")]
        {
            let Some(space_id) = exec.space_id() else {
                return Err(StoreError::Corrupt(
                    "PostgreSQL projection writes require a Space-scoped transaction".to_owned(),
                ));
            };
            let mut q = exec.sql();
            q.push(
                "INSERT INTO meta (space_id, key, value) \
                 SELECT v.space_id, v.key, v.value FROM (VALUES (",
            )
            .bind(space_id)
            .push("::uuid, 'projection_seq', ")
            .bind(seq_text.as_str())
            .push("::text), (")
            .bind(space_id)
            .push("::uuid, 'hot_state_manifest_version', ")
            .bind(HOT_STATE_MANIFEST_VERSION)
            .push("::text), (")
            .bind(space_id)
            .push("::uuid, 'max_authority_kind_version', ")
            .bind(authority_text.as_str())
            .push(
                "::text)) AS v(space_id, key, value) \
                  ON CONFLICT (space_id, key) DO UPDATE SET value = EXCLUDED.value",
            );
            exec.execute(q).await?;
            return Ok(());
        }
    }
    let mut q = exec.sql();
    q.push("INSERT INTO meta (key, value) VALUES ('projection_seq', ")
        .bind(seq_text.as_str())
        .push("), ('hot_state_manifest_version', ")
        .bind(HOT_STATE_MANIFEST_VERSION)
        .push("), ('max_authority_kind_version', ")
        .bind(authority_text.as_str())
        .push(")")
        .on_conflict(&["key"])
        .push(" DO UPDATE SET value = excluded.value");
    exec.execute(q).await?;
    Ok(())
}

pub(crate) async fn read_min_reader_version(
    exec: &mut DbExec<'_>,
) -> Result<Option<i64>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT value FROM meta WHERE ")
        .where_space()
        .push("key = 'min_reader_version'");
    let Some(value) = exec.fetch_opt_str(q).await? else {
        return Ok(None);
    };
    Ok(value.parse().ok())
}

pub async fn invalidate_marker(exec: &mut DbExec<'_>) -> Result<(), StoreError> {
    ensure_scoped(exec)?;
    let mut q = exec.sql();
    q.push("DELETE FROM meta WHERE ").where_space().push(
        "key IN ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')",
    );
    exec.execute(q).await?;
    Ok(())
}

pub async fn reset_projections(exec: &mut DbExec<'_>) -> Result<(), StoreError> {
    // The invalidation is committed before any rebuild batch. Once this
    // transaction commits, no previous or partially rebuilt cache is trusted.
    invalidate_marker(exec).await?;
    if let Some(conn) = exec.sqlite_conn_mut() {
        sqlx::query("DELETE FROM messages_fts")
            .execute(conn)
            .await?;
    }
    // The persistent wakeup index is left for the rebuild's final transaction,
    // which writes the merged projection and Workspace archive deadline. A
    // reset that cleared it here would lose a pending archive deadline if the
    // rebuild failed before that final write. With archiving disabled the old
    // index is simply replaced by the same projection deadline as before.
    for table in ProjectionTable::ALL {
        let mut q = exec.sql();
        q.push("DELETE FROM ").push(table.name()).where_space_only();
        exec.execute(q).await?;
    }
    Ok(())
}

/// Applies one Bot usage delta to `bot_usage_totals` atomically.
///
/// The increment is a single dialect-identical upsert. Each stored counter is
/// an `(hi, lo)` pair at radix `1_000_000_000`; the `hi` addition carries the
/// `lo` overflow, the combined intermediate stays far below `i64::MAX`, and
/// `hi` saturates at `SAT_HI` (exactly `u64::MAX` decoded) so a total pushed
/// past the exact range keeps reading as the documented saturation value.
/// `since_started_at` keeps the earliest start: a Run whose recorded start
/// moved earlier moves the marker back while a late replay of the same Run
/// leaves it alone.
async fn write_bot_usage_delta(
    exec: &mut DbExec<'_>,
    bot: Id,
    started_at: Timestamp,
    delta: Usage,
) -> Result<(), StoreError> {
    ensure_scoped(exec)?;
    let deltas = [
        delta.uncached_input,
        delta.cache_read,
        delta.cache_write,
        delta.output,
        delta.reasoning,
        delta.web_search_requests,
    ];
    let mut q = exec.sql();
    q.push("INSERT INTO bot_usage_totals (")
        .push_space_col()
        .push("bot_id, since_started_at");
    for column in BOT_USAGE_TOTAL_COUNTERS {
        q.push(", ")
            .push(column)
            .push("_hi, ")
            .push(column)
            .push("_lo");
    }
    q.push(") VALUES (")
        .bind_space_col()
        .bind(bot)
        .push(", ")
        .bind(started_at.as_microseconds());
    for value in deltas {
        let (hi, lo) = split_usage_u64(value);
        q.push(", ").bind(hi).push(", ").bind(lo);
    }
    q.push(")").on_conflict(&["bot_id"]).push(" DO UPDATE SET ");
    let prefix: &'static str = if exec.dialect().is_postgres() {
        "bot_usage_totals."
    } else {
        ""
    };
    for (index, column) in BOT_USAGE_TOTAL_COUNTERS.iter().enumerate() {
        if index > 0 {
            q.push(", ");
        }
        push_split_increment_columns(&mut q, prefix, column);
    }
    q.push(
        ", since_started_at = CASE WHEN bot_usage_totals.since_started_at <= \
         EXCLUDED.since_started_at THEN bot_usage_totals.since_started_at \
         ELSE EXCLUDED.since_started_at END",
    );
    exec.execute(q).await?;
    Ok(())
}

/// The overflow-safe split `SUM` expressions each `bot_usage_totals` `(hi, lo)`
/// pair is rebuilt from.
///
/// Neither dialect may add the raw column values: two `i64::MAX` rows overflow
/// `BIGINT`/SQLite integer arithmetic. Each row is split at the radix first,
/// the halves are summed, and the `lo` carry is folded back into `hi` with the
/// `SAT_HI` clamp in [`push_rebuild_split_sum_columns`]. PostgreSQL sums to
/// `numeric` so the sums themselves never overflow, and SQLite's per-row
/// halves each stay below `i64::MAX`.
const BOT_USAGE_TOTAL_REBUILD_SUMS: [(&str, &str, &str, &str); 6] = [
    (
        "uncached_input_hi",
        "uncached_input_lo",
        "SUM(usage_uncached_input / 1000000000)",
        "SUM(usage_uncached_input % 1000000000)",
    ),
    (
        "cache_read_hi",
        "cache_read_lo",
        "SUM(usage_cache_read / 1000000000)",
        "SUM(usage_cache_read % 1000000000)",
    ),
    (
        "cache_write_hi",
        "cache_write_lo",
        "SUM(usage_cache_write / 1000000000)",
        "SUM(usage_cache_write % 1000000000)",
    ),
    (
        "output_hi",
        "output_lo",
        "SUM(usage_output / 1000000000)",
        "SUM(usage_output % 1000000000)",
    ),
    (
        "reasoning_hi",
        "reasoning_lo",
        "SUM(usage_reasoning / 1000000000)",
        "SUM(usage_reasoning % 1000000000)",
    ),
    (
        "web_search_requests_hi",
        "web_search_requests_lo",
        "SUM(usage_web_search_requests / 1000000000)",
        "SUM(usage_web_search_requests % 1000000000)",
    ),
];

/// The overflow-safe split `SUM` expressions each `bot_usage_cost_totals`
/// `(hi, lo)` pair is rebuilt from. A recorded negative cost counts as zero,
/// matching the read aggregation.
const BOT_USAGE_COST_TOTAL_REBUILD_SUMS: [(&str, &str, &str, &str); 2] = [
    (
        "total_cost_hi",
        "total_cost_lo",
        "SUM((CASE WHEN cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END) / 1000000000)",
        "SUM((CASE WHEN cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END) % 1000000000)",
    ),
    (
        "cache_savings_hi",
        "cache_savings_lo",
        "SUM((CASE WHEN cache_savings_micro_usd > 0 THEN cache_savings_micro_usd ELSE 0 END) / 1000000000)",
        "SUM((CASE WHEN cache_savings_micro_usd > 0 THEN cache_savings_micro_usd ELSE 0 END) % 1000000000)",
    ),
];

/// Appends `<hi>, <lo>` aggregate projections for one `(hi_sum, lo_sum)` pair.
///
/// `lo_sum` carries into `hi` once; a combined `hi` above `SAT_HI` clamps the
/// pair to `(SAT_HI, 0)`, which decodes to `u64::MAX`. PostgreSQL sums to
/// `numeric` (never overflowed by the sum) and assigns the clamped result to
/// the `BIGINT` column; SQLite sums to `INTEGER` and clamps the same way.
fn push_rebuild_split_sum_columns(
    q: &mut Sql<'_>,
    columns: &[(&'static str, &'static str, &'static str, &'static str)],
) {
    // PostgreSQL `SUM` widens to `numeric`, so the carry must be truncated
    // explicitly; SQLite integer division already truncates.
    let postgres = q.dialect().is_postgres();
    let push_carry = |q: &mut Sql<'_>, lo_sum: &'static str| {
        if postgres {
            q.push("trunc((").push(lo_sum).push(") / 1000000000)");
        } else {
            q.push("(").push(lo_sum).push(") / 1000000000");
        }
    };
    for &(hi_alias, lo_alias, hi_sum, lo_sum) in columns {
        q.push(", CAST(CASE WHEN ").push(hi_sum).push(" + ");
        push_carry(q, lo_sum);
        q.push(" > 18446744074 THEN 18446744074 ELSE ")
            .push(hi_sum)
            .push(" + ");
        push_carry(q, lo_sum);
        q.push(" END AS BIGINT) AS ")
            .push(hi_alias)
            .push(", CAST(CASE WHEN ")
            .push(hi_sum)
            .push(" + ");
        push_carry(q, lo_sum);
        q.push(" > 18446744074 THEN 0 ELSE (")
            .push(lo_sum)
            .push(") % 1000000000 END AS BIGINT) AS ")
            .push(lo_alias);
    }
}

/// Deletes every `bot_usage_totals` row of this Space and rebuilds them from
/// the surviving started `runs`.
pub(crate) async fn rebuild_bot_usage_totals(exec: &mut DbExec<'_>) -> Result<(), StoreError> {
    ensure_scoped(exec)?;
    let mut clear = exec.sql();
    clear
        .push("DELETE FROM bot_usage_totals")
        .where_space_only();
    exec.execute(clear).await?;
    let mut q = exec.sql();
    q.push("INSERT INTO bot_usage_totals (")
        .push_space_col()
        .push("bot_id, since_started_at");
    for (hi_alias, lo_alias) in BOT_USAGE_TOTAL_SPLIT_COLUMNS {
        q.push(", ").push(hi_alias).push(", ").push(lo_alias);
    }
    q.push(") SELECT ")
        .bind_space_col()
        .push("bot_id, MIN(started_at)");
    push_rebuild_split_sum_columns(&mut q, &BOT_USAGE_TOTAL_REBUILD_SUMS);
    q.push(" FROM runs WHERE ")
        .where_space()
        .push("started_at IS NOT NULL GROUP BY bot_id");
    exec.execute(q).await?;
    Ok(())
}

/// Deletes every `bot_usage_cost_totals` row of this Space and rebuilds them
/// from the immutable `usage_records` ledger.
pub(crate) async fn rebuild_bot_usage_cost_totals(exec: &mut DbExec<'_>) -> Result<(), StoreError> {
    ensure_scoped(exec)?;
    let mut clear = exec.sql();
    clear
        .push("DELETE FROM bot_usage_cost_totals")
        .where_space_only();
    exec.execute(clear).await?;
    let mut q = exec.sql();
    q.push("INSERT INTO bot_usage_cost_totals (")
        .push_space_col()
        .push("acting_user_id, bot_id");
    for &(hi_alias, lo_alias, _, _) in &BOT_USAGE_COST_TOTAL_REBUILD_SUMS {
        q.push(", ").push(hi_alias).push(", ").push(lo_alias);
    }
    q.push(") SELECT ")
        .bind_space_col()
        .push("acting_user_id, bot_id");
    push_rebuild_split_sum_columns(&mut q, &BOT_USAGE_COST_TOTAL_REBUILD_SUMS);
    q.push(" FROM usage_records WHERE ")
        .where_space()
        .push("bot_id IS NOT NULL GROUP BY acting_user_id, bot_id");
    exec.execute(q).await?;
    Ok(())
}

/// Recomputes the `bot_usage_totals` rows of just `bots` from their surviving
/// started `runs`, removing a Bot's row when no started Run remains.
///
/// A deleted Run or a cascade-harvested chat takes only the totals of the Bots
/// whose Runs it removed; every other Bot's row is left untouched.
async fn recompute_bot_usage_totals(
    exec: &mut DbExec<'_>,
    bots: &BTreeSet<Id>,
) -> Result<(), StoreError> {
    if bots.is_empty() {
        return Ok(());
    }
    let bots: Vec<Id> = bots.iter().copied().collect();
    for chunk in batch_chunks(exec.dialect(), &bots) {
        let ids: Vec<String> = chunk.iter().map(Id::to_string).collect();
        let mut clear = exec.sql();
        clear
            .push("DELETE FROM bot_usage_totals WHERE ")
            .where_space()
            .push("bot_id ")
            .in_strings(&ids);
        exec.execute(clear).await?;
        let mut q = exec.sql();
        q.push("INSERT INTO bot_usage_totals (")
            .push_space_col()
            .push("bot_id, since_started_at");
        for (hi_alias, lo_alias) in BOT_USAGE_TOTAL_SPLIT_COLUMNS {
            q.push(", ").push(hi_alias).push(", ").push(lo_alias);
        }
        q.push(") SELECT ")
            .bind_space_col()
            .push("bot_id, MIN(started_at)");
        push_rebuild_split_sum_columns(&mut q, &BOT_USAGE_TOTAL_REBUILD_SUMS);
        q.push(" FROM runs WHERE ")
            .where_space()
            .push("started_at IS NOT NULL AND bot_id ")
            .in_strings(&ids)
            .push(" GROUP BY bot_id");
        exec.execute(q).await?;
    }
    Ok(())
}

/// Collects the Bots whose totals a scoped Run delete changes, before the Runs
/// disappear.
///
/// A Bot scope also removes its chats' Runs, which belong to other Bots; the
/// deleted Bot itself is recomputed by removing its row. A Chat scope leaves
/// every Bot alive.
async fn collect_run_scope_usage_bots(
    exec: &mut DbExec<'_>,
    scope: &RunScope,
    bots: &mut BTreeSet<Id>,
) -> Result<(), StoreError> {
    // A Bot scope deletes the Bot itself, so its totals row must go too: the
    // recompute below finds no surviving started Run and writes no row.
    if let RunScope::Bot { bot, .. } = scope {
        bots.insert(*bot);
    }
    for chunk in run_scope_chunks(exec.dialect(), scope) {
        let mut q = exec.sql();
        q.push("SELECT DISTINCT bot_id FROM runs WHERE ")
            .where_space();
        push_run_scope_predicate(&mut q, &chunk);
        for row in exec.fetch_all(q).await? {
            let bot = projection_id(&row.get_str("bot_id")?)?;
            bots.insert(bot);
        }
    }
    Ok(())
}

/// Collects the Bots whose totals a real per-Run tombstone changes, before the
/// Run rows disappear.
async fn collect_run_delete_usage_bots(
    exec: &mut DbExec<'_>,
    runs: &BTreeSet<Id>,
    bots: &mut BTreeSet<Id>,
) -> Result<(), StoreError> {
    if runs.is_empty() {
        return Ok(());
    }
    let runs: Vec<Id> = runs.iter().copied().collect();
    for chunk in batch_chunks(exec.dialect(), &runs) {
        let ids: Vec<String> = chunk.iter().map(Id::to_string).collect();
        let mut q = exec.sql();
        q.push("SELECT DISTINCT bot_id FROM runs WHERE ")
            .where_space()
            .push("run_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let bot = projection_id(&row.get_str("bot_id")?)?;
            bots.insert(bot);
        }
    }
    Ok(())
}

/// Library pins a projection batch can make unreadable.
///
/// The write batch itself only states the new projection. The affected Pages,
/// Groups, Boards, and the scopes whose access depended on them are captured
/// before their rows change; after the batch is written, each pin is checked
/// against the post-batch rows and only the ones its User can no longer see
/// are deleted. Ordinary Page saves and unrelated entity writes therefore add
/// one primary-key lookup and no pin scan.
#[derive(Default)]
struct LibraryPinCleanup {
    pages: BTreeSet<Id>,
    groups: BTreeMap<Id, Vec<Id>>,
    boards: BTreeMap<Id, Vec<Id>>,
}

struct PreviousPage {
    access: String,
    owner_id: String,
    chat_id: String,
    bot_id: String,
}

struct PreviousGroup {
    owner_id: String,
    everyone_role: Option<String>,
}

struct PreviousBoard {
    owner_id: String,
    standalone: i64,
    everyone_role: Option<String>,
}

fn projection_id(value: &str) -> Result<Id, StoreError> {
    value
        .parse()
        .map_err(|_| StoreError::Corrupt(format!("projection identifier {value:?} is not an id")))
}

impl LibraryPinCleanup {
    async fn prepare(
        exec: &mut DbExec<'_>,
        mutations: &[ProjectionMutation],
    ) -> Result<Self, StoreError> {
        let mut page_ids = BTreeSet::<String>::new();
        let mut group_ids = BTreeSet::<String>::new();
        let mut board_ids = BTreeSet::<String>::new();
        for mutation in mutations {
            match mutation {
                ProjectionMutation::PageUpsert(row) => {
                    page_ids.insert(row.page_id.clone());
                }
                ProjectionMutation::GroupUpsert(row) => {
                    group_ids.insert(row.group_id.clone());
                }
                ProjectionMutation::GroupMembersDelete { group_id }
                | ProjectionMutation::GroupDelete(group_id) => {
                    group_ids.insert(group_id.to_string());
                }
                ProjectionMutation::BoardUpsert(row) => {
                    board_ids.insert(row.board_id.clone());
                }
                ProjectionMutation::BoardGrantsDelete { board_id }
                | ProjectionMutation::BoardDelete(board_id) => {
                    board_ids.insert(board_id.to_string());
                }
                _ => {}
            }
        }

        let previous_pages = if page_ids.is_empty() {
            BTreeMap::new()
        } else {
            let mut previous = BTreeMap::<String, PreviousPage>::new();
            let ids: Vec<String> = page_ids.into_iter().collect();
            for chunk in batch_chunks(exec.dialect(), &ids) {
                let mut query = exec.sql();
                query
                    .push("SELECT page_id, access, owner_id, chat_id, bot_id FROM pages WHERE ")
                    .where_space()
                    .push("page_id ")
                    .in_strings(chunk);
                for row in exec.fetch_all(query).await? {
                    previous.insert(
                        row.get_str("page_id")?,
                        PreviousPage {
                            access: row.get_str("access")?,
                            owner_id: row.get_str("owner_id")?,
                            chat_id: row.get_str("chat_id")?,
                            bot_id: row.get_str("bot_id")?,
                        },
                    );
                }
            }
            previous
        };
        let mut pages = BTreeSet::new();
        for mutation in mutations {
            if let ProjectionMutation::PageUpsert(row) = mutation
                && let Some(previous) = previous_pages.get(&row.page_id)
                && (previous.access != row.access
                    || previous.owner_id != row.owner_id
                    || previous.chat_id != row.chat_id
                    || previous.bot_id != row.bot_id)
            {
                pages.insert(projection_id(&row.page_id)?);
            }
        }

        let previous_groups = if group_ids.is_empty() {
            BTreeMap::new()
        } else {
            let mut previous = BTreeMap::<String, PreviousGroup>::new();
            let ids: Vec<String> = group_ids.into_iter().collect();
            for chunk in batch_chunks(exec.dialect(), &ids) {
                let mut query = exec.sql();
                query
                    .push("SELECT group_id, owner_id, everyone_role FROM groups WHERE ")
                    .where_space()
                    .push("group_id ")
                    .in_strings(chunk);
                for row in exec.fetch_all(query).await? {
                    previous.insert(
                        row.get_str("group_id")?,
                        PreviousGroup {
                            owner_id: row.get_str("owner_id")?,
                            everyone_role: row.get_opt_str("everyone_role")?,
                        },
                    );
                }
            }
            previous
        };
        let mut touched_groups = BTreeSet::new();
        for mutation in mutations {
            match mutation {
                ProjectionMutation::GroupUpsert(row) => {
                    if let Some(previous) = previous_groups.get(&row.group_id)
                        && (previous.owner_id != row.owner_id
                            || previous.everyone_role != row.everyone_role)
                    {
                        touched_groups.insert(projection_id(&row.group_id)?);
                    }
                }
                ProjectionMutation::GroupMembersDelete { group_id }
                    if previous_groups.contains_key(&group_id.to_string()) =>
                {
                    touched_groups.insert(*group_id);
                }
                ProjectionMutation::GroupDelete(group_id)
                    if previous_groups.contains_key(&group_id.to_string()) =>
                {
                    touched_groups.insert(*group_id);
                }
                _ => {}
            }
        }
        let mut groups = BTreeMap::<Id, Vec<Id>>::new();
        if !touched_groups.is_empty() {
            for group in &touched_groups {
                groups.insert(*group, Vec::new());
            }
            let ids: Vec<String> = touched_groups.iter().map(Id::to_string).collect();
            for chunk in batch_chunks(exec.dialect(), &ids) {
                let mut query = exec.sql();
                query
                    .push("SELECT group_id, member_id FROM group_members WHERE ")
                    .where_space()
                    .push("member_kind = 'bot' AND group_id ")
                    .in_strings(chunk);
                for row in exec.fetch_all(query).await? {
                    let group = projection_id(&row.get_str("group_id")?)?;
                    let bot = projection_id(&row.get_str("member_id")?)?;
                    if let Some(bots) = groups.get_mut(&group) {
                        bots.push(bot);
                    }
                }
            }
        }

        let previous_boards = if board_ids.is_empty() {
            BTreeMap::new()
        } else {
            let mut previous = BTreeMap::<String, PreviousBoard>::new();
            let ids: Vec<String> = board_ids.into_iter().collect();
            for chunk in batch_chunks(exec.dialect(), &ids) {
                let mut query = exec.sql();
                query
                    .push("SELECT board_id, owner_id, standalone, everyone_role FROM boards WHERE ")
                    .where_space()
                    .push("board_id ")
                    .in_strings(chunk);
                for row in exec.fetch_all(query).await? {
                    previous.insert(
                        row.get_str("board_id")?,
                        PreviousBoard {
                            owner_id: row.get_str("owner_id")?,
                            standalone: row.get_int("standalone")?,
                            everyone_role: row.get_opt_str("everyone_role")?,
                        },
                    );
                }
            }
            previous
        };
        let mut touched_boards = BTreeSet::new();
        for mutation in mutations {
            match mutation {
                ProjectionMutation::BoardUpsert(row) => {
                    if let Some(previous) = previous_boards.get(&row.board_id)
                        && (previous.owner_id != row.owner_id
                            || previous.standalone != row.standalone
                            || previous.everyone_role != row.everyone_role)
                    {
                        touched_boards.insert(projection_id(&row.board_id)?);
                    }
                }
                ProjectionMutation::BoardGrantsDelete { board_id }
                    if previous_boards.contains_key(&board_id.to_string()) =>
                {
                    touched_boards.insert(*board_id);
                }
                ProjectionMutation::BoardDelete(board_id)
                    if previous_boards.contains_key(&board_id.to_string()) =>
                {
                    touched_boards.insert(*board_id);
                }
                _ => {}
            }
        }
        let mut boards = BTreeMap::<Id, Vec<Id>>::new();
        if !touched_boards.is_empty() {
            for board in &touched_boards {
                boards.insert(*board, Vec::new());
            }
            let ids: Vec<String> = touched_boards.iter().map(Id::to_string).collect();
            for chunk in batch_chunks(exec.dialect(), &ids) {
                let mut query = exec.sql();
                query
                    .push("SELECT board_id, principal_id FROM board_grants WHERE ")
                    .where_space()
                    .push("principal_kind = 'bot' AND board_id ")
                    .in_strings(chunk);
                for row in exec.fetch_all(query).await? {
                    let board = projection_id(&row.get_str("board_id")?)?;
                    let bot = projection_id(&row.get_str("principal_id")?)?;
                    if let Some(bots) = boards.get_mut(&board) {
                        bots.push(bot);
                    }
                }
            }
        }

        Ok(Self {
            pages,
            groups,
            boards,
        })
    }

    async fn run(self, exec: &mut DbExec<'_>) -> Result<(), StoreError> {
        for page in self.pages {
            auxiliary::prune_invisible_library_pins_for_page(exec, page).await?;
        }
        for (group, bots) in self.groups {
            auxiliary::prune_invisible_library_pins_for_group(exec, group, &bots).await?;
        }
        for (board, bots) in self.boards {
            auxiliary::prune_invisible_library_pins_for_board(exec, board, &bots).await?;
        }
        Ok(())
    }
}

pub async fn write_projections(
    exec: &mut DbExec<'_>,
    mutations: &[ProjectionMutation],
) -> Result<(), StoreError> {
    ensure_scoped(exec)?;
    let library_pin_cleanup = LibraryPinCleanup::prepare(exec, mutations).await?;
    // FTS rows must be removed by the mirrored message rowid before the base
    // row disappears. UNINDEXED message_id is not an FTS deletion key.
    if let Some(conn) = exec.sqlite_conn_mut() {
        for mutation in mutations {
            if let ProjectionMutation::MessageDelete(id) = mutation {
                delete_fts(conn, &id.to_string()).await?;
            }
        }
    }
    // A scoped Run delete refreshes each Thread it emptied once. The rows it
    // names must be read before the delete below removes them.
    let mut thread_refreshes = BTreeSet::new();
    let mut usage_totals_bots = BTreeSet::new();
    let mut tombstoned_runs = BTreeSet::new();
    for mutation in mutations {
        match mutation {
            ProjectionMutation::RunScopeDelete { scope } => {
                collect_run_scope_threads(exec, scope, &mut thread_refreshes).await?;
                collect_run_scope_usage_bots(exec, scope, &mut usage_totals_bots).await?;
            }
            ProjectionMutation::RunDelete { run_id, .. } => {
                tombstoned_runs.insert(*run_id);
            }
            _ => {}
        }
    }
    collect_run_delete_usage_bots(exec, &tombstoned_runs, &mut usage_totals_bots).await?;
    // One pass buckets every mutation by phase and table. Deletes run child-
    // first in catalog order; upserts follow in catalog order, each keeping
    // the batch's mutation order inside its table.
    let mut deletes = BTreeMap::<ProjectionTable, Vec<&ProjectionMutation>>::new();
    let mut upserts = BTreeMap::<ProjectionTable, Vec<ProjectionRowData<'_>>>::new();
    for mutation in mutations {
        if mutation.is_delete() {
            deletes.entry(mutation.table()).or_default().push(mutation);
        } else if let Some(row) = mutation.row() {
            upserts
                .entry(row.table())
                .or_default()
                .push(ProjectionRowData::new(row));
        }
    }
    for child_first in [true, false] {
        for table in ProjectionTable::ALL {
            if table.child_first() != child_first {
                continue;
            }
            if let Some(bucket) = deletes.get(&table) {
                for mutation in bucket {
                    delete_one(exec, mutation).await?;
                }
            }
        }
    }

    for table in ProjectionTable::ALL {
        let Some(rows) = upserts.get(&table) else {
            continue;
        };
        if table == ProjectionTable::Messages
            && let Some(conn) = exec.sqlite_conn_mut()
        {
            // RETURNING gives the exact FTS rowid mapping; multi-row
            // RETURNING order is not a portable contract.
            for data in rows {
                upsert_sqlite_message(conn, data).await?;
            }
            continue;
        }
        let limit = chunk_row_limit(exec.dialect(), table, chunk_width(rows.first()));
        for chunk in rows.chunks(limit) {
            upsert_rows(exec, chunk).await?;
        }
    }
    for mutation in mutations {
        match mutation {
            ProjectionMutation::BotWorkspaceDirReservationUpsert {
                computer,
                folder,
                owner,
                preserve_existing,
            } => {
                write_workspace_dir_reservation(
                    exec,
                    *computer,
                    folder,
                    *owner,
                    *preserve_existing,
                )
                .await?;
            }
            ProjectionMutation::BotWorkspaceDirComputerDelete { computer } => {
                let mut q = exec.sql();
                q.push("DELETE FROM bot_workspace_dir_reservations WHERE ")
                    .where_space()
                    .push("computer_id = ")
                    .bind(*computer);
                exec.execute(q).await?;
            }
            ProjectionMutation::ResolveRunThread {
                run_id,
                chat_id,
                message_id,
                refresh_status,
            } => {
                let mut current_q = exec.sql();
                current_q
                    .push("SELECT thread_id FROM runs WHERE ")
                    .where_space()
                    .push("run_id = ")
                    .bind(*run_id);
                let current = fetch_nullable_str(exec, current_q).await?;
                let had_current = current.is_some();
                let thread = match current {
                    Some(thread) => Some(thread),
                    None => {
                        let mut msg_q = exec.sql();
                        msg_q
                            .push("SELECT thread_id FROM messages WHERE ")
                            .where_space()
                            .push("message_id = ")
                            .bind(*message_id)
                            .push(" AND chat_id = ")
                            .bind(*chat_id)
                            .push(" AND seq <= (SELECT seq FROM runs WHERE ")
                            .where_space()
                            .push("run_id = ")
                            .bind(*run_id)
                            .push(") ORDER BY seq DESC LIMIT 1");
                        fetch_nullable_str(exec, msg_q).await?
                    }
                };
                if let Some(thread) = thread {
                    if !had_current {
                        let mut update = exec.sql();
                        update
                            .push("UPDATE runs SET thread_id = ")
                            .bind(thread.as_str())
                            .push(" WHERE ")
                            .where_space()
                            .push("run_id = ")
                            .bind(*run_id);
                        exec.execute(update).await?;
                    }
                    if *refresh_status && let Ok(thread) = thread.parse() {
                        thread_refreshes.insert((*chat_id, thread));
                    }
                }
            }
            ProjectionMutation::RefreshThreadRunStatus { chat_id, thread_id } => {
                thread_refreshes.insert((*chat_id, *thread_id));
            }
            ProjectionMutation::RunClearScreenshotGenerations { run_id } => {
                let mut q = exec.sql();
                q.push("UPDATE run_actions SET screenshot_generation = NULL WHERE ")
                    .where_space()
                    .push("run_id = ")
                    .bind(*run_id)
                    .push(" AND screenshot_generation IS NOT NULL");
                exec.execute(q).await?;
            }
            ProjectionMutation::BotTemplateLinkUpsert {
                row,
                preserve_published_at,
            } => {
                write_bot_template_link(exec, row, *preserve_published_at).await?;
            }
            ProjectionMutation::BotUsageTotalDelta {
                bot,
                started_at,
                delta,
                ..
            } => {
                // A Bot whose Runs this batch deleted is recomputed from the
                // surviving rows below, which already carries every delta of
                // this batch.
                if !usage_totals_bots.contains(bot) {
                    write_bot_usage_delta(exec, *bot, *started_at, *delta).await?;
                }
            }
            ProjectionMutation::BotTemplateLinkRevoke {
                bot,
                revoked_at,
                updated_at,
                seq,
            } => {
                let mut q = exec.sql();
                q.push("UPDATE bot_template_links SET token_hash = NULL, revoked_at = ")
                    .bind(*revoked_at)
                    .push(", updated_at = ")
                    .bind(*updated_at)
                    .push(", seq = ")
                    .bind(seq.as_i64())
                    .push(" WHERE ")
                    .where_space()
                    .push("bot_id = ")
                    .bind(*bot);
                exec.execute(q).await?;
            }
            _ => {}
        }
    }
    // Every Run row and Run delta of this batch is now written, so the Bots a
    // cascade or tombstone touched can be recomputed exactly once from the
    // surviving started Runs.
    recompute_bot_usage_totals(exec, &usage_totals_bots).await?;
    for (chat_id, thread_id) in thread_refreshes {
        refresh_thread_status(exec, chat_id, thread_id).await?;
    }
    let pg_sanitize = exec.dialect().is_postgres();
    for mutation in mutations {
        if let ProjectionMutation::MessageCompaction {
            chat_id,
            boundary_seq,
            compacted,
            summary,
        } = mutation
        {
            let mut q = exec.sql();
            q.push("UPDATE messages SET compacted = ")
                .bind_flag(*compacted)
                .push(", compacted_summary = ")
                .bind(pg_text_val(summary.as_deref(), pg_sanitize))
                .push(" WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(*chat_id)
                .push(" AND seq = ")
                .bind(boundary_seq.as_i64());
            exec.execute(q).await?;
        }
    }
    library_pin_cleanup.run(exec).await?;
    Ok(())
}

/// Writes one Bot folder reservation row inside the caller's transaction.
///
/// `preserve_existing` keeps a stored owner or tombstone on conflict
/// (`DO NOTHING`), while an ordinary reservation replaces the owner
/// (`DO UPDATE SET owner_bot_id = EXCLUDED.owner_bot_id`). The folder name is
/// normalized with full Unicode lowercase defensively; reducers already
/// normalize it for the primary key.
async fn write_workspace_dir_reservation(
    exec: &mut DbExec<'_>,
    computer: Id,
    folder: &str,
    owner: Option<Id>,
    preserve_existing: bool,
) -> Result<(), StoreError> {
    let folder = crate::schema::normalize_bot_workspace_folder(folder);
    let mut q = exec.sql();
    q.push("INSERT INTO bot_workspace_dir_reservations (")
        .push_space_col()
        .push("computer_id, folder_name, owner_bot_id) VALUES (")
        .bind_space_col()
        .bind(computer)
        .push(", ")
        .bind(folder.as_str())
        .push(", ")
        .bind(owner)
        .push(")")
        .on_conflict(&["computer_id", "folder_name"]);
    if preserve_existing {
        q.push(" DO NOTHING");
    } else {
        q.push(" DO UPDATE SET owner_bot_id = EXCLUDED.owner_bot_id");
    }
    exec.execute(q).await?;
    Ok(())
}

fn chunk_width(row: Option<&ProjectionRowData<'_>>) -> usize {
    row.map_or(1, |row| row.values.len().max(1))
}

pub fn chunk_row_limit(dialect: Dialect, table: ProjectionTable, width: usize) -> usize {
    let max_binds = if dialect.is_postgres() {
        POSTGRES_MAX_BINDS
    } else {
        SQLITE_MAX_BINDS
    };
    let row_binds = width.max(1) + usize::from(dialect.is_postgres());
    (max_binds / table.primary_key().len().max(1))
        .min(MAX_BATCH_ROWS)
        .min((max_binds / row_binds).max(1))
}

fn pg_text_val(value: Option<&str>, sanitize_nul: bool) -> DbVal<'_> {
    match value {
        Some(value) if sanitize_nul && value.contains('\0') => {
            DbVal::OwnedText(Some(value.replace('\0', "\u{FFFD}")))
        }
        other => DbVal::Text(other),
    }
}

fn projection_val(value: &ProjectionValue, sanitize_nul: bool) -> DbVal<'_> {
    match value {
        ProjectionValue::Text(value) => pg_text_val(Some(value.as_str()), sanitize_nul),
        ProjectionValue::Integer(value) => DbVal::I64(Some(*value)),
        ProjectionValue::Null => DbVal::Text(None),
        ProjectionValue::NullInteger => DbVal::I64(None),
    }
}

fn bind_sqlite_value<'q>(
    query: sqlx::query::Query<'q, Sqlite, SqliteArguments>,
    value: &'q ProjectionValue,
) -> sqlx::query::Query<'q, Sqlite, SqliteArguments> {
    match value {
        ProjectionValue::Text(value) => query.bind(value.as_str()),
        ProjectionValue::Integer(value) => query.bind(*value),
        ProjectionValue::Null => query.bind(None::<&'q str>),
        ProjectionValue::NullInteger => query.bind(None::<i64>),
    }
}

async fn fetch_nullable_str(
    exec: &mut DbExec<'_>,
    sql: Sql<'_>,
) -> Result<Option<String>, StoreError> {
    Ok(match exec.fetch_optional(sql).await? {
        Some(row) => row.col_opt_str(0)?,
        None => None,
    })
}

/// One statement's bind-budget slice of a [`RunScope`].
enum RunScopeChunk {
    BotOnly(Id),
    BotOrChats { bot: Id, chats: Vec<String> },
    Chats(Vec<String>),
}

/// Splits a [`RunScope`] into statement-sized chunks for the active dialect.
///
/// A Bot scope with no owned Chats yields one `BotOnly` predicate. A Bot or
/// Chat scope with Chats becomes one `= ANY($N)` chunk on PostgreSQL or
/// SQLite-safe `IN (?, ...)` chunks on SQLite; every statement still filters by
/// scope, never by Run.
fn run_scope_chunks(dialect: Dialect, scope: &RunScope) -> Vec<RunScopeChunk> {
    match scope {
        RunScope::Bot { bot, chats } if chats.is_empty() => vec![RunScopeChunk::BotOnly(*bot)],
        RunScope::Bot { bot, chats } => batch_chunks(dialect, chats)
            .map(|chunk| RunScopeChunk::BotOrChats {
                bot: *bot,
                chats: chunk.iter().map(Id::to_string).collect(),
            })
            .collect(),
        RunScope::Chats(chats) => batch_chunks(dialect, chats)
            .map(|chunk| RunScopeChunk::Chats(chunk.iter().map(Id::to_string).collect()))
            .collect(),
    }
}

fn push_run_scope_predicate(sql: &mut Sql<'_>, chunk: &RunScopeChunk) {
    match chunk {
        RunScopeChunk::BotOnly(bot) => {
            sql.push("bot_id = ").bind(*bot);
        }
        RunScopeChunk::BotOrChats { bot, chats } => {
            sql.push("(bot_id = ")
                .bind(*bot)
                .push(" OR chat_id ")
                .in_strings(chats)
                .push(")");
        }
        RunScopeChunk::Chats(chats) => {
            sql.push("chat_id ").in_strings(chats);
        }
    }
}

async fn collect_run_scope_threads(
    exec: &mut DbExec<'_>,
    scope: &RunScope,
    refreshes: &mut BTreeSet<(Id, Id)>,
) -> Result<(), StoreError> {
    for chunk in run_scope_chunks(exec.dialect(), scope) {
        let mut q = exec.sql();
        q.push("SELECT DISTINCT chat_id, thread_id FROM runs WHERE ")
            .where_space();
        push_run_scope_predicate(&mut q, &chunk);
        q.push(" AND thread_id IS NOT NULL AND subagent IS NULL");
        for row in exec.fetch_all(q).await? {
            let chat = row.get_str("chat_id")?;
            let thread = row.get_str("thread_id")?;
            if let (Ok(chat), Ok(thread)) = (chat.parse(), thread.parse()) {
                refreshes.insert((chat, thread));
            }
        }
    }
    Ok(())
}

async fn delete_one(
    exec: &mut DbExec<'_>,
    mutation: &ProjectionMutation,
) -> Result<(), StoreError> {
    match mutation {
        ProjectionMutation::MessageScopeDelete { chat_id } => {
            if let Some(conn) = exec.sqlite_conn_mut() {
                sqlx::query(
                    "DELETE FROM messages_fts WHERE rowid IN \
                     (SELECT rowid FROM messages WHERE chat_id = ?)",
                )
                .bind(chat_id.to_string())
                .execute(conn)
                .await?;
            }
            let mut messages = exec.sql();
            messages
                .push("DELETE FROM messages WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(*chat_id);
            exec.execute(messages).await?;
            let mut activity = exec.sql();
            activity
                .push("DELETE FROM group_bot_activity WHERE ")
                .where_space()
                .push("group_id = ")
                .bind(*chat_id);
            exec.execute(activity).await?;
        }
        ProjectionMutation::GroupThreadsDelete { group_id } => {
            let mut q = exec.sql();
            q.push("DELETE FROM threads WHERE ")
                .where_space()
                .push("group_id = ")
                .bind(*group_id);
            exec.execute(q).await?;
        }
        ProjectionMutation::ApprovalBotDelete { bot_id } => {
            let mut q = exec.sql();
            q.push("DELETE FROM approvals WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(*bot_id);
            exec.execute(q).await?;
        }
        ProjectionMutation::ApprovalScopeDelete { chat_id } => {
            let mut q = exec.sql();
            q.push("DELETE FROM approvals WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(*chat_id);
            exec.execute(q).await?;
        }
        ProjectionMutation::QuestionScopeDelete { chat_id } => {
            let mut q = exec.sql();
            q.push("DELETE FROM questions WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(*chat_id);
            exec.execute(q).await?;
        }
        ProjectionMutation::CompactionBotDelete { bot_id } => {
            let mut q = exec.sql();
            q.push("DELETE FROM compactions WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(*bot_id);
            exec.execute(q).await?;
        }
        ProjectionMutation::CompactionScopeDelete { chat_id } => {
            let mut q = exec.sql();
            q.push("DELETE FROM compactions WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(*chat_id);
            exec.execute(q).await?;
        }
        ProjectionMutation::PageDelete(page) => {
            let mut pins = exec.sql();
            pins.push("DELETE FROM library_pins WHERE ")
                .where_space()
                .push("item_kind = 'page' AND item_id = ")
                .bind(*page);
            exec.execute(pins).await?;
            let mut links = exec.sql();
            links
                .push("DELETE FROM page_public_links WHERE ")
                .where_space()
                .push("page_id = ")
                .bind(*page);
            exec.execute(links).await?;
            let mut versions = exec.sql();
            versions
                .push("DELETE FROM page_versions WHERE ")
                .where_space()
                .push("page_id = ")
                .bind(*page);
            exec.execute(versions).await?;
            let mut pages = exec.sql();
            pages
                .push("DELETE FROM pages WHERE ")
                .where_space()
                .push("page_id = ")
                .bind(*page);
            exec.execute(pages).await?;
        }
        ProjectionMutation::PageBotDelete {
            bot_id,
            keep_page_ids,
        } => {
            let keep: Vec<String> = keep_page_ids.iter().map(Id::to_string).collect();
            // Pin and link rows go first: they find their Pages through the rows
            // the last statement removes.
            let mut pins = exec.sql();
            pins.push("DELETE FROM library_pins WHERE ")
                .where_space()
                .push("item_kind = 'page' AND item_id IN (SELECT page_id FROM pages WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(*bot_id)
                .push(" AND read_only = 0");
            if !keep.is_empty() {
                pins.push(" AND NOT (page_id ").in_strings(&keep).push(")");
            }
            pins.push(")");
            exec.execute(pins).await?;

            let mut links = exec.sql();
            links
                .push("DELETE FROM page_public_links WHERE ")
                .where_space()
                .push("page_id IN (SELECT page_id FROM pages WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(*bot_id)
                .push(" AND read_only = 0");
            if !keep.is_empty() {
                links.push(" AND NOT (page_id ").in_strings(&keep).push(")");
            }
            links.push(")");
            exec.execute(links).await?;

            let mut versions = exec.sql();
            versions
                .push("DELETE FROM page_versions WHERE ")
                .where_space()
                .push("page_id IN (SELECT page_id FROM pages WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(*bot_id)
                .push(" AND read_only = 0");
            if !keep.is_empty() {
                versions
                    .push(" AND NOT (page_id ")
                    .in_strings(&keep)
                    .push(")");
            }
            versions.push(")");
            exec.execute(versions).await?;

            let mut pages = exec.sql();
            pages
                .push("DELETE FROM pages WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(*bot_id)
                .push(" AND read_only = 0");
            if !keep.is_empty() {
                pages.push(" AND NOT (page_id ").in_strings(&keep).push(")");
            }
            exec.execute(pages).await?;
        }
        ProjectionMutation::PagePublicLinkRevoke { page, token_hash } => {
            // A revoke names the token it retires, so a late revoke of a
            // replaced token leaves the Page's current link alone.
            let mut q = exec.sql();
            q.push("DELETE FROM page_public_links WHERE ")
                .where_space()
                .push("page_id = ")
                .bind(*page)
                .push(" AND token_hash = ")
                .bind(token_hash.as_str());
            exec.execute(q).await?;
        }
        ProjectionMutation::TaskScopeDelete { group_id } => {
            let mut q = exec.sql();
            q.push("DELETE FROM tasks WHERE ")
                .where_space()
                .push("group_id = ")
                .bind(*group_id);
            exec.execute(q).await?;
        }
        ProjectionMutation::MemoryBotDelete { bot_id } => {
            for table in ["memories", "memory_tombstones"] {
                let mut q = exec.sql();
                q.push("DELETE FROM ")
                    .push(table)
                    .push(" WHERE ")
                    .where_space()
                    .push("bot_id = ")
                    .bind(*bot_id);
                exec.execute(q).await?;
            }
        }
        ProjectionMutation::VaultRequestBotDelete { bot_id } => {
            let mut q = exec.sql();
            q.push("DELETE FROM vault_requests WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(*bot_id);
            exec.execute(q).await?;
        }
        ProjectionMutation::VaultRequestScopeDelete { chat_id } => {
            let mut q = exec.sql();
            q.push("DELETE FROM vault_requests WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(*chat_id);
            exec.execute(q).await?;
        }
        ProjectionMutation::GroupMembersDelete { group_id } => {
            let mut q = exec.sql();
            q.push("DELETE FROM group_members WHERE ")
                .where_space()
                .push("group_id = ")
                .bind(*group_id);
            exec.execute(q).await?;
        }
        ProjectionMutation::BoardGrantsDelete { board_id } => {
            let mut q = exec.sql();
            q.push("DELETE FROM board_grants WHERE ")
                .where_space()
                .push("board_id = ")
                .bind(*board_id);
            exec.execute(q).await?;
        }
        ProjectionMutation::ActiveRunEntriesDelete { run_id } => {
            let mut q = exec.sql();
            q.push("DELETE FROM active_run_entries WHERE ")
                .where_space()
                .push("run_id = ")
                .bind(*run_id)
                .push(
                    " AND entry_kind IN ('reply', 'steer', 'answer', 'reply_seq', \
                     'wait_skip', 'local_run', 'run_denied_calls')",
                );
            exec.execute(q).await?;
        }
        ProjectionMutation::ActiveRunEntriesScopeDelete { scope } => {
            for chunk in run_scope_chunks(exec.dialect(), scope) {
                let mut q = exec.sql();
                q.push("DELETE FROM active_run_entries WHERE ")
                    .where_space()
                    .push(
                        "entry_kind IN ('reply', 'steer', 'answer', 'reply_seq', \
                         'wait_skip', 'local_run', 'run_denied_calls') \
                         AND run_id IN (SELECT run_id FROM active_runs WHERE ",
                    )
                    .where_space();
                push_run_scope_predicate(&mut q, &chunk);
                q.push(")");
                exec.execute(q).await?;
            }
        }
        ProjectionMutation::ActiveRunScopeDelete { scope } => {
            for chunk in run_scope_chunks(exec.dialect(), scope) {
                let mut q = exec.sql();
                q.push("DELETE FROM active_runs WHERE ").where_space();
                push_run_scope_predicate(&mut q, &chunk);
                exec.execute(q).await?;
            }
        }
        ProjectionMutation::PageVersionsDelete(page) => {
            let mut q = exec.sql();
            q.push("DELETE FROM page_versions WHERE ")
                .where_space()
                .push("page_id = ")
                .bind(*page);
            exec.execute(q).await?;
        }
        ProjectionMutation::RunActionsReconcile {
            run_id,
            final_action_ids,
            stale_action_ids,
            delete_all,
        } => {
            if *delete_all || final_action_ids.is_empty() {
                let mut q = exec.sql();
                q.push("DELETE FROM run_actions WHERE ")
                    .where_space()
                    .push("run_id = ")
                    .bind(*run_id);
                exec.execute(q).await?;
            } else if exec.dialect().is_postgres() || final_action_ids.len() < SQLITE_MAX_BINDS {
                let ids = final_action_ids
                    .iter()
                    .map(Id::to_string)
                    .collect::<Vec<_>>();
                let mut q = exec.sql();
                q.push("DELETE FROM run_actions WHERE ")
                    .where_space()
                    .push("run_id = ")
                    .bind(*run_id)
                    .push(" AND NOT (action_id ")
                    .in_strings(&ids)
                    .push(")");
                exec.execute(q).await?;
            } else {
                for chunk in batch_chunks(exec.dialect(), stale_action_ids) {
                    let ids = chunk.iter().map(Id::to_string).collect::<Vec<_>>();
                    let mut q = exec.sql();
                    q.push("DELETE FROM run_actions WHERE ")
                        .where_space()
                        .push("run_id = ")
                        .bind(*run_id)
                        .push(" AND action_id ")
                        .in_strings(&ids);
                    exec.execute(q).await?;
                }
            }
        }
        ProjectionMutation::RunDelete {
            run_id,
            chat_id,
            actions,
            refresh_status,
        } => {
            let thread = if *refresh_status {
                let mut q = exec.sql();
                q.push("SELECT thread_id FROM runs WHERE ")
                    .where_space()
                    .push("run_id = ")
                    .bind(*run_id);
                fetch_nullable_str(exec, q).await?
            } else {
                None
            };
            for chunk in batch_chunks(exec.dialect(), actions) {
                let ids = chunk.iter().map(Id::to_string).collect::<Vec<_>>();
                let mut q = exec.sql();
                q.push("DELETE FROM run_actions WHERE ")
                    .where_space()
                    .push("action_id ")
                    .in_strings(&ids);
                exec.execute(q).await?;
            }
            let mut steers = exec.sql();
            steers
                .push("DELETE FROM run_steers WHERE ")
                .where_space()
                .push("run_id = ")
                .bind(*run_id);
            exec.execute(steers).await?;
            let mut run_q = exec.sql();
            run_q
                .push("DELETE FROM runs WHERE ")
                .where_space()
                .push("run_id = ")
                .bind(*run_id);
            exec.execute(run_q).await?;
            if let Some(thread) = thread.and_then(|thread| thread.parse().ok()) {
                refresh_thread_status(exec, *chat_id, thread).await?;
            }
        }
        ProjectionMutation::RunScopeDelete { scope } => {
            for chunk in run_scope_chunks(exec.dialect(), scope) {
                let mut actions = exec.sql();
                actions
                    .push("DELETE FROM run_actions WHERE ")
                    .where_space()
                    .push("run_id IN (SELECT run_id FROM runs WHERE ")
                    .where_space();
                push_run_scope_predicate(&mut actions, &chunk);
                actions.push(")");
                exec.execute(actions).await?;

                let mut steers = exec.sql();
                steers
                    .push("DELETE FROM run_steers WHERE ")
                    .where_space()
                    .push("run_id IN (SELECT run_id FROM runs WHERE ")
                    .where_space();
                push_run_scope_predicate(&mut steers, &chunk);
                steers.push(")");
                exec.execute(steers).await?;

                let mut runs = exec.sql();
                runs.push("DELETE FROM runs WHERE ").where_space();
                push_run_scope_predicate(&mut runs, &chunk);
                exec.execute(runs).await?;
            }
        }
        ProjectionMutation::FileDelete(file_id) => {
            let mut pins = exec.sql();
            pins.push("DELETE FROM library_pins WHERE ")
                .where_space()
                .push("item_kind = 'file' AND item_id = ")
                .bind(*file_id);
            exec.execute(pins).await?;
            delete_by_primary_key(exec, mutation).await?;
        }
        ProjectionMutation::FileScopeDelete { chat_id, file_id } => {
            let mut pins = exec.sql();
            pins.push("DELETE FROM library_pins WHERE ")
                .where_space()
                .push("scope_id = ")
                .bind(*chat_id)
                .push(" AND item_kind = 'file' AND item_id = ")
                .bind(*file_id);
            exec.execute(pins).await?;
            delete_by_primary_key(exec, mutation).await?;
        }
        ProjectionMutation::ChatDelete(id)
        | ProjectionMutation::GroupDelete(id)
        | ProjectionMutation::BoardDelete(id) => {
            if matches!(mutation, ProjectionMutation::BoardDelete(_)) {
                let mut pins = exec.sql();
                pins.push("DELETE FROM library_pins WHERE ")
                    .where_space()
                    .push("scope_id = ")
                    .bind(*id);
                exec.execute(pins).await?;
            }
            let mut marks = exec.sql();
            marks
                .push("DELETE FROM read_watermarks WHERE ")
                .where_space()
                .push("conversation_id = ")
                .bind(*id);
            exec.execute(marks).await?;
            let mut removed = exec.sql();
            removed
                .push("DELETE FROM memory_tombstones WHERE ")
                .where_space()
                .push("scope_id = ")
                .bind(*id);
            exec.execute(removed).await?;
            delete_by_primary_key(exec, mutation).await?;
        }
        ProjectionMutation::BotDelete(bot_id) => {
            let mut pins = exec.sql();
            pins.push("DELETE FROM library_pins WHERE ")
                .where_space()
                .push("scope_id = ")
                .bind(*bot_id);
            exec.execute(pins).await?;
            let mut links = exec.sql();
            links
                .push("DELETE FROM bot_template_links WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(*bot_id);
            exec.execute(links).await?;
            delete_by_primary_key(exec, mutation).await?;
        }
        ProjectionMutation::SpaceUserDelete(user_id) => {
            let mut pins = exec.sql();
            pins.push("DELETE FROM library_pins WHERE ")
                .where_space()
                .push("user_id = ")
                .bind(*user_id);
            exec.execute(pins).await?;
            let mut watermarks = exec.sql();
            watermarks
                .push("DELETE FROM digest_watermarks WHERE ")
                .where_space()
                .push("user_id = ")
                .bind(*user_id);
            exec.execute(watermarks).await?;
            let mut read_watermarks = exec.sql();
            read_watermarks
                .push("DELETE FROM read_watermarks WHERE ")
                .where_space()
                .push("user_id = ")
                .bind(*user_id);
            exec.execute(read_watermarks).await?;
            let mut removed = exec.sql();
            removed
                .push("DELETE FROM memory_tombstones WHERE ")
                .where_space()
                .push("acting_user_id = ")
                .bind(*user_id);
            exec.execute(removed).await?;
            delete_by_primary_key(exec, mutation).await?;
        }
        _ => {
            delete_by_primary_key(exec, mutation).await?;
        }
    }
    Ok(())
}

async fn delete_by_primary_key(
    exec: &mut DbExec<'_>,
    mutation: &ProjectionMutation,
) -> Result<(), StoreError> {
    let key = mutation.key();
    let primary_key = key.table.primary_key();
    debug_assert_eq!(primary_key.len(), key.parts.len());
    let mut q = exec.sql();
    q.push("DELETE FROM ")
        .push(key.table.name())
        .push(" WHERE ")
        .where_space();
    for (index, (column, part)) in primary_key.iter().zip(key.parts).enumerate() {
        if index > 0 {
            q.push(" AND ");
        }
        q.push(column).push(" = ");
        match part {
            ProjectionKey::Text(value) => {
                q.bind(value);
            }
            ProjectionKey::Integer(value) => {
                q.bind(value);
            }
            ProjectionKey::Reconcile(_) => {
                unreachable!("reconcile keys have dedicated delete statements")
            }
        }
    }
    exec.execute(q).await?;
    Ok(())
}

async fn upsert_rows(
    exec: &mut DbExec<'_>,
    rows: &[ProjectionRowData<'_>],
) -> Result<(), StoreError> {
    let Some(first) = rows.first() else {
        return Ok(());
    };
    let table = first.row.table();
    let columns = first.row.columns();
    let primary_key = table.primary_key();
    let width = first.values.len();
    debug_assert!(
        rows.iter()
            .all(|data| data.row.table() == table && data.values.len() == width)
    );

    let sanitize_nul = exec.dialect().is_postgres();
    let mut q = exec.sql();
    if rows.len() > 1 {
        q.non_persistent();
    }
    q.push("INSERT INTO ")
        .push(table.name())
        .push(" (")
        .push_space_col();
    for (index, column) in columns.iter().enumerate() {
        if index > 0 {
            q.push(", ");
        }
        q.push(column);
    }
    q.push(") VALUES ");
    for (row_index, data) in rows.iter().enumerate() {
        if row_index > 0 {
            q.push(", ");
        }
        q.push("(").bind_space_col();
        for (col_index, value) in data.values.iter().enumerate() {
            if col_index > 0 {
                q.push(", ");
            }
            q.bind(projection_val(value, sanitize_nul));
        }
        q.push(")");
    }
    let update_columns: Vec<&str> = columns
        .iter()
        .copied()
        .filter(|column| !primary_key.contains(column))
        .collect();
    if update_columns.is_empty() {
        q.on_conflict(primary_key).push(" DO NOTHING");
    } else {
        q.on_conflict(primary_key).push(" DO UPDATE SET ");
        for (index, column) in update_columns.iter().enumerate() {
            if index > 0 {
                q.push(", ");
            }
            if table == ProjectionTable::AutomationFirings && *column == "seq" {
                // Status-only updates do not repeat AutomationFired.
                q.push("seq = COALESCE(excluded.seq, standing_firings.seq)");
            } else if table == ProjectionTable::Actions && *column == "seq" {
                // Preserve `ActionStarted.seq` on `ActionFinished` updates so
                // `ORDER BY step, seq, action_id` matches action insertion order.
                q.push("seq = run_actions.seq");
            } else if table == ProjectionTable::Runs && *column == "thread_id" {
                // An older snapshot has no captured Thread. Keep the row's
                // existing Thread instead of clearing it to NULL.
                q.push(
                    "thread_id = CASE WHEN excluded.thread_id IS NOT NULL THEN excluded.thread_id \
                     WHEN excluded.seq > runs.seq THEN NULL \
                     ELSE runs.thread_id END",
                );
            } else if table == ProjectionTable::Runs && *column == "finished_at" {
                // Keep a backfilled or recorded completion timestamp if a later
                // delivery/cold-read upsert carries NULL `finished_at`.
                q.push("finished_at = COALESCE(excluded.finished_at, runs.finished_at)");
            } else if table == ProjectionTable::Runs
                && matches!(*column, "origin_automation_id" | "queued_at" | "locale")
            {
                // The event-only facts are captured once when the Run is
                // queued; a later Run update must not clear them to NULL.
                q.push(column)
                    .push(" = COALESCE(excluded.")
                    .push(column)
                    .push(", runs.")
                    .push(column)
                    .push(")");
            } else if table == ProjectionTable::Tasks
                && matches!(*column, "external_taint" | "origin_message_id")
            {
                // The creating Task event owns these facts; a later Task
                // update must not clear them to NULL.
                q.push(column)
                    .push(" = COALESCE(excluded.")
                    .push(column)
                    .push(", tasks.")
                    .push(column)
                    .push(")");
            } else {
                q.push(column).push(" = excluded.").push(column);
            }
        }
    }
    exec.execute(q).await?;
    Ok(())
}

/// Writes one Bot template link row with its publication-time preservation.
///
/// An upsert keeps the stored `published_at` when it lands on an active link
/// (or when a later tombstone in the batch follows one) and otherwise takes
/// the row's own time. The SQL is shared by SQLite and PostgreSQL; the
/// conflict target gains `space_id` on PostgreSQL through [`Sql::on_conflict`].
async fn write_bot_template_link(
    exec: &mut DbExec<'_>,
    row: &BotTemplateLinkProjectionRow,
    preserve_published_at: bool,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("INSERT INTO bot_template_links (")
        .push_space_col()
        .push("bot_id, token_hash, published_at, updated_at, revoked_at, seq) VALUES (")
        .bind_space_col()
        .bind(row.bot_id.as_str())
        .push(", ")
        .bind(row.token_hash.as_deref())
        .push(", ")
        .bind(row.published_at)
        .push(", ")
        .bind(row.updated_at)
        .push(", ")
        .bind(row.revoked_at)
        .push(", ")
        .bind(row.seq)
        .push(")")
        .on_conflict(&["bot_id"])
        .push(
            " DO UPDATE SET token_hash = excluded.token_hash, \
             updated_at = excluded.updated_at, revoked_at = excluded.revoked_at, \
             seq = excluded.seq, published_at = ",
        );
    if preserve_published_at {
        q.push(
            "CASE WHEN bot_template_links.token_hash IS NOT NULL \
             AND bot_template_links.revoked_at IS NULL \
             THEN bot_template_links.published_at ELSE excluded.published_at END",
        );
    } else {
        q.push("excluded.published_at");
    }
    exec.execute(q).await?;
    Ok(())
}

async fn delete_fts(conn: &mut SqliteConnection, message: &str) -> Result<(), StoreError> {
    let rowid = sqlx::query_scalar::<_, i64>("SELECT rowid FROM messages WHERE message_id = ?")
        .bind(message)
        .fetch_optional(&mut *conn)
        .await?;
    if let Some(rowid) = rowid {
        sqlx::query("DELETE FROM messages_fts WHERE rowid = ?")
            .bind(rowid)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

async fn upsert_sqlite_message(
    conn: &mut SqliteConnection,
    data: &ProjectionRowData<'_>,
) -> Result<(), StoreError> {
    let message = data.row;
    debug_assert_eq!(message.columns()[0], "message_id");
    debug_assert_eq!(message.columns()[1], "chat_id");
    debug_assert_eq!(message.columns()[7], "text_folded");
    let ProjectionValue::Text(message_id) = &data.values[0] else {
        unreachable!("message_id is text")
    };
    delete_fts(conn, message_id).await?;
    let mut sql = format!(
        "INSERT INTO messages ({}) VALUES (",
        message.columns().join(", ")
    );
    for index in 0..message.columns().len() {
        if index > 0 {
            sql.push(',');
        }
        sql.push('?');
    }
    sql.push_str(") ON CONFLICT(message_id) DO UPDATE SET ");
    let updates = message
        .columns()
        .iter()
        .filter(|column| **column != "message_id")
        .map(|column| format!("{column} = excluded.{column}"))
        .collect::<Vec<_>>()
        .join(", ");
    sql.push_str(&updates);
    sql.push_str(" RETURNING rowid AS rowid");
    let mut statement = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
    for value in &data.values {
        statement = bind_sqlite_value(statement, value);
    }
    let inserted = statement.fetch_one(&mut *conn).await?;
    let rowid = inserted.get::<i64, _>("rowid");
    let mut fts = sqlx::query(
        "INSERT INTO messages_fts(rowid, message_id, chat_id, text_folded) VALUES (?, ?, ?, ?)",
    )
    .bind(rowid);
    fts = bind_sqlite_value(fts, &data.values[0]);
    fts = bind_sqlite_value(fts, &data.values[1]);
    fts = bind_sqlite_value(fts, &data.values[7]);
    fts.execute(&mut *conn).await?;
    Ok(())
}

async fn refresh_thread_status(
    exec: &mut DbExec<'_>,
    chat: Id,
    thread: Id,
) -> Result<(), StoreError> {
    // SubagentDelivery has no subagent identity and stays visible.
    // One bounded UPDATE answers the same question as the old full-history
    // read: any waiting Run wins, otherwise any queued/running Run, otherwise
    // the newest Run's failed state, otherwise idle. Each probe is an EXISTS or
    // a LIMIT 1 lookup over the partial `runs_chat_thread_seq` index instead of
    // materializing every Run of the Thread inside the write transaction.
    let mut update = exec.sql();
    push_thread_status_update(&mut update, chat, thread);
    exec.execute(update).await?;
    Ok(())
}

fn push_thread_status_update(update: &mut Sql<'_>, chat: Id, thread: Id) {
    update
        .push(
            "UPDATE threads SET last_run_status = (SELECT CASE \
            WHEN EXISTS (SELECT 1 FROM runs WHERE ",
        )
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" AND thread_id = ")
        .bind(thread)
        .push(
            " AND subagent IS NULL AND status = 'waiting') THEN 'waiting' \
            WHEN EXISTS (SELECT 1 FROM runs WHERE ",
        )
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" AND thread_id = ")
        .bind(thread)
        .push(
            " AND subagent IS NULL AND status IN ('queued', 'running')) THEN 'working' \
            WHEN (SELECT status FROM runs WHERE ",
        )
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" AND thread_id = ")
        .bind(thread)
        .push(
            " AND subagent IS NULL ORDER BY seq DESC LIMIT 1) = 'failed' THEN 'failed' \
            ELSE 'idle' END) WHERE ",
        )
        .where_space()
        .push("thread_id = ")
        .bind(thread);
}

#[cfg(test)]
mod tests {
    use super::push_thread_status_update;
    use crate::db::{Dialect, Sql};
    use neha::id::Id;
    use sqlx::{Connection as _, Row as _, SqliteConnection};

    #[tokio::test]
    async fn thread_status_update_uses_the_partial_runs_index() {
        let mut connection = SqliteConnection::connect_with(
            &sqlx::sqlite::SqliteConnectOptions::new().in_memory(true),
        )
        .await
        .unwrap();
        crate::schema::migrate(&mut connection).await.unwrap();
        let chat = Id::new();
        let thread = Id::new();
        let mut query = Sql::new(Dialect::Sqlite);
        push_thread_status_update(&mut query, chat, thread);
        let sql = format!("EXPLAIN QUERY PLAN {}", query.as_str());
        let mut explain = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        for _ in 0..3 {
            explain = explain.bind(chat.to_string()).bind(thread.to_string());
        }
        explain = explain.bind(thread.to_string());
        let plan = explain
            .fetch_all(&mut connection)
            .await
            .unwrap()
            .iter()
            .map(|row| row.get::<String, _>("detail"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            plan.matches("runs_chat_thread_seq").count(),
            3,
            "each waiting/working/latest probe must use the partial Run index: {plan}"
        );
        assert!(!plan.contains("SCAN runs"), "{plan}");
    }
}
