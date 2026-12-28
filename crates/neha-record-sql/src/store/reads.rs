//! Unified SQLite + PostgreSQL Space Store read implementations.
//!
//! Every projection snapshot read, routing lookup, Automation prompt lookup,
//! raw/decoded event page scan, and commit-batch cold read runs through
//! [`DbExec`] and [`Sql`], keeping dialect differences isolated to the few SQL
//! constructs that genuinely diverge between SQLite and PostgreSQL.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::record::{Author, EventKind, PageAccess, RunStatus, TaskState};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::tool::{
    MCP_ARGUMENT_KEYS, MCP_FALLBACK_MAX_CHARS, SENSITIVE_ARGUMENT_KEY_EXACT,
    SENSITIVE_ARGUMENT_KEY_PARTS, SENSITIVE_ARGUMENT_KEY_SUFFIXES,
};
use neha::usage::Usage;

#[cfg(feature = "postgres")]
use crate::db::DbVal;
use crate::db::{DbExec, DbRow, Dialect, Sql, batch_chunks};
use crate::projection::{
    ActionRow, CompactionRow, FileRow, MemoryRow, MessageRow, PageRow, RunRow, RunScope, TaskRow,
    ThreadRow, VaultRequestRow,
};
use neha_record::entities::ApprovalCardDto;
use neha_record::state::waits::ExpirableWait;
use neha_record::state::wakeup::PendingWaitExpiry;
use neha_record::state::{
    ApprovalView, AutomationFireView, BotUsage, ColdSnapshot, CompactionView, FileLog, FileView,
    LastMessagePreview, MemoryView, MessageLog, MessageView, PageAcl, PageRecord, QuestionView,
    RunView, TaskView, ThreadView, VaultRequestView,
};

use super::read::FromDbRow;
use super::read::{
    ACTION_COLUMNS, ACTIVE_RUN_STATUSES, ActionImageRow, ActiveMainRun, ActiveSubagentRun,
    AutomationBaselineRequest, AutomationHistoryRow, AutomationOccurrence,
    BOT_TEMPLATE_LINK_COLUMNS, BotReplyQuery, BotTemplateLinkRow, DeliveryContext,
    DeliveryContextQuery, FILE_COLUMNS, FileSearch, FileSearchMatch, HandoffBudgetRequest,
    HistoryRequest, HistorySearchRequest, HistorySnapshot, HistoryWindowRequest, LaneRunQuery,
    LaneRuns, MEMORY_COLUMNS, MESSAGE_COLUMNS, MessagePageRows, MessageSearch, PAGE_COLUMNS,
    PAGE_PUBLIC_LINK_COLUMNS, PAGE_VERSION_COLUMNS, PageCursor, PageLibraryRows, PagePublicLinkRow,
    PageVersionReadRow, PageWindow, PendingDeliveryQuery, ProjectionMetrics, ProjectionRecentRun,
    PushMessage, PushNotificationRequest, PushNotifications, PushRun, QUESTION_COLUMNS,
    QuestionReadRow, QueuePlaceQuery, ReadRequest, ReadResponse, RunActionTool, RunIdentityRow,
    RunListQuery, RunReadRequest, RunReadRow, RunSnapshot, RunSnapshotBatch, RunStatusCounts,
    SteerMessages, SubagentBatch, SubagentQuery, SubagentReadRow, TASK_COLUMNS,
    TERMINAL_RUN_STATUSES, THREAD_COLUMNS, TaskAssignment, ThreadActivity, ThreadActivityRequest,
    VAULT_REQUEST_COLUMNS, WakeupHydration, WakeupHydrationRequest, WakeupQuietRun,
    history_list_limit, optional_id, read_limit, run_status_count_from_row, scalar,
    search_like_pattern, sorted_unique_ids, sqlite_fts_query, total, truncate_preview_text,
};
use super::rows::event_from_row;
use super::sql_error::SqlError;
use super::sql_error::SqlError as StoreError;
use super::{
    ApprovalRouting, EventPage, PageRouting, RawEvent, RawEventPage, Routing, RoutingIds,
    RunRouting, TaskRouting, VaultRequestRouting, push_saturating_sum, read_saturating_sum,
};
use neha_record::state::cold_read::{
    COLD_READ_CHUNK, COLD_READ_PAIR_CHUNK, ColdReadBatch, ColdReadError, ColdReadRequest,
    projection_snapshot, requested_pairs,
};

mod automation;
mod cold;
mod detail;
mod history;
mod route;
mod runs;
mod snapshot;

pub(crate) use self::automation::read_wakeup_hydration;
pub use self::cold::{read_cold, read_cold_unchecked};
pub use self::history::read_history_snapshot;
pub use self::route::{
    read_events_from, read_last_run_locale, read_raw_events_from, read_routing,
    read_run_origin_automation, read_task_created_origin,
};
pub use self::snapshot::{read_projection_snapshot, read_projection_snapshot_with_batch};

/// Sums distinct File bytes in the active Space scope.
///
/// The inner query applies the same explicit `space_id` predicate as every
/// other PostgreSQL Space read; forced RLS remains the second isolation boundary.
/// SQLite has one Space per database, so its scoped builder adds no predicate.
pub(crate) async fn total_file_bytes(exec: &mut DbExec<'_>) -> Result<u64, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT 1");
    push_saturating_sum(
        &mut q,
        exec.dialect(),
        "size",
        "total_file_bytes",
        "total_file_bytes_hi",
        "total_file_bytes_lo",
    );
    q.push(" FROM (SELECT sha256, MAX(size) AS size FROM files WHERE ")
        .where_space()
        .push("1 = 1 GROUP BY sha256) AS dedup");
    let row = exec.fetch_one(q).await?;
    read_saturating_sum(
        &row,
        exec.dialect(),
        "total_file_bytes",
        "total_file_bytes_hi",
        "total_file_bytes_lo",
    )
}

use self::automation::{
    read_automation_active_runs, read_automation_admissions_in_window, read_automation_baseline,
    read_automation_handled_occurrences, read_automation_history, read_automation_occurrence,
    read_automation_unfired_checks,
};
use self::detail::{
    decode_approval_card, read_approval, read_bot_affected_groups, read_compaction,
    read_files_in_scope, read_question, read_questions_in, read_thread, read_waiting_dependents,
};
use self::history::{
    read_bot_usages, read_conversation_window, read_group_thread_activity,
    search_conversation_history, search_files, search_messages,
};
use self::runs::{
    read_active_main_runs, read_active_subagent_runs, read_active_task_for_run,
    read_bot_replied_since, read_delivery_context, read_handoff_count, read_lane_runs,
    read_metrics, read_pending_deliveries, read_push_notifications, read_queue_place,
    read_run_input_messages, read_run_status_counts, read_runs, read_steer_messages,
    read_subagents,
};

const EVENTS: &str = "SELECT seq, kind, class, version, at, author, acting, command, data \
                      FROM events";

/// Returns whether the schema 77 event-fact columns and the `run_steers` table
/// are authoritative in the caller's transaction.
///
/// SQLite migrates synchronously on open, so it always is. PostgreSQL runs a
/// rolling upgrade: a pre-77 Pod may still serve a database whose
/// `min_reader_version` is lower until `migrate-schema --contract` backfills
/// the new columns and table. The gate is read inside the same transaction as
/// the read so a long-lived Pod never serves a stale flag across the flip.
pub(super) async fn event_facts_readable(exec: &mut DbExec<'_>) -> Result<bool, StoreError> {
    match exec.dialect() {
        Dialect::Sqlite => Ok(true),
        #[cfg(feature = "postgres")]
        Dialect::Postgres => {
            let mut q = exec.sql();
            q.push("SELECT min_reader_version FROM neha_schema LIMIT 1");
            Ok(exec.fetch_i64(q).await? >= neha::schema::EVENT_FACTS_SCHEMA_VERSION)
        }
    }
}

/// File-path tools whose `arguments_json.path` is extracted for Run summaries.
const FILE_PATH_ACTION_TOOLS: &str = "'read_file', 'write_file', 'edit_file', 'list_files'";

/// Broad built-in tools whose `arguments_json.summary` may carry intent.
const WIDE_SUMMARY_TOOLS: &str = "'shell', 'screen_act', 'run_skill_script'";

/// Listing tools whose complete output feeds count result hints.
const LISTING_OUTPUT_TOOLS: &str =
    "'list_files', 'list_computers', 'space_list_computers', 'space_list_bots', 'process_list'";

/// `RUN_COLUMNS` for standalone Run detail reads (full actions load from `run_actions`).
const RUN_DETAIL_COLUMNS: &str = "run_id, chat_id, thread_id, bot_id, acting_id, command_id, \
    message_id, origin, quiet, standing_work_id, standing_scheduled_at, standing_command, \
    standing_interval, standing_generation, standing_manual, status, started_at, started_seq, \
    seq, usage_seq, reply_id, error, approval_id, vault_request_id, question_id, cwd, \
    cwd_writable, computer_id, access_json, usage_uncached_input, usage_cache_read, \
    usage_cache_write, usage_output, usage_reasoning, usage_web_search_requests, steps_json, \
    plan_json, waiting_json, subagent, subagent_title, subagent_parent, input, result, delivered, \
    tainted, finished_at, origin_automation_id, queued_at, locale";

/// `RUN_COLUMNS` with `steps_json` and `plan_json` stubbed out for list reads.
const RUN_SUMMARY_COLUMNS: &str = "run_id, chat_id, thread_id, bot_id, acting_id, command_id, \
    message_id, origin, quiet, standing_work_id, standing_scheduled_at, standing_command, \
    standing_interval, standing_generation, standing_manual, status, started_at, started_seq, \
    seq, usage_seq, reply_id, error, approval_id, vault_request_id, question_id, cwd, \
    cwd_writable, computer_id, access_json, usage_uncached_input, usage_cache_read, \
    usage_cache_write, usage_output, usage_reasoning, usage_web_search_requests, '[]' AS steps_json, \
    '[]' AS plan_json, waiting_json, subagent, subagent_title, subagent_parent, input, result, \
    delivered, tainted, finished_at, origin_automation_id, queued_at, locale";

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

fn parse_id(text: Option<String>) -> Result<Option<Id>, StoreError> {
    text.map(|text| text.parse().map_err(|_| corrupt("id is not a UUID")))
        .transpose()
}

fn required_id(text: String) -> Result<Id, StoreError> {
    text.parse().map_err(|_| corrupt("id is not a UUID"))
}

fn id_strings(ids: &[Id]) -> Vec<String> {
    ids.iter().map(Id::to_string).collect()
}

/// One SQL statement's row bound for a keyset-paginated read.
fn read_batch_rows(rows: usize) -> Result<(usize, i64), StoreError> {
    let rows = rows.max(1);
    let limit =
        i64::try_from(rows).map_err(|_| corrupt("read batch size exceeds the SQL limit"))?;
    Ok((rows, limit))
}

/// Decodes one `page_public_links` row selected with
/// [`PAGE_PUBLIC_LINK_COLUMNS`].
fn public_link_row(row: &DbRow) -> Result<PagePublicLinkRow, StoreError> {
    Ok(PagePublicLinkRow::from_parts(
        row.get_str("page_id")?,
        row.get_str("token_hash")?,
        row.get_i64("enabled_at")?,
        row.get_i64("seq")?,
    )?)
}

/// Decodes one `bot_template_links` row selected with
/// [`BOT_TEMPLATE_LINK_COLUMNS`].
fn bot_template_link_row(row: &DbRow) -> Result<BotTemplateLinkRow, StoreError> {
    Ok(BotTemplateLinkRow::from_parts(
        row.get_str("bot_id")?,
        row.get_opt_str("token_hash")?,
        row.get_i64("published_at")?,
        row.get_i64("updated_at")?,
        row.get_opt_i64("revoked_at")?,
        row.get_i64("seq")?,
    )?)
}

/// The indexed Page scope whose rows one keyset window reads.
#[derive(Clone, Copy)]
enum PageScope {
    Chat(Id),
    Owner(Id),
    Bot(Id),
}

impl PageScope {
    fn index(self) -> &'static str {
        match self {
            Self::Chat(_) => "pages_chat_updated",
            Self::Owner(_) => "pages_owner_updated",
            Self::Bot(_) => "pages_bot_updated",
        }
    }

    fn column(self) -> &'static str {
        match self {
            Self::Chat(_) => "chat_id",
            Self::Owner(_) => "owner_id",
            Self::Bot(_) => "bot_id",
        }
    }

    fn id(self) -> Id {
        match self {
            Self::Chat(id) | Self::Owner(id) | Self::Bot(id) => id,
        }
    }
}

/// Reads one keyset window of Pages ordered by `updated DESC, page_id DESC`.
///
/// Fetches one extra row to decide whether the caller must continue from
/// [`PageWindow::next`], so a window never returns a cursor past the last row
/// it actually yields.
async fn read_page_window(
    exec: &mut DbExec<'_>,
    scope: PageScope,
    after: Option<PageCursor>,
    limit: usize,
) -> Result<PageWindow, StoreError> {
    if limit == 0 {
        return Ok(PageWindow {
            pages: Vec::new(),
            next: None,
        });
    }
    let limit_i64 = read_limit(Some(limit))?.ok_or_else(|| corrupt("page window limit"))?;
    let fetch_limit = limit_i64.saturating_add(1);
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(PAGE_COLUMNS)
        .push(" FROM pages")
        .indexed_by(scope.index())
        .push(" WHERE ")
        .where_space()
        .push(scope.column())
        .push(" = ")
        .bind(scope.id());
    if let Some(cursor) = after {
        q.push(" AND (updated < ")
            .bind(cursor.updated)
            .push(" OR (updated = ")
            .bind(cursor.updated)
            .push(" AND page_id < ")
            .bind(cursor.page)
            .push("))");
    }
    q.push(" ORDER BY updated DESC, page_id DESC LIMIT ")
        .bind(fetch_limit);
    let mut pages = exec
        .fetch_all(q)
        .await?
        .iter()
        .map(|row| PageRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()?;
    let next = if pages.len() > limit {
        pages.truncate(limit);
        pages.last().map(|page| PageCursor {
            updated: page.updated,
            page: page.id,
        })
    } else {
        None
    };
    Ok(PageWindow { pages, next })
}
