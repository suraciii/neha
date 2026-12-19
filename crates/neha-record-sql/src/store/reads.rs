//! Unified SQLite + PostgreSQL Space Store read implementations.
//!
//! Every projection snapshot read, routing lookup, Standing Work prompt lookup,
//! raw/decoded event page scan, and commit-batch preload runs through [`DbExec`]
//! and [`Sql`], keeping dialect differences isolated to the few SQL constructs
//! that genuinely diverge between SQLite and PostgreSQL.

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
    ApprovalView, BotUsage, ColdSnapshot, CompactionView, FileLog, FileView, LastMessagePreview,
    MemoryView, MessageLog, MessageView, PageAcl, PageRecord, QuestionView, RunView,
    StandingWorkFireView, TaskView, ThreadView, VaultRequestView,
};

use super::preload::{
    PRELOAD_CHUNK, PRELOAD_PAIR_CHUNK, PreloadBatch, PreloadError, PreloadRequest,
    projection_snapshot, requested_pairs,
};
use super::read::FromDbRow;
use super::read::{
    ACTION_COLUMNS, ACTIVE_RUN_STATUSES, ActionImageRow, ActiveSubagentRun, BotReplyQuery,
    CompletionTaskIds, DeliveryContext, DeliveryContextQuery, FILE_COLUMNS, FileSearch,
    FileSearchMatch, HandoffBudgetRequest, HistoryRequest, HistorySearchRequest, HistorySnapshot,
    HistoryWindowRequest, LaneRunQuery, LaneRuns, MEMORY_COLUMNS, MESSAGE_COLUMNS, MessagePageRows,
    MessageSearch, PAGE_COLUMNS, PAGE_PUBLIC_LINK_COLUMNS, PAGE_VERSION_COLUMNS, PageCursor,
    PageLibraryRows, PagePublicLinkRow, PageVersionReadRow, PageWindow, PendingDeliveryQuery,
    ProjectionMetrics, ProjectionRecentRun, PushMessage, PushNotificationRequest,
    PushNotifications, PushRun, QUESTION_COLUMNS, QuestionReadRow, QueuePlaceQuery,
    READ_BATCH_ROWS, ReadRequest, ReadResponse, RunActionTool, RunIdentityRow, RunListQuery,
    RunReadRequest, RunReadRow, RunSnapshot, RunSnapshotBatch, RunStatusCounts,
    StandingBaselineRequest, StandingHistoryRow, StandingOccurrence, SteerMessages, SubagentBatch,
    SubagentQuery, SubagentReadRow, TASK_COLUMNS, TERMINAL_RUN_STATUSES, THREAD_COLUMNS,
    ThreadActivity, ThreadActivityRequest, VAULT_REQUEST_COLUMNS, WakeupHydration,
    WakeupHydrationRequest, WakeupQuietRun, optional_id, ordered_events, read_limit,
    run_status_count_from_row, scalar, search_like_pattern, sorted_unique_ids, sqlite_fts_query,
    total, truncate_preview_text,
};
use super::rows::event_from_row;
use super::sql_error::SqlError;
use super::sql_error::SqlError as StoreError;
use super::{
    ApprovalRouting, EventPage, PageRouting, RawEvent, RawEventPage, Routing, RoutingIds,
    RunRouting, TaskRouting, VaultRequestRouting, push_saturating_sum, read_saturating_sum,
};

/// The internal error of one preload read before it becomes a [`PreloadError`].
enum PreloadReadError {
    Sql(SqlError),
    Preload(PreloadError),
}

impl From<sqlx::Error> for PreloadReadError {
    fn from(error: sqlx::Error) -> Self {
        Self::Sql(SqlError::from(error))
    }
}

impl From<SqlError> for PreloadReadError {
    fn from(error: SqlError) -> Self {
        Self::Sql(error)
    }
}

impl From<neha_record::store_error::StoreError> for PreloadReadError {
    fn from(error: neha_record::store_error::StoreError) -> Self {
        Self::Sql(SqlError::from(error))
    }
}

impl From<PreloadError> for PreloadReadError {
    fn from(error: PreloadError) -> Self {
        Self::Preload(error)
    }
}

impl From<PreloadReadError> for PreloadError {
    fn from(error: PreloadReadError) -> Self {
        match error {
            PreloadReadError::Sql(error) => Self::Store(error.into()),
            PreloadReadError::Preload(error) => error,
        }
    }
}

const EVENTS: &str = "SELECT seq, kind, class, version, at, author, acting, command, data \
                      FROM events";

/// File-path tools whose `arguments_json.path` is extracted for Run summaries.
const FILE_PATH_ACTION_TOOLS: &str = "'read_file', 'write_file', 'list_files'";

/// Broad built-in tools whose `arguments_json.summary` may carry intent.
const WIDE_SUMMARY_TOOLS: &str = "'shell', 'screen_act', 'run_skill_script'";

/// Listing tools whose complete output feeds count result hints.
const LISTING_OUTPUT_TOOLS: &str =
    "'list_files', 'list_computers', 'space_list_computers', 'space_list_bots'";

/// `RUN_COLUMNS` for standalone Run detail reads (full actions load from `run_actions`).
const RUN_DETAIL_COLUMNS: &str = "run_id, chat_id, thread_id, bot_id, acting_id, command_id, \
    message_id, origin, quiet, standing_work_id, standing_scheduled_at, standing_command, \
    standing_interval, standing_generation, standing_manual, status, started_at, started_seq, \
    seq, usage_seq, reply_id, error, approval_id, vault_request_id, question_id, cwd, \
    cwd_writable, computer_id, access_json, usage_uncached_input, usage_cache_read, \
    usage_cache_write, usage_output, usage_reasoning, steps_json, \
    plan_json, waiting_json, subagent, subagent_title, subagent_parent, input, result, delivered, \
    tainted, finished_at";

/// `RUN_DETAIL_COLUMNS` without `finished_at` for joined Run reads where
/// `push_run_read_select` supplies `COALESCE(runs.finished_at, ...) AS finished_at`.
const RUN_DETAIL_READ_COLUMNS: &str = "run_id, chat_id, thread_id, bot_id, acting_id, command_id, \
    message_id, origin, quiet, standing_work_id, standing_scheduled_at, standing_command, \
    standing_interval, standing_generation, standing_manual, status, started_at, started_seq, \
    seq, usage_seq, reply_id, error, approval_id, vault_request_id, question_id, cwd, \
    cwd_writable, computer_id, access_json, usage_uncached_input, usage_cache_read, \
    usage_cache_write, usage_output, usage_reasoning, steps_json, \
    plan_json, waiting_json, subagent, subagent_title, subagent_parent, input, result, delivered, \
    tainted";

/// `RUN_COLUMNS` with `steps_json` and `plan_json` stubbed out for list reads.
const RUN_SUMMARY_COLUMNS: &str = "run_id, chat_id, thread_id, bot_id, acting_id, command_id, \
    message_id, origin, quiet, standing_work_id, standing_scheduled_at, standing_command, \
    standing_interval, standing_generation, standing_manual, status, started_at, started_seq, \
    seq, usage_seq, reply_id, error, approval_id, vault_request_id, question_id, cwd, \
    cwd_writable, computer_id, access_json, usage_uncached_input, usage_cache_read, \
    usage_cache_write, usage_output, usage_reasoning, '[]' AS steps_json, \
    '[]' AS plan_json, waiting_json, subagent, subagent_title, subagent_parent, input, result, \
    delivered, tainted";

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
fn read_batch_rows() -> Result<i64, StoreError> {
    i64::try_from(READ_BATCH_ROWS).map_err(|_| corrupt("read batch size exceeds the SQL limit"))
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

/// Executes one typed projection read against an active SQLite or PostgreSQL
/// read transaction/connection.
pub async fn read_projection_snapshot(
    exec: &mut DbExec<'_>,
    request: ReadRequest,
) -> Result<ReadResponse, StoreError> {
    match request {
        ReadRequest::Messages {
            chat,
            thread,
            after,
            limit,
        } => {
            let limit = read_limit(limit)?;
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(MESSAGE_COLUMNS)
                .push(" FROM messages WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(chat);
            if let Some(thread) = thread {
                q.push(" AND thread_id = ").bind(thread);
            }
            q.push(" AND seq > ")
                .bind(after.as_i64())
                .push(" ORDER BY seq ASC");
            if let Some(limit) = limit {
                q.push(" LIMIT ").bind(limit);
            }
            let rows = exec.fetch_all(q).await?;
            let messages = rows
                .iter()
                .map(|row| MessageRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::Messages(messages))
        }
        ReadRequest::MessagePage(query) => {
            if let Some(message_id) = query.message {
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(MESSAGE_COLUMNS)
                    .push(" FROM messages WHERE ")
                    .where_space()
                    .push("chat_id = ")
                    .bind(query.chat)
                    .push(" AND message_id = ")
                    .bind(message_id)
                    .push(" LIMIT 1");
                let row = exec.fetch_optional(q).await?;
                let messages = row
                    .as_ref()
                    .map(|row| MessageRow::from_db_row(row)?.into_view())
                    .transpose()?
                    .into_iter()
                    .collect();
                return Ok(ReadResponse::MessagePage(MessagePageRows {
                    messages,
                    has_more: false,
                }));
            }
            let fetch_limit = read_limit(Some(query.limit.saturating_add(1)))?
                .ok_or_else(|| corrupt("message page limit missing"))?;
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(MESSAGE_COLUMNS)
                .push(" FROM messages WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(query.chat);
            if let Some(thread) = query.thread {
                q.push(" AND thread_id = ").bind(thread);
            } else if query.roots_only {
                q.push(" AND (thread_id IS NULL OR thread_id = message_id)");
            }
            if let Some(after) = query.after {
                q.push(" AND seq > ")
                    .bind(after.as_i64())
                    .push(" ORDER BY seq ASC LIMIT ")
                    .bind(fetch_limit);
                let rows = exec.fetch_all(q).await?;
                let has_more = rows.len() > query.limit;
                let messages = rows
                    .iter()
                    .take(query.limit)
                    .map(|row| MessageRow::from_db_row(row)?.into_view())
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(ReadResponse::MessagePage(MessagePageRows {
                    messages,
                    has_more,
                }))
            } else {
                if let Some(before) = query.before {
                    q.push(" AND seq < ").bind(before.as_i64());
                }
                q.push(" ORDER BY seq DESC LIMIT ").bind(fetch_limit);
                let rows = exec.fetch_all(q).await?;
                let has_more = rows.len() > query.limit;
                let mut messages = rows
                    .iter()
                    .take(query.limit)
                    .map(|row| MessageRow::from_db_row(row)?.into_view())
                    .collect::<Result<Vec<_>, _>>()?;
                messages.reverse();
                Ok(ReadResponse::MessagePage(MessagePageRows {
                    messages,
                    has_more,
                }))
            }
        }
        ReadRequest::LastMessagePreviews { chats } => {
            let chats = sorted_unique_ids(chats);
            let mut previews = BTreeMap::new();
            for chunk in batch_chunks(exec.dialect(), &chats) {
                let chat_ids = id_strings(chunk);
                let mut q = exec.sql();
                match exec.dialect() {
                    Dialect::Sqlite => {
                        let json = serde_json::to_string(&chat_ids)
                            .map_err(|_| corrupt("preview chat list JSON could not be encoded"))?;
                        q.push(
                            "SELECT m.chat_id, m.text, m.file_id, m.card_json, m.at \
                             FROM json_each(",
                        )
                        .bind(json)
                        .push(
                            ") AS c \
                             JOIN messages AS m ON m.rowid = (\
                               SELECT rowid FROM messages \
                               WHERE chat_id = c.value \
                               ORDER BY seq DESC LIMIT 1\
                             )",
                        );
                    }
                    #[cfg(feature = "postgres")]
                    Dialect::Postgres => {
                        q.push(
                            "SELECT c.chat_id, m.text, m.file_id, m.card_json, m.at \
                             FROM unnest(",
                        )
                        .bind(DbVal::TextArray(chat_ids))
                        .push(
                            "::text[]) AS c(chat_id) \
                             CROSS JOIN LATERAL (\
                               SELECT text, file_id, card_json, at \
                               FROM messages WHERE ",
                        )
                        .where_space()
                        .push(
                            "chat_id = c.chat_id \
                               ORDER BY seq DESC LIMIT 1\
                             ) m",
                        );
                    }
                }
                for row in exec.fetch_all(q).await? {
                    let chat_id = row
                        .get_str("chat_id")?
                        .parse::<Id>()
                        .map_err(|_| corrupt("invalid chat_id in last_message_previews"))?;
                    let text = truncate_preview_text(&row.get_str("text")?);
                    let file = row.get_opt_str("file_id")?.is_some();
                    let card = row.get_opt_str("card_json")?.is_some();
                    let at = Timestamp::from_microseconds(row.get_i64("at")?)
                        .ok_or_else(|| corrupt("invalid timestamp in last_message_previews"))?;
                    previews.insert(
                        chat_id,
                        LastMessagePreview {
                            text,
                            file,
                            card,
                            at,
                        },
                    );
                }
            }
            Ok(ReadResponse::LastMessagePreviews(previews))
        }
        ReadRequest::Threads { group } => {
            let batch = read_batch_rows()?;
            let mut threads = Vec::new();
            let mut after: Option<(i64, String)> = None;
            loop {
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(THREAD_COLUMNS)
                    .push(" FROM threads WHERE ")
                    .where_space()
                    .push("group_id = ")
                    .bind(group);
                if let Some((after_seq, after_thread)) = &after {
                    q.push(" AND (last_activity_seq < ")
                        .bind(*after_seq)
                        .push(" OR (last_activity_seq = ")
                        .bind(*after_seq)
                        .push(" AND thread_id < ")
                        .bind(after_thread.clone())
                        .push("))");
                }
                q.push(" ORDER BY last_activity_seq DESC, thread_id DESC LIMIT ")
                    .bind(batch);
                let rows = exec.fetch_all(q).await?;
                let count = rows.len();
                for row in &rows {
                    threads.push(ThreadRow::from_db_row(row)?.into_snapshot()?);
                }
                if let Some(last) = rows.last() {
                    after = Some((
                        last.get_i64("last_activity_seq")?,
                        last.get_str("thread_id")?,
                    ));
                }
                if count < READ_BATCH_ROWS {
                    break;
                }
            }
            Ok(ReadResponse::Threads(threads))
        }
        ReadRequest::FilesPage {
            chat,
            before,
            limit,
        } => {
            let limit = read_limit(Some(limit))?.ok_or_else(|| corrupt("files page limit"))?;
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(FILE_COLUMNS)
                .push(" FROM files WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(chat);
            if let Some(before) = before {
                q.push(" AND seq < ").bind(before.as_i64());
            }
            q.push(" ORDER BY seq DESC LIMIT ").bind(limit);
            let rows = exec.fetch_all(q).await?;
            let mut files = rows
                .iter()
                .map(|row| FileRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;
            files.reverse();
            Ok(ReadResponse::Files(files))
        }
        ReadRequest::FileBySha256 {
            chat,
            sha256,
            name,
            media_type,
        } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(FILE_COLUMNS)
                .push(" FROM files")
                .indexed_by("files_sha256")
                .push(" WHERE ")
                .where_space()
                .push("sha256 = ")
                .bind(sha256)
                .push(" AND chat_id = ")
                .bind(chat)
                .push(" AND name = ")
                .bind(name)
                .push(" AND media_type = ")
                .bind(media_type)
                .push(" ORDER BY seq ASC LIMIT 1");
            let row = exec.fetch_optional(q).await?;
            let view = row
                .as_ref()
                .map(|row| FileRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::File(view))
        }
        ReadRequest::Tasks {
            groups,
            ready_only,
            after_task,
            limit,
        } => {
            let groups = sorted_unique_ids(groups);
            let sql_limit = read_limit(limit)?;
            let chunks: Vec<_> = batch_chunks(exec.dialect(), &groups).collect();
            let single_chunk = chunks.len() <= 1;
            let mut tasks = Vec::new();
            for chunk in chunks {
                let group_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(TASK_COLUMNS)
                    .push(" FROM tasks WHERE ")
                    .where_space()
                    .push("group_id ")
                    .in_strings(&group_ids);
                if ready_only {
                    q.push(" AND state = 'ready' AND active_run_id IS NULL");
                }
                if let Some(after_task) = after_task {
                    q.push(" AND task_id > ").bind(after_task);
                }
                q.push(" ORDER BY task_id ASC");
                if let Some(sql_limit) = sql_limit {
                    q.push(" LIMIT ").bind(sql_limit);
                }
                for row in exec.fetch_all(q).await? {
                    tasks.push(TaskRow::from_db_row(&row)?.into_view()?);
                }
            }
            if !single_chunk {
                tasks.sort_by_key(|task| task.task);
                if let Some(limit) = limit {
                    tasks.truncate(limit);
                }
            }
            Ok(ReadResponse::Tasks(tasks))
        }
        ReadRequest::OutcomeTasks { owner, floor } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(TASK_COLUMNS)
                .push(" FROM tasks WHERE ")
                .where_space()
                .push("owner_id = ")
                .bind(owner)
                .push(" AND state IN ('completed', 'failed')");
            if let Some(floor) = floor {
                q.push(" AND changed_seq > ").bind(floor.as_i64());
            }
            q.push(" ORDER BY changed_seq DESC, task_id DESC");
            let mut tasks = Vec::new();
            for row in exec.fetch_all(q).await? {
                tasks.push(TaskRow::from_db_row(&row)?.into_view()?);
            }
            Ok(ReadResponse::Tasks(tasks))
        }
        ReadRequest::Task { task } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(TASK_COLUMNS)
                .push(" FROM tasks WHERE ")
                .where_space()
                .push("task_id = ")
                .bind(task);
            let row = exec.fetch_optional(q).await?;
            let view = row
                .as_ref()
                .map(|row| TaskRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::Task(Box::new(view)))
        }
        ReadRequest::Message { message } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(MESSAGE_COLUMNS)
                .push(" FROM messages WHERE ")
                .where_space()
                .push("message_id = ")
                .bind(message);
            let row = exec.fetch_optional(q).await?;
            let view = row
                .as_ref()
                .map(|row| MessageRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::Message(Box::new(view)))
        }
        ReadRequest::Run { run } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(RUN_DETAIL_COLUMNS)
                .push(" FROM runs WHERE ")
                .where_space()
                .push("run_id = ")
                .bind(run)
                .push(" AND status IN (")
                .push(TERMINAL_RUN_STATUSES)
                .push(")");
            let row = exec.fetch_optional(q).await?;
            let mut view = row
                .as_ref()
                .map(|row| RunRow::from_db_row(row)?.into_view())
                .transpose()?;
            if let Some(run_view) = view.as_mut() {
                let mut actions_q = exec.sql();
                actions_q
                    .push("SELECT ")
                    .push(ACTION_COLUMNS)
                    .push(" FROM run_actions WHERE ")
                    .where_space()
                    .push("run_id = ")
                    .bind(run)
                    .push(" ORDER BY step ASC, seq ASC, action_id ASC");
                run_view.actions = exec
                    .fetch_all(actions_q)
                    .await?
                    .iter()
                    .map(|row| ActionRow::from_db_row(row)?.into_view())
                    .collect::<Result<Vec<_>, _>>()?;
            }
            Ok(ReadResponse::Run(Box::new(view)))
        }
        ReadRequest::RunIdentity { run } => {
            let mut q = exec.sql();
            q.push(
                "SELECT run_id, chat_id, thread_id, bot_id, acting_id, subagent, origin, status, \
                 seq FROM runs WHERE ",
            )
            .where_space()
            .push("run_id = ")
            .bind(run);
            let row = exec.fetch_optional(q).await?;
            let identity = row
                .as_ref()
                .map(|row| RunIdentityRow::from_db_row(row)?.into_identity())
                .transpose()?;
            Ok(ReadResponse::RunIdentity(Box::new(identity)))
        }
        ReadRequest::Runs(request) => Ok(ReadResponse::Runs(read_runs(exec, request).await?)),
        ReadRequest::Subagents(query) => {
            Ok(ReadResponse::Subagents(read_subagents(exec, query).await?))
        }
        ReadRequest::BotUsages { bot, now } => Ok(ReadResponse::BotUsages(
            read_bot_usages(exec, bot, now).await?,
        )),
        ReadRequest::File { file } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(FILE_COLUMNS)
                .push(" FROM files WHERE ")
                .where_space()
                .push("file_id = ")
                .bind(file);
            let row = exec.fetch_optional(q).await?;
            let view = row
                .as_ref()
                .map(|row| FileRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::File(view))
        }
        ReadRequest::ActionImage { run, action } => {
            let mut q = exec.sql();
            q.push(
                "SELECT r.run_id, r.chat_id, r.acting_id, r.status, r.seq, a.image_sha256 \
                 FROM run_actions a JOIN runs r ON ",
            )
            .join_space("r", "a")
            .push("r.run_id = a.run_id WHERE ")
            .where_space_of("a")
            .push("a.run_id = ")
            .bind(run)
            .push(" AND a.action_id = ")
            .bind(action);
            let row = exec.fetch_optional(q).await?;
            let image = row
                .as_ref()
                .map(|row| ActionImageRow::from_db_row(row)?.into_snapshot())
                .transpose()?;
            Ok(ReadResponse::ActionImage(image))
        }
        ReadRequest::Page { page } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(PAGE_COLUMNS)
                .push(" FROM pages WHERE ")
                .where_space()
                .push("page_id = ")
                .bind(page);
            let row = exec.fetch_optional(q).await?;
            let view = row
                .as_ref()
                .map(|row| PageRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::Page(view))
        }
        ReadRequest::PagesByIds { ids, limit } => {
            let ids = sorted_unique_ids(ids);
            let sql_limit = read_limit(limit)?;
            let chunks: Vec<_> = batch_chunks(exec.dialect(), &ids).collect();
            let single_chunk = chunks.len() <= 1;
            let mut pages = Vec::new();
            for chunk in chunks {
                let page_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(PAGE_COLUMNS)
                    .push(" FROM pages WHERE ")
                    .where_space()
                    .push("page_id ")
                    .in_strings(&page_ids)
                    .push(" ORDER BY updated DESC, page_id DESC");
                if let Some(sql_limit) = sql_limit {
                    q.push(" LIMIT ").bind(sql_limit);
                }
                for row in exec.fetch_all(q).await? {
                    pages.push(PageRow::from_db_row(&row)?.into_view()?);
                }
            }
            if !single_chunk {
                pages.sort_by_key(|page| std::cmp::Reverse((page.updated, page.id)));
                if let Some(limit) = limit {
                    pages.truncate(limit);
                }
            }
            Ok(ReadResponse::Pages(pages))
        }
        ReadRequest::PagePublicLink { page } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(PAGE_PUBLIC_LINK_COLUMNS)
                .push(" FROM page_public_links WHERE ")
                .where_space()
                .push("page_id = ")
                .bind(page);
            let link = exec
                .fetch_optional(q)
                .await?
                .as_ref()
                .map(public_link_row)
                .transpose()?;
            Ok(ReadResponse::PagePublicLink(link))
        }
        ReadRequest::PagePublicLinks => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(PAGE_PUBLIC_LINK_COLUMNS)
                .push(" FROM page_public_links")
                .where_space_only()
                .push(" ORDER BY page_id");
            let links = exec
                .fetch_all(q)
                .await?
                .iter()
                .map(public_link_row)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::PagePublicLinks(links))
        }
        ReadRequest::LibraryPins { user, scope } => {
            let mut q = exec.sql();
            q.push("SELECT item_kind, item_id FROM library_pins WHERE ")
                .where_space()
                .push("user_id = ")
                .bind(user)
                .push(" AND scope_id = ")
                .bind(scope)
                .push(" ORDER BY pinned_at DESC, item_kind, item_id");
            let pins = exec
                .fetch_all(q)
                .await?
                .iter()
                .map(|row| {
                    Ok(neha::surface::LibraryPinKey {
                        item_kind: scalar(row.get_str("item_kind")?)?,
                        item_id: required_id(row.get_str("item_id")?)?,
                    })
                })
                .collect::<Result<Vec<_>, StoreError>>()?;
            Ok(ReadResponse::LibraryPins(pins))
        }
        ReadRequest::SearchPages {
            needle_folded,
            chat,
            bot,
            since,
            until,
            after,
            limit,
        } => {
            if limit == 0 {
                return Ok(ReadResponse::Pages(Vec::new()));
            }
            let sql_limit = read_limit(Some(limit))?.ok_or_else(|| corrupt("page search limit"))?;
            let pattern = search_like_pattern(&needle_folded);
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(PAGE_COLUMNS)
                .push(" FROM pages WHERE ")
                .where_space();
            // SQLite's lower() and PG's ILIKE do not both guarantee the
            // shared Unicode fold on every store. ASCII and uncased (CJK)
            // needles use the SQL prefilter; only a cased non-ASCII needle
            // falls back to the caller's fold check over the chat/bot/time
            // window.
            let sql_fold = needle_folded
                .chars()
                .all(|c| c.is_ascii() || c.to_lowercase().eq(c.to_uppercase()));
            if sql_fold {
                match exec.dialect() {
                    Dialect::Sqlite => {
                        q.push("lower(title) LIKE ")
                            .bind(pattern.as_str())
                            .push(" ESCAPE '\\'");
                    }
                    #[cfg(feature = "postgres")]
                    Dialect::Postgres => {
                        q.push("title ILIKE ")
                            .bind(pattern.as_str())
                            .push(" ESCAPE '\\'");
                    }
                }
            } else {
                q.push("1 = 1");
            }
            if let Some(chat) = chat {
                q.push(" AND chat_id = ").bind(chat);
            }
            if let Some(bot) = bot {
                q.push(" AND bot_id = ").bind(bot);
            }
            if let Some(since) = since {
                q.push(" AND updated >= ").bind(since);
            }
            if let Some(until) = until {
                q.push(" AND updated <= ").bind(until);
            }
            if let Some((updated, page)) = after {
                q.push(" AND (updated < ")
                    .bind(updated)
                    .push(" OR (updated = ")
                    .bind(updated)
                    .push(" AND page_id > ")
                    .bind(page)
                    .push("))");
            }
            q.push(" ORDER BY updated DESC, page_id ASC LIMIT ")
                .bind(sql_limit);
            let pages = exec
                .fetch_all(q)
                .await?
                .iter()
                .map(|row| PageRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::Pages(pages))
        }
        ReadRequest::PageLibrary { bot } => {
            // One Library listing is bounded to its newest items on each side
            // so a Bot with a long history cannot make one read load every Page
            // and File it ever produced. The bound matches the Library
            // listing's public item cap.
            let item_limit = i64::try_from(neha::surface::MAX_LIBRARY_ITEMS)
                .map_err(|_| corrupt("library limit"))?;
            let mut pages_q = exec.sql();
            pages_q
                .push("SELECT ")
                .push(PAGE_COLUMNS)
                .push(" FROM pages WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(bot)
                .push(" ORDER BY updated DESC, page_id ASC LIMIT ")
                .bind(item_limit);
            let pages = exec
                .fetch_all(pages_q)
                .await?
                .iter()
                .map(|row| PageRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;

            let author = serde_json::to_string(&Author::Bot(bot))
                .map_err(|_| corrupt("the Bot File author could not be encoded"))?;
            let mut files_q = exec.sql();
            files_q
                .push("SELECT ")
                .push(FILE_COLUMNS)
                .push(" FROM files WHERE ")
                .where_space()
                .push("author = ")
                .bind(author)
                .push(" ORDER BY seq DESC LIMIT ")
                .bind(item_limit);
            let mut files = exec
                .fetch_all(files_q)
                .await?
                .iter()
                .map(|row| FileRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;
            // Keep the Library's established oldest-first File order while
            // selecting the newest bounded set.
            files.reverse();
            Ok(ReadResponse::PageLibrary(PageLibraryRows {
                bot,
                pages,
                files,
            }))
        }
        ReadRequest::PluginEvents {
            kinds,
            after,
            limit,
        } => {
            if kinds.is_empty() {
                return Ok(ReadResponse::PluginEvents(Vec::new()));
            }
            let sql_limit = read_limit(limit)?;
            if sql_limit == Some(0) {
                return Ok(ReadResponse::PluginEvents(Vec::new()));
            }
            let mut unique_kinds: Vec<&str> = kinds.iter().map(|kind| kind.as_str()).collect();
            unique_kinds.sort_unstable();
            unique_kinds.dedup();
            // Query each kind individually in ascending `seq` order so both
            // SQLite and PostgreSQL seek `events_kind_seq(space_id, kind, seq)`
            // directly and bound work to O(kinds.len() * limit).
            let mut events = Vec::new();
            for kind in unique_kinds {
                let mut q = exec.sql();
                q.push(EVENTS)
                    .push(" WHERE ")
                    .where_space()
                    .push("kind = ")
                    .bind(kind)
                    .push(" AND seq > ")
                    .bind(after.as_i64())
                    .push(" ORDER BY seq ASC");
                if let Some(limit) = sql_limit {
                    q.push(" LIMIT ").bind(limit);
                }
                for row in exec.fetch_all(q).await? {
                    if let Some(event) = event_from_row(&row)? {
                        events.push(event);
                    }
                }
            }
            Ok(ReadResponse::PluginEvents(ordered_events(events, limit)))
        }
        ReadRequest::SearchMessages(search) => Ok(ReadResponse::SearchMessages(
            search_messages(exec, search).await?,
        )),
        ReadRequest::SearchFiles(search) => {
            Ok(ReadResponse::SearchFiles(search_files(exec, search).await?))
        }
        ReadRequest::SearchConversationHistory(request) => Ok(ReadResponse::Messages(
            search_conversation_history(exec, request).await?,
        )),
        ReadRequest::ReadConversationWindow(request) => Ok(ReadResponse::Messages(
            read_conversation_window(exec, request).await?,
        )),
        ReadRequest::GroupThreadActivity(request) => Ok(ReadResponse::ThreadActivity(
            read_group_thread_activity(exec, request).await?,
        )),
        ReadRequest::HistorySnapshot(request) => Ok(ReadResponse::HistorySnapshot(
            read_history_snapshot(exec, request, &mut || Box::pin(async {})).await?,
        )),
        ReadRequest::BotReplied(query) => Ok(ReadResponse::BotReplied(
            read_bot_replied_since(exec, query).await?,
        )),
        ReadRequest::HandoffCount(request) => Ok(ReadResponse::HandoffCount(
            read_handoff_count(exec, request).await?,
        )),
        ReadRequest::StandingHistory { work, limit } => Ok(ReadResponse::StandingHistory(
            read_standing_history(exec, work, limit).await?,
        )),
        ReadRequest::StandingBaseline(request) => Ok(ReadResponse::StandingBaseline(
            read_standing_baseline(exec, request).await?,
        )),
        ReadRequest::PushNotifications(request) => Ok(ReadResponse::PushNotifications(
            read_push_notifications(exec, request).await?,
        )),
        ReadRequest::PendingDeliveries(deliveries) => Ok(ReadResponse::PendingDeliveries(
            read_pending_deliveries(exec, deliveries).await?,
        )),
        ReadRequest::LaneRuns(query) => {
            Ok(ReadResponse::LaneRuns(read_lane_runs(exec, query).await?))
        }
        ReadRequest::ActiveSubagentRuns { bot } => Ok(ReadResponse::ActiveSubagentRuns(
            read_active_subagent_runs(exec, bot).await?,
        )),
        ReadRequest::DeliveryContext(query) => Ok(ReadResponse::DeliveryContext(
            read_delivery_context(exec, query).await?,
        )),
        ReadRequest::QueuePlace(query) => Ok(ReadResponse::QueuePlace(
            read_queue_place(exec, query).await?,
        )),
        ReadRequest::ActiveTaskForRun { run } => Ok(ReadResponse::ActiveTaskForRun(
            read_active_task_for_run(exec, run).await?,
        )),
        ReadRequest::SteerMessages { chat, message_ids } => Ok(ReadResponse::SteerMessages(
            read_steer_messages(exec, chat, message_ids).await?,
        )),
        ReadRequest::StandingActiveRuns { work } => Ok(ReadResponse::StandingActiveRuns(
            read_standing_active_runs(exec, work).await?,
        )),
        ReadRequest::StandingOccurrence { work, scheduled_at } => {
            Ok(ReadResponse::StandingOccurrence(Box::new(
                read_standing_occurrence(exec, work, scheduled_at).await?,
            )))
        }
        ReadRequest::StandingHandledOccurrences { work, from, until } => {
            Ok(ReadResponse::StandingHandledOccurrences(
                read_standing_handled_occurrences(exec, work, from, until).await?,
            ))
        }
        ReadRequest::StandingUnfiredChecks => Ok(ReadResponse::StandingUnfiredChecks(
            read_standing_unfired_checks(exec).await?,
        )),
        ReadRequest::StandingAdmissionsInWindow {
            since,
            until,
            excluded,
        } => Ok(ReadResponse::StandingAdmissions(
            read_standing_admissions_in_window(exec, since, until, excluded).await?,
        )),
        ReadRequest::WakeupHydration(request) => Ok(ReadResponse::WakeupHydration(Box::new(
            read_wakeup_hydration(exec, request).await?,
        ))),
        ReadRequest::Thread { group, thread } => Ok(ReadResponse::Thread(Box::new(
            read_thread(exec, group, thread).await?,
        ))),
        ReadRequest::FilesInScope { chat, file_ids } => Ok(ReadResponse::FilesInScope(
            read_files_in_scope(exec, chat, file_ids).await?,
        )),
        ReadRequest::Compaction { chat, thread, bot } => Ok(ReadResponse::Compaction(Box::new(
            read_compaction(exec, chat, thread, bot).await?,
        ))),
        ReadRequest::Questions { chat } => Ok(ReadResponse::Questions(
            read_questions_in(exec, chat).await?,
        )),
        ReadRequest::Question { question } => Ok(ReadResponse::Question(Box::new(
            read_question(exec, question).await?,
        ))),
        ReadRequest::Approval { approval } => Ok(ReadResponse::Approval(Box::new(
            read_approval(exec, approval).await?,
        ))),
        ReadRequest::BotAffectedGroups { bot } => Ok(ReadResponse::BotAffectedGroups(
            read_bot_affected_groups(exec, bot).await?,
        )),
        ReadRequest::CompletionTasks { run } => Ok(ReadResponse::CompletionTasks(
            read_completion_tasks(exec, run).await?,
        )),
        ReadRequest::PendingQuestionIds { chat } => {
            let mut q = exec.sql();
            q.push("SELECT question_id FROM questions")
                .indexed_by("questions_pending")
                .push(" WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(chat)
                .push(" AND decision_json IS NULL AND expired = 0 AND closed = 0");
            let rows = exec.fetch_all(q).await?;
            let ids = rows
                .into_iter()
                .map(|row| required_id(row.col_str(0)?))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::PendingQuestionIds(ids))
        }
        ReadRequest::ActiveRunCount { bot } => {
            let mut q = exec.sql();
            q.push("SELECT COUNT(*) FROM runs")
                .indexed_by("runs_active_bot")
                .push(" WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(bot)
                .push(" AND subagent IS NULL AND status IN ('queued', 'running')");
            Ok(ReadResponse::ActiveRunCount(total(
                exec.fetch_i64(q).await?,
            )?))
        }
        ReadRequest::TaskForThread { group, thread } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(TASK_COLUMNS)
                .push(" FROM tasks")
                .indexed_by("tasks_group_thread")
                .push(" WHERE ")
                .where_space()
                .push("group_id = ")
                .bind(group)
                .push(" AND thread_id = ")
                .bind(thread)
                .push(" LIMIT 1");
            let view = exec
                .fetch_optional(q)
                .await?
                .as_ref()
                .map(|row| TaskRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::Task(Box::new(view)))
        }
        ReadRequest::TaskForActiveRun { run } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(TASK_COLUMNS)
                .push(" FROM tasks")
                .indexed_by("tasks_active_run")
                .push(" WHERE ")
                .where_space()
                .push("active_run_id = ")
                .bind(run)
                .push(" LIMIT 1");
            let view = exec
                .fetch_optional(q)
                .await?
                .as_ref()
                .map(|row| TaskRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::Task(Box::new(view)))
        }
        ReadRequest::TasksByIds { ids } => {
            let ids = sorted_unique_ids(ids);
            let mut tasks = Vec::new();
            for chunk in batch_chunks(exec.dialect(), &ids) {
                let id_strs = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(TASK_COLUMNS)
                    .push(" FROM tasks WHERE ")
                    .where_space()
                    .push("task_id ")
                    .in_strings(&id_strs)
                    .push(" ORDER BY task_id ASC");
                for row in exec.fetch_all(q).await? {
                    tasks.push(TaskRow::from_db_row(&row)?.into_view()?);
                }
            }
            Ok(ReadResponse::Tasks(tasks))
        }
        ReadRequest::TasksForActiveRuns { runs } => {
            let runs = sorted_unique_ids(runs);
            let mut tasks = Vec::new();
            for chunk in batch_chunks(exec.dialect(), &runs) {
                let run_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(TASK_COLUMNS)
                    .push(" FROM tasks WHERE ")
                    .where_space()
                    .push("active_run_id ")
                    .in_strings(&run_ids);
                for row in exec.fetch_all(q).await? {
                    tasks.push(TaskRow::from_db_row(&row)?.into_view()?);
                }
            }
            Ok(ReadResponse::Tasks(tasks))
        }
        ReadRequest::TasksForThreads { pairs } => {
            let mut unique = pairs;
            unique.sort_unstable();
            unique.dedup();
            let mut tasks = Vec::new();
            for chunk in unique.chunks(PRELOAD_PAIR_CHUNK) {
                let mut q = exec.sql();
                q.non_persistent()
                    .push("SELECT ")
                    .push(TASK_COLUMNS)
                    .push(" FROM tasks WHERE ")
                    .where_space()
                    .push("(group_id, thread_id) IN (");
                for (index, (group, thread)) in chunk.iter().enumerate() {
                    if index > 0 {
                        q.push(", ");
                    }
                    q.push("(").bind(*group).push(", ").bind(*thread).push(")");
                }
                q.push(")");
                for row in exec.fetch_all(q).await? {
                    tasks.push(TaskRow::from_db_row(&row)?.into_view()?);
                }
            }
            Ok(ReadResponse::Tasks(tasks))
        }
        ReadRequest::BoundTasks { group, claimed_by } => {
            let mut q = exec.sql();
            q.push("SELECT ").push(TASK_COLUMNS).push(" FROM tasks");
            if claimed_by.is_some() || group.is_none() {
                q.indexed_by("tasks_bound");
            }
            q.push(" WHERE ")
                .where_space()
                .push("state IN ('claimed', 'blocked')");
            if let Some(group) = group {
                q.push(" AND group_id = ").bind(group);
            }
            if let Some(claimed_by) = claimed_by {
                q.push(" AND claimed_by_id = ").bind(claimed_by);
            }
            q.push(" ORDER BY task_id ASC");
            let tasks = exec
                .fetch_all(q)
                .await?
                .iter()
                .map(|row| TaskRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::Tasks(tasks))
        }
        ReadRequest::TasksByAssignee { bot } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(TASK_COLUMNS)
                .push(" FROM tasks")
                .indexed_by("tasks_assignee")
                .push(" WHERE ")
                .where_space()
                .push("assignee_id = ")
                .bind(bot)
                .push(" ORDER BY task_id ASC");
            let tasks = exec
                .fetch_all(q)
                .await?
                .iter()
                .map(|row| TaskRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::Tasks(tasks))
        }
        ReadRequest::TaskStateCounts { groups } => {
            let groups = sorted_unique_ids(groups);
            let mut counts: HashMap<Id, HashMap<TaskState, usize>> = HashMap::new();
            for chunk in batch_chunks(exec.dialect(), &groups) {
                let group_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT group_id, state, COUNT(*) AS count FROM tasks WHERE ")
                    .where_space()
                    .push("group_id ")
                    .in_strings(&group_ids)
                    .push(" GROUP BY group_id, state");
                for row in exec.fetch_all(q).await? {
                    let group = required_id(row.get_str("group_id")?)?;
                    let state: TaskState = scalar(row.get_str("state")?)?;
                    let count = usize::try_from(row.get_i64("count")?)
                        .map_err(|_| corrupt("projected Task count is negative"))?;
                    counts.entry(group).or_default().insert(state, count);
                }
            }
            Ok(ReadResponse::TaskStateCounts(counts))
        }
        ReadRequest::WaitingDependents {
            group,
            completed_task,
        } => Ok(ReadResponse::Tasks(
            read_waiting_dependents(exec, group, completed_task).await?,
        )),
        ReadRequest::PendingApprovals {
            chat,
            with_expiry_only,
        } => {
            let mut q = exec.sql();
            q.push("SELECT card_json FROM approvals")
                .indexed_by("approvals_pending")
                .push(" WHERE ")
                .where_space()
                .push("decided IS NULL AND expired = 0");
            if let Some(chat) = chat {
                q.push(" AND chat_id = ").bind(chat);
            }
            if with_expiry_only {
                q.push(" AND expires_at IS NOT NULL");
            }
            q.push(" ORDER BY seq ASC");
            let approvals = exec
                .fetch_all(q)
                .await?
                .into_iter()
                .map(|row| decode_approval_card(&row.col_str(0)?))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::Approvals(approvals))
        }
        ReadRequest::ApprovalsForRun { run } => {
            let mut q = exec.sql();
            q.push("SELECT card_json FROM approvals")
                .indexed_by("approvals_run")
                .push(" WHERE ")
                .where_space()
                .push("run_id = ")
                .bind(run)
                .push(" ORDER BY seq ASC");
            let approvals = exec
                .fetch_all(q)
                .await?
                .into_iter()
                .map(|row| decode_approval_card(&row.col_str(0)?))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::Approvals(approvals))
        }
        ReadRequest::LegacyComputerMcpApprovals => {
            let mut q = exec.sql();
            q.push("SELECT card_json FROM approvals")
                .push(" WHERE ")
                .where_space()
                .push("decided = 1 AND summary LIKE 'computer:%'")
                .push(" ORDER BY seq ASC");
            let approvals = exec
                .fetch_all(q)
                .await?
                .into_iter()
                .map(|row| decode_approval_card(&row.col_str(0)?))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::Approvals(approvals))
        }
        ReadRequest::ApprovalForAction { run, action } => {
            let mut q = exec.sql();
            q.push("SELECT card_json FROM approvals")
                .indexed_by("approvals_run")
                .push(" WHERE ")
                .where_space()
                .push("run_id = ")
                .bind(run)
                .push(" AND action_id = ")
                .bind(action)
                .push(" ORDER BY seq DESC LIMIT 1");
            let approval = exec
                .fetch_opt_str(q)
                .await?
                .map(|json| decode_approval_card(&json))
                .transpose()?;
            Ok(ReadResponse::Approval(Box::new(approval)))
        }
        ReadRequest::LatestApprovalsForRuns { runs } => {
            let runs = sorted_unique_ids(runs);
            let mut by_run = HashMap::new();
            for chunk in batch_chunks(exec.dialect(), &runs) {
                let run_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT run_id, card_json FROM approvals WHERE ")
                    .where_space()
                    .push("run_id ")
                    .in_strings(&run_ids)
                    .push(" ORDER BY seq DESC");
                for row in exec.fetch_all(q).await? {
                    let run_id = required_id(row.col_str(0)?)?;
                    if let std::collections::hash_map::Entry::Vacant(entry) = by_run.entry(run_id) {
                        entry.insert(decode_approval_card(&row.col_str(1)?)?);
                    }
                }
            }
            Ok(ReadResponse::ApprovalsByRun(by_run))
        }
        ReadRequest::PagesByChat { chat, after, limit } => Ok(ReadResponse::PageWindow(
            read_page_window(exec, PageScope::Chat(chat), after, limit).await?,
        )),
        ReadRequest::PagesByOwner {
            owner,
            after,
            limit,
        } => Ok(ReadResponse::PageWindow(
            read_page_window(exec, PageScope::Owner(owner), after, limit).await?,
        )),
        ReadRequest::PagesByBot { bot, after, limit } => Ok(ReadResponse::PageWindow(
            read_page_window(exec, PageScope::Bot(bot), after, limit).await?,
        )),
        ReadRequest::BotMemories { bot, active_only } => {
            let batch = read_batch_rows()?;
            let mut memories = Vec::new();
            let mut after: Option<i64> = None;
            loop {
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(MEMORY_COLUMNS)
                    .push(" FROM memories")
                    .indexed_by(if active_only {
                        "memories_bot_active_seq"
                    } else {
                        "memories_bot_seq"
                    })
                    .push(" WHERE ")
                    .where_space()
                    .push("bot_id = ")
                    .bind(bot);
                if active_only {
                    q.push(" AND superseded = 0");
                }
                if let Some(after) = after {
                    q.push(" AND seq > ").bind(after);
                }
                q.push(" ORDER BY seq ASC LIMIT ").bind(batch);
                let rows = exec.fetch_all(q).await?;
                let count = rows.len();
                for row in &rows {
                    memories.push(MemoryRow::from_db_row(row)?.into_view()?);
                }
                if let Some(last) = rows.last() {
                    after = Some(last.get_i64("seq")?);
                }
                if count < READ_BATCH_ROWS {
                    break;
                }
            }
            Ok(ReadResponse::Memories(memories))
        }
        ReadRequest::Memory { memory } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(MEMORY_COLUMNS)
                .push(" FROM memories WHERE ")
                .where_space()
                .push("memory_id = ")
                .bind(memory)
                .push(" LIMIT 1");
            let view = exec
                .fetch_optional(q)
                .await?
                .as_ref()
                .map(|row| MemoryRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::Memory(Box::new(view)))
        }
        ReadRequest::VaultRequest { request } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(VAULT_REQUEST_COLUMNS)
                .push(" FROM vault_requests WHERE ")
                .where_space()
                .push("request_id = ")
                .bind(request)
                .push(" LIMIT 1");
            let view = exec
                .fetch_optional(q)
                .await?
                .as_ref()
                .map(|row| VaultRequestRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::VaultRequest(Box::new(view)))
        }
        ReadRequest::VaultRequestsInChat { acting, chat } => {
            let batch = read_batch_rows()?;
            let mut requests = Vec::new();
            let mut after: Option<i64> = None;
            loop {
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(VAULT_REQUEST_COLUMNS)
                    .push(" FROM vault_requests")
                    .indexed_by("vault_requests_acting_chat_seq")
                    .push(" WHERE ")
                    .where_space()
                    .push("acting_id = ")
                    .bind(acting)
                    .push(" AND chat_id = ")
                    .bind(chat);
                if let Some(after) = after {
                    q.push(" AND seq > ").bind(after);
                }
                q.push(" ORDER BY seq ASC LIMIT ").bind(batch);
                let rows = exec.fetch_all(q).await?;
                let count = rows.len();
                for row in &rows {
                    requests.push(VaultRequestRow::from_db_row(row)?.into_view()?);
                }
                if let Some(last) = rows.last() {
                    after = Some(last.get_i64("seq")?);
                }
                if count < READ_BATCH_ROWS {
                    break;
                }
            }
            Ok(ReadResponse::VaultRequests(requests))
        }
        ReadRequest::PendingVaultRequests {
            acting,
            chat,
            with_expiry_only,
        } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(VAULT_REQUEST_COLUMNS)
                .push(" FROM vault_requests")
                .indexed_by("vault_requests_pending")
                .push(" WHERE ")
                .where_space()
                .push(
                    "saved = 0 AND declined = 0 AND expired = 0 AND answered = 0 \
                     AND granted_entry_id IS NULL",
                );
            if let Some(acting) = acting {
                q.push(" AND acting_id = ").bind(acting);
            }
            if let Some(chat) = chat {
                q.push(" AND chat_id = ").bind(chat);
            }
            if with_expiry_only {
                q.push(" AND expires_at IS NOT NULL");
            }
            q.push(" ORDER BY seq ASC");
            let requests = exec
                .fetch_all(q)
                .await?
                .iter()
                .map(|row| VaultRequestRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::VaultRequests(requests))
        }
        ReadRequest::VaultRequestsForRuns { runs } => {
            let runs = sorted_unique_ids(runs);
            let chunks: Vec<_> = batch_chunks(exec.dialect(), &runs).collect();
            let single_chunk = chunks.len() <= 1;
            let mut requests = Vec::new();
            for chunk in chunks {
                let run_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(VAULT_REQUEST_COLUMNS)
                    .push(" FROM vault_requests WHERE ")
                    .where_space()
                    .push("run_id ")
                    .in_strings(&run_ids)
                    .push(" ORDER BY seq ASC");
                for row in exec.fetch_all(q).await? {
                    requests.push(VaultRequestRow::from_db_row(&row)?.into_view()?);
                }
            }
            if !single_chunk {
                requests.sort_by_key(|req| req.seq);
            }
            Ok(ReadResponse::VaultRequests(requests))
        }
        ReadRequest::VaultUsesOnComputer { computer } => {
            let batch = read_batch_rows()?;
            let mut entries = Vec::new();
            let mut after: Option<String> = None;
            loop {
                let mut q = exec.sql();
                q.push("SELECT entry_id FROM vault_uses")
                    .indexed_by("vault_uses_computer")
                    .push(" WHERE ")
                    .where_space()
                    .push("computer_id = ")
                    .bind(computer);
                if let Some(after) = &after {
                    q.push(" AND entry_id > ").bind(after.clone());
                }
                q.push(" ORDER BY entry_id ASC LIMIT ").bind(batch);
                let rows = exec.fetch_all(q).await?;
                let count = rows.len();
                for row in &rows {
                    entries.push(required_id(row.col_str(0)?)?);
                }
                if let Some(last) = rows.last() {
                    after = Some(last.col_str(0)?);
                }
                if count < READ_BATCH_ROWS {
                    break;
                }
            }
            Ok(ReadResponse::VaultUses(entries))
        }
        ReadRequest::RunStatusCounts => Ok(ReadResponse::RunStatusCounts(
            read_run_status_counts(exec).await?,
        )),
        ReadRequest::Metrics => Ok(ReadResponse::Metrics(read_metrics(exec).await?)),
    }
}

/// Reads only the projection rows needed to route one record page.
pub async fn read_routing(exec: &mut DbExec<'_>, ids: &RoutingIds) -> Result<Routing, StoreError> {
    let mut routing = Routing::default();

    for chunk in batch_chunks(exec.dialect(), &ids.runs) {
        let run_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push(
            "SELECT run_id, chat_id, acting_id, message_id, subagent_title, thread_id, computer_id \
             FROM runs WHERE ",
        )
        .where_space()
        .push("run_id ")
        .in_strings(&run_ids);
        for row in exec.fetch_all(q).await? {
            let run = required_id(row.get_str("run_id")?)?;
            let thread_id = row.get_opt_str("thread_id")?;
            routing.runs.insert(
                run,
                RunRouting {
                    chat: required_id(row.get_str("chat_id")?)?,
                    acting: required_id(row.get_str("acting_id")?)?,
                    computer: parse_id(row.get_opt_str("computer_id")?)?,
                    message: required_id(row.get_str("message_id")?)?,
                    subagent_title: row.get_opt_str("subagent_title")?,
                    thread_id: thread_id
                        .map(|text| text.parse().map_err(|_| corrupt("thread_id is not a UUID")))
                        .transpose()?,
                },
            );
        }
    }

    for chunk in batch_chunks(exec.dialect(), &ids.approvals) {
        let approval_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT approval_id, chat_id, run_id FROM approvals WHERE ")
            .where_space()
            .push("approval_id ")
            .in_strings(&approval_ids);
        for row in exec.fetch_all(q).await? {
            let approval = required_id(row.get_str("approval_id")?)?;
            routing.approvals.insert(
                approval,
                ApprovalRouting {
                    chat: required_id(row.get_str("chat_id")?)?,
                    run: required_id(row.get_str("run_id")?)?,
                },
            );
        }
    }

    for chunk in batch_chunks(exec.dialect(), &ids.tasks) {
        let task_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT task_id, group_id FROM tasks WHERE ")
            .where_space()
            .push("task_id ")
            .in_strings(&task_ids);
        for row in exec.fetch_all(q).await? {
            let task = required_id(row.get_str("task_id")?)?;
            routing.tasks.insert(
                task,
                TaskRouting {
                    group: required_id(row.get_str("group_id")?)?,
                },
            );
        }
    }

    for chunk in batch_chunks(exec.dialect(), &ids.pages) {
        let page_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT page_id, owner_id, access, chat_id, read_only FROM pages WHERE ")
            .where_space()
            .push("page_id ")
            .in_strings(&page_ids);
        for row in exec.fetch_all(q).await? {
            let page = required_id(row.get_str("page_id")?)?;
            let access = row.get_str("access")?;
            let access = serde_json::from_str::<PageAccess>(&access)
                .map_err(|_| corrupt("page access is not valid JSON"))?;
            let read_only = match row.get_int("read_only")? {
                0 => false,
                1 => true,
                _ => return Err(corrupt("page read_only is not boolean")),
            };
            routing.pages.insert(
                page,
                PageRouting {
                    owner: required_id(row.get_str("owner_id")?)?,
                    access,
                    chat: required_id(row.get_str("chat_id")?)?,
                    read_only,
                },
            );
        }
    }

    for chunk in batch_chunks(exec.dialect(), &ids.vault_requests) {
        let request_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT request_id, chat_id, run_id, acting_id FROM vault_requests WHERE ")
            .where_space()
            .push("request_id ")
            .in_strings(&request_ids);
        for row in exec.fetch_all(q).await? {
            let request = required_id(row.get_str("request_id")?)?;
            routing.vault_requests.insert(
                request,
                VaultRequestRouting {
                    chat: required_id(row.get_str("chat_id")?)?,
                    run: required_id(row.get_str("run_id")?)?,
                    acting: required_id(row.get_str("acting_id")?)?,
                },
            );
        }
    }

    Ok(routing)
}

/// Returns the current prompt and its author for one Standing Work.
pub async fn read_standing_prompt_source(
    exec: &mut DbExec<'_>,
    work: Id,
) -> Result<Option<(String, Id)>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT data, acting FROM events WHERE ")
        .where_space()
        .push("kind IN (")
        .bind(EventKind::StandingWorkAdded.as_str())
        .push(", ")
        .bind(EventKind::StandingWorkUpdated.as_str())
        .push(") AND ")
        .json_text_field("data", "work")
        .push(" = ")
        .bind(work)
        .push(" AND ")
        .json_text_field("data", "prompt")
        .push(" IS NOT NULL ORDER BY seq DESC LIMIT 1");
    let Some(row) = exec.fetch_optional(q).await? else {
        return Ok(None);
    };
    let data = row.get_str("data")?;
    let acting = row.get_opt_str("acting")?;
    let prompt = serde_json::from_str::<serde_json::Value>(&data)
        .ok()
        .and_then(|data| {
            data.get("prompt")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .ok_or_else(|| corrupt("a Standing Work event has no prompt"))?;
    let author = acting
        .ok_or_else(|| corrupt("a Standing Work prompt has no author"))?
        .parse::<Id>()
        .map_err(|_| corrupt("a Standing Work prompt author is not an id"))?;
    Ok(Some((prompt, author)))
}

/// Reads one event page, filtering out unknown presentation-class rows.
///
/// Reads the physical event page BEFORE checking `meta.floor_seq` so that
/// under PostgreSQL `READ COMMITTED`, if a concurrent retention pass commits
/// `TX 1: meta.floor_seq = candidate` followed by `TX 2: DELETE <= candidate`,
/// any read that could miss a pruned row is guaranteed to observe
/// `floor_seq > cursor` and fail closed with [`StoreError::CursorExpired`].
pub async fn read_events_from(
    exec: &mut DbExec<'_>,
    cursor: Seq,
    limit: usize,
) -> Result<EventPage, StoreError> {
    let page = read_raw_events_from(exec, cursor, limit).await?;
    let floor_seq = super::auxiliary::read_floor_seq(exec).await?;
    if cursor < floor_seq {
        return Err(StoreError::CursorExpired { cursor, floor_seq });
    }
    Ok(EventPage {
        events: page
            .events
            .into_iter()
            .filter_map(|raw| raw.event)
            .collect(),
        next: page.next,
    })
}

/// Reads every physical record row, retaining unknown presentation kinds as
/// `None` so rebuild can validate sequence continuity before skipping them.
pub async fn read_raw_events_from(
    exec: &mut DbExec<'_>,
    cursor: Seq,
    limit: usize,
) -> Result<RawEventPage, StoreError> {
    let limit = i64::try_from(limit.max(1)).unwrap_or(i64::MAX);
    let mut q = exec.sql();
    q.push(EVENTS)
        .push(" WHERE ")
        .where_space()
        .push("seq > ")
        .bind(cursor.as_i64())
        .push(" ORDER BY seq LIMIT ")
        .bind(limit);
    let rows = exec.fetch_all(q).await?;

    let mut events = Vec::with_capacity(rows.len());
    let mut next = cursor;
    for row in &rows {
        let seq = Seq::from_i64(row.get_i64("seq")?).ok_or_else(|| corrupt("negative seq"))?;
        let event = event_from_row(row)?;
        events.push(RawEvent { seq, event });
        next = seq;
    }

    Ok(RawEventPage { events, next })
}

/// Reads one commit batch's preloaded historical rows, cascade Run scopes, and
/// watermark inside the caller's repeatable-read snapshot transaction.
pub async fn read_preload(
    exec: &mut DbExec<'_>,
    request: PreloadRequest,
) -> Result<PreloadBatch, PreloadError> {
    read_preload_inner(exec, request)
        .await
        .map_err(PreloadError::from)
}

/// Reads one batch's preloaded historical rows without requiring a finalized
/// `projection_seq` trust marker.
///
/// Reserved for exclusive write-locked projection rebuild and incremental
/// catch-up loops, which write their own batches and keep Hot state to active
/// Runs and pending or active-Run Questions between pages while
/// `projection_seq` is absent or advancing.
pub async fn read_preload_unchecked(
    exec: &mut DbExec<'_>,
    request: PreloadRequest,
) -> Result<PreloadBatch, StoreError> {
    let watermark = request.expected_seq;
    if !request.needs_projection_read() {
        return Ok(PreloadBatch::empty_for_request(watermark, request));
    }
    read_preload_rows(exec, request, watermark).await
}

async fn read_preload_inner(
    exec: &mut DbExec<'_>,
    request: PreloadRequest,
) -> Result<PreloadBatch, PreloadReadError> {
    let expected_seq = request.expected_seq;
    let mut marker_q = exec.sql();
    marker_q
        .push("SELECT key, value FROM meta WHERE ")
        .where_space()
        .push("key IN ('projection_seq', 'hot_state_manifest_version')");
    let mut cursor = None;
    let mut manifest = None;
    for row in exec.fetch_all(marker_q).await? {
        let key = row.get_str("key")?;
        let value = row.get_str("value")?;
        match key.as_str() {
            "projection_seq" => cursor = Some(value),
            "hot_state_manifest_version" => manifest = Some(value),
            _ => unreachable!("marker query returned an unknown key"),
        }
    }
    let watermark = projection_snapshot(cursor.as_deref(), manifest.as_deref())?;
    if watermark != expected_seq {
        return Ok(PreloadBatch::stale(watermark, request.read_set));
    }
    read_preload_rows(exec, request, watermark)
        .await
        .map_err(PreloadReadError::from)
}

async fn read_preload_rows(
    exec: &mut DbExec<'_>,
    mut request: PreloadRequest,
    watermark: Seq,
) -> Result<PreloadBatch, StoreError> {
    let mut files: HashMap<(Id, Id), FileView> = HashMap::new();
    let pairs = requested_pairs(&request);
    for chunk in pairs.chunks(PRELOAD_PAIR_CHUNK) {
        let mut q = exec.sql();
        q.non_persistent()
            .push("SELECT ")
            .push(FILE_COLUMNS)
            .push(" FROM file_scopes WHERE ")
            .where_space()
            .push("(chat_id, file_id) IN (");
        for (index, (file, chat)) in chunk.iter().enumerate() {
            if index > 0 {
                q.push(", ");
            }
            q.push("(").bind(*chat).push(", ").bind(*file).push(")");
        }
        q.push(")");
        for row in exec.fetch_all(q).await? {
            let file = FileRow::from_db_row(&row)?.into_view()?;
            files.insert((file.id, file.chat), file);
        }
    }
    let scopes: Vec<Id> = request.file_scopes.iter().copied().collect();
    for chunk in scopes.chunks(PRELOAD_CHUNK) {
        let chat_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(FILE_COLUMNS)
            .push(" FROM file_scopes WHERE ")
            .where_space()
            .push("chat_id ")
            .in_strings(&chat_ids)
            .push(" ORDER BY seq ASC, file_id ASC");
        for row in exec.fetch_all(q).await? {
            let file = FileRow::from_db_row(&row)?.into_view()?;
            files.insert((file.id, file.chat), file);
        }
    }

    // The same snapshot names the Runs each cascade scope deletes, and which
    // of them are still active, with the predicate the projection and entity
    // writers apply.
    let mut run_ids: BTreeMap<RunScope, BTreeSet<Id>> = BTreeMap::new();
    let mut active_run_ids: BTreeMap<RunScope, BTreeSet<Id>> = BTreeMap::new();
    for scope in &request.run_scopes {
        let mut ids = BTreeSet::new();
        let mut active = BTreeSet::new();
        let chats: &[Id] = match scope {
            RunScope::Bot { bot, chats } => {
                let mut q = exec.sql();
                q.push("SELECT run_id, (status IN (")
                    .push(ACTIVE_RUN_STATUSES)
                    .push(")) AS active FROM runs WHERE ")
                    .where_space()
                    .push("bot_id = ")
                    .bind(*bot);
                for row in exec.fetch_all(q).await? {
                    let run = required_id(row.get_str("run_id")?)?;
                    if row.get_bool("active")? {
                        active.insert(run);
                    }
                    ids.insert(run);
                }
                chats
            }
            RunScope::Chats(chats) => chats,
        };
        for chunk in chats.chunks(PRELOAD_CHUNK) {
            let chat_ids = id_strings(chunk);
            let mut q = exec.sql();
            q.push("SELECT run_id FROM runs WHERE ")
                .where_space()
                .push("chat_id ")
                .in_strings(&chat_ids);
            for row in exec.fetch_all(q).await? {
                ids.insert(required_id(row.get_str("run_id")?)?);
            }
        }
        run_ids.entry(scope.clone()).or_default().extend(ids);
        if matches!(scope, RunScope::Bot { .. }) {
            active_run_ids
                .entry(scope.clone())
                .or_default()
                .extend(active);
        }
    }

    // Load requested Vault requests first so their Run IDs chase into
    // `all_sql_runs` and `tasks_by_active_run` inside the same snapshot.
    let mut vault_requests: HashMap<Id, VaultRequestView> = HashMap::new();
    let mut all_sql_runs = request.sql_runs.clone();
    let mut tasks_by_active_run = request.sql_tasks_by_active_run.clone();
    tasks_by_active_run.extend(request.chase_run_task_unlocks.iter().copied());
    let vault_req_list: Vec<Id> = request.sql_vault_requests.iter().copied().collect();
    for chunk in vault_req_list.chunks(PRELOAD_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(VAULT_REQUEST_COLUMNS)
            .push(" FROM vault_requests WHERE ")
            .where_space()
            .push("request_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = VaultRequestRow::from_db_row(&row)?.into_view()?;
            request.read_set.insert_vault_request(view.request);
            request.read_set.insert_run(view.run);
            all_sql_runs.insert(view.run);
            tasks_by_active_run.insert(view.run);
            vault_requests.insert(view.request, view);
        }
    }
    for (run_id, step, call_id) in &request.sql_vault_requests_by_call {
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(VAULT_REQUEST_COLUMNS)
            .push(" FROM vault_requests")
            .indexed_by("vault_requests_run_call")
            .push(" WHERE ")
            .where_space()
            .push("run_id = ")
            .bind(*run_id)
            .push(" AND step = ")
            .bind(i64::from(*step))
            .push(" AND call_id = ")
            .bind(call_id.as_str());
        for row in exec.fetch_all(q).await? {
            let view = VaultRequestRow::from_db_row(&row)?.into_view()?;
            request.read_set.insert_vault_request(view.request);
            request.read_set.insert_run(view.run);
            all_sql_runs.insert(view.run);
            tasks_by_active_run.insert(view.run);
            vault_requests.insert(view.request, view);
        }
    }

    // Load requested terminal Runs + their Actions, then chase anchor Messages /
    // Standing Work IDs / steer Messages in the same repeatable-read snapshot.
    all_sql_runs.extend(request.chase_run_messages.iter().copied());
    all_sql_runs.extend(request.chase_run_standing.iter().copied());
    all_sql_runs.extend(request.chase_steer_messages.iter().map(|(run, _)| *run));
    let mut runs: HashMap<Id, RunView> = HashMap::new();
    let run_id_list: Vec<Id> = all_sql_runs.into_iter().collect();
    for chunk in run_id_list.chunks(PRELOAD_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(RUN_DETAIL_COLUMNS)
            .push(" FROM runs WHERE ")
            .where_space()
            .push("run_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = RunRow::from_db_row(&row)?.into_view()?;
            runs.insert(view.id, view);
        }
    }
    if !runs.is_empty() {
        let found_runs: Vec<Id> = runs.keys().copied().collect();
        for chunk in found_runs.chunks(PRELOAD_CHUNK) {
            let ids = id_strings(chunk);
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(ACTION_COLUMNS)
                .push(" FROM run_actions WHERE ")
                .where_space()
                .push("run_id ")
                .in_strings(&ids)
                .push(" ORDER BY step ASC, seq ASC, action_id ASC");
            for row in exec.fetch_all(q).await? {
                let action_row = ActionRow::from_db_row(&row)?;
                let run_id = required_id(action_row.run_id.clone())?;
                let action = action_row.into_view()?;
                if let Some(run) = runs.get_mut(&run_id)
                    && !run.actions.iter().any(|existing| existing.id == action.id)
                {
                    run.actions.push(action);
                }
            }
        }
    }

    let mut message_pairs = request.sql_messages.clone();
    let mut standing_firing_runs = request.sql_standing_firing_runs.clone();
    let mut group_threads_to_load = request.sql_group_threads.clone();
    let mut chase_group_thread_messages = request.chase_group_thread_messages.clone();
    for run_id in &request.chase_run_messages {
        if let Some(run) = runs.get(run_id) {
            message_pairs.insert((run.message, run.chat));
            request.read_set.insert_message(run.message, run.chat);
            if let Some(thread) = run.thread_id {
                group_threads_to_load.insert((run.chat, thread));
                request.read_set.insert_group_thread(run.chat, thread);
            }
            chase_group_thread_messages.insert((run.chat, run.message));
        }
    }
    for run_id in &request.chase_run_standing {
        if let Some(run) = runs.get(run_id)
            && let Some(work) = run.standing_work
        {
            standing_firing_runs.insert((work, run.id));
            request.read_set.insert_standing_firings(work);
        }
    }
    for (run_id, msg_id) in &request.chase_steer_messages {
        if let Some(run) = runs.get(run_id) {
            message_pairs.insert((*msg_id, run.chat));
            request.read_set.insert_message(*msg_id, run.chat);
        }
    }

    // Load requested Messages by (chat, message_id) and (chat, up_to_seq)
    // directly from `messages`.
    let mut messages_by_key: HashMap<(Id, Seq), MessageView> = HashMap::new();
    let msg_pair_list: Vec<(Id, Id)> = message_pairs.iter().copied().collect();
    for chunk in msg_pair_list.chunks(PRELOAD_PAIR_CHUNK) {
        let mut q = exec.sql();
        q.non_persistent()
            .push("SELECT ")
            .push(MESSAGE_COLUMNS)
            .push(" FROM messages WHERE ")
            .where_space()
            .push("(chat_id, message_id) IN (");
        for (index, (msg, chat)) in chunk.iter().enumerate() {
            if index > 0 {
                q.push(", ");
            }
            q.push("(").bind(*chat).push(", ").bind(*msg).push(")");
        }
        q.push(")");
        for row in exec.fetch_all(q).await? {
            let view = MessageRow::from_db_row(&row)?.into_view()?;
            messages_by_key.insert((view.id, view.seq), view);
        }
    }
    let cursor_list: Vec<(Id, Seq)> = request.message_cursors.iter().copied().collect();
    for chunk in cursor_list.chunks(PRELOAD_PAIR_CHUNK) {
        let mut q = exec.sql();
        q.non_persistent()
            .push("SELECT ")
            .push(MESSAGE_COLUMNS)
            .push(" FROM messages WHERE ")
            .where_space()
            .push("(chat_id, seq) IN (");
        for (index, (chat, seq)) in chunk.iter().enumerate() {
            if index > 0 {
                q.push(", ");
            }
            q.push("(")
                .bind(*chat)
                .push(", ")
                .bind(seq.as_i64())
                .push(")");
        }
        q.push(")");
        for row in exec.fetch_all(q).await? {
            let view = MessageRow::from_db_row(&row)?.into_view()?;
            messages_by_key.insert((view.id, view.seq), view);
        }
    }
    for (group, msg_id) in &chase_group_thread_messages {
        if let Some(thread_id) = messages_by_key
            .values()
            .filter(|message| message.id == *msg_id && message.chat == *group)
            .min_by_key(|message| message.seq)
            .map(|message| message.thread_id.unwrap_or(message.id))
        {
            group_threads_to_load.insert((*group, thread_id));
            request.read_set.insert_group_thread(*group, thread_id);
        }
    }
    let messages = MessageLog::preloaded(
        messages_by_key.into_values(),
        request.message_cursors.iter().copied(),
    );

    // Load requested Pages + immutable versions.
    let mut pages: HashMap<Id, PageRecord> = HashMap::new();
    let page_list: Vec<Id> = request.sql_pages.iter().copied().collect();
    for chunk in page_list.chunks(PRELOAD_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(PAGE_COLUMNS)
            .push(" FROM pages WHERE ")
            .where_space()
            .push("page_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = PageRow::from_db_row(&row)?.into_view()?;
            pages.insert(
                view.id,
                PageRecord {
                    view,
                    versions: HashMap::new(),
                },
            );
        }
    }
    if !pages.is_empty() {
        let found_pages: Vec<Id> = pages.keys().copied().collect();
        for chunk in found_pages.chunks(PRELOAD_CHUNK) {
            let ids = id_strings(chunk);
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(PAGE_VERSION_COLUMNS)
                .push(" FROM page_versions WHERE ")
                .where_space()
                .push("page_id ")
                .in_strings(&ids);
            for row in exec.fetch_all(q).await? {
                let (page_id, version) = PageVersionReadRow::from_db_row(&row)?.into_version()?;
                if let Some(record) = pages.get_mut(&page_id) {
                    record.versions.insert(version.version, version);
                }
            }
        }
    }
    let owner_list: Vec<Id> = request.page_owner_scopes.iter().copied().collect();
    for chunk in owner_list.chunks(PRELOAD_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(PAGE_COLUMNS)
            .push(" FROM pages WHERE ")
            .where_space()
            .push("owner_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = PageRow::from_db_row(&row)?.into_view()?;
            request.read_set.insert_page(view.id);
            pages.entry(view.id).or_insert(PageRecord {
                view,
                versions: HashMap::new(),
            });
        }
    }
    // The Pages a deleted Bot hosts are read as one snapshot so its cascade
    // removes the writable ones and keeps its read-only archives.
    let bot_list: Vec<Id> = request.sql_pages_by_bot.iter().copied().collect();
    for chunk in bot_list.chunks(PRELOAD_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(PAGE_COLUMNS)
            .push(" FROM pages WHERE ")
            .where_space()
            .push("bot_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = PageRow::from_db_row(&row)?.into_view()?;
            pages.entry(view.id).or_insert(PageRecord {
                view,
                versions: HashMap::new(),
            });
        }
    }
    // Every loaded Page carries its derived ACL; Page bodies and versions
    // cannot change separately from the ACL facts.
    let page_acls: HashMap<Id, PageAcl> = pages
        .iter()
        .map(|(id, record)| {
            (
                *id,
                PageAcl {
                    owner: record.view.owner,
                    access: record.view.access.clone(),
                    source_chat: record.view.chat,
                    bot: record.view.bot,
                    read_only: record.view.read_only,
                },
            )
        })
        .collect();

    // Load requested Approvals.
    let mut approvals: HashMap<Id, ApprovalView> = HashMap::new();
    let approval_list: Vec<Id> = request.sql_approvals.iter().copied().collect();
    for chunk in approval_list.chunks(PRELOAD_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT card_json FROM approvals WHERE ")
            .where_space()
            .push("approval_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = decode_approval_card(&row.col_str(0)?)?;
            request.read_set.insert_approval(view.approval);
            approvals.insert(view.approval, view);
        }
    }

    // Load requested Memories.
    let mut memories: HashMap<Id, MemoryView> = HashMap::new();
    let memory_list: Vec<Id> = request.sql_memories.iter().copied().collect();
    for chunk in memory_list.chunks(PRELOAD_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(MEMORY_COLUMNS)
            .push(" FROM memories WHERE ")
            .where_space()
            .push("memory_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = MemoryRow::from_db_row(&row)?.into_view()?;
            memories.insert(view.memory, view);
        }
    }

    // Load requested Tasks, active-run-bound Tasks, dependency closures, and
    // 1-hop `Waiting` unlock dependents (+ their direct `needs`).
    let mut tasks: BTreeMap<Id, TaskView> = BTreeMap::new();
    let mut initial_task_ids: BTreeSet<Id> = request.sql_tasks.clone();
    initial_task_ids.extend(request.chase_task_needs_direct.iter().copied());
    initial_task_ids.extend(request.chase_task_needs_transitive.iter().copied());
    initial_task_ids.extend(request.chase_task_unlocks.iter().copied());
    let initial_task_list: Vec<Id> = initial_task_ids.into_iter().collect();
    for chunk in initial_task_list.chunks(PRELOAD_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(TASK_COLUMNS)
            .push(" FROM tasks WHERE ")
            .where_space()
            .push("task_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = TaskRow::from_db_row(&row)?.into_view()?;
            tasks.insert(view.task, view);
        }
    }
    let mut unlock_seeds: BTreeSet<Id> = request.chase_task_unlocks.clone();
    let active_run_list: Vec<Id> = tasks_by_active_run.into_iter().collect();
    for chunk in active_run_list.chunks(PRELOAD_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(TASK_COLUMNS)
            .push(" FROM tasks WHERE ")
            .where_space()
            .push("active_run_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = TaskRow::from_db_row(&row)?.into_view()?;
            if let Some(run_id) = view.active_run
                && request.chase_run_task_unlocks.contains(&run_id)
            {
                unlock_seeds.insert(view.task);
            }
            tasks.insert(view.task, view);
        }
    }
    let mut direct_needs: BTreeSet<Id> = BTreeSet::new();
    for tid in &request.chase_task_needs_direct {
        if let Some(task) = tasks.get(tid) {
            for need in &task.needs {
                if !tasks.contains_key(need) {
                    direct_needs.insert(*need);
                }
            }
        }
    }
    let direct_list: Vec<Id> = direct_needs.into_iter().collect();
    for chunk in direct_list.chunks(PRELOAD_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(TASK_COLUMNS)
            .push(" FROM tasks WHERE ")
            .where_space()
            .push("task_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = TaskRow::from_db_row(&row)?.into_view()?;
            tasks.insert(view.task, view);
        }
    }
    if !request.chase_task_needs_transitive.is_empty() {
        let mut visited: HashSet<Id> = HashSet::new();
        let mut frontier: Vec<Id> = request
            .chase_task_needs_transitive
            .iter()
            .copied()
            .collect();
        while !frontier.is_empty() {
            let mut next_ids: BTreeSet<Id> = BTreeSet::new();
            for tid in frontier.drain(..) {
                if !visited.insert(tid) {
                    continue;
                }
                if let Some(task) = tasks.get(&tid) {
                    for need in &task.needs {
                        if !visited.contains(need) {
                            next_ids.insert(*need);
                        }
                    }
                }
            }
            let missing: Vec<Id> = next_ids
                .iter()
                .copied()
                .filter(|id| !tasks.contains_key(id))
                .collect();
            for chunk in missing.chunks(PRELOAD_CHUNK) {
                let ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(TASK_COLUMNS)
                    .push(" FROM tasks WHERE ")
                    .where_space()
                    .push("task_id ")
                    .in_strings(&ids);
                for row in exec.fetch_all(q).await? {
                    let view = TaskRow::from_db_row(&row)?.into_view()?;
                    tasks.insert(view.task, view);
                }
            }
            frontier.extend(next_ids);
        }
    }
    if !unlock_seeds.is_empty() {
        let mut dep_needs: BTreeSet<Id> = BTreeSet::new();
        for completed_task in unlock_seeds {
            let Some(group) = tasks.get(&completed_task).map(|task| task.group) else {
                continue;
            };
            for dep in read_waiting_dependents(exec, group, completed_task).await? {
                for need in &dep.needs {
                    if !tasks.contains_key(need) {
                        dep_needs.insert(*need);
                    }
                }
                tasks.insert(dep.task, dep);
            }
        }
        let dep_need_list: Vec<Id> = dep_needs
            .into_iter()
            .filter(|id| !tasks.contains_key(id))
            .collect();
        for chunk in dep_need_list.chunks(PRELOAD_CHUNK) {
            let ids = id_strings(chunk);
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(TASK_COLUMNS)
                .push(" FROM tasks WHERE ")
                .where_space()
                .push("task_id ")
                .in_strings(&ids);
            for row in exec.fetch_all(q).await? {
                let view = TaskRow::from_db_row(&row)?.into_view()?;
                tasks.insert(view.task, view);
            }
        }
    }

    // Load requested historical Questions.
    let mut questions: HashMap<Id, QuestionView> = HashMap::new();
    let question_list: Vec<Id> = request.sql_questions.iter().copied().collect();
    for chunk in question_list.chunks(PRELOAD_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(QUESTION_COLUMNS)
            .push(" FROM questions WHERE ")
            .where_space()
            .push("question_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = QuestionReadRow::from_db_row(&row)?.into_view()?;
            questions.insert(view.question, view);
        }
    }

    // Load targeted Standing Work firing rows (1-row PK lookup per occurrence
    // and 1-row index lookup per finished Run, instead of loading the entire
    // firing history of a Standing Work).
    let mut standing_firings: HashMap<Id, Vec<StandingWorkFireView>> = HashMap::new();
    let mut seen_firings: HashSet<(Id, i64)> = HashSet::new();
    for (work, scheduled_at) in &request.sql_standing_firing_occurrences {
        let mut q = exec.sql();
        q.push(
            "SELECT scheduled_at, fired_at, outcome_json, run_status, run_error \
             FROM standing_firings WHERE ",
        )
        .where_space()
        .push("work_id = ")
        .bind(*work)
        .push(" AND scheduled_at = ")
        .bind(scheduled_at.as_microseconds());
        if let Some(row) = exec.fetch_optional(q).await? {
            let view = StandingHistoryRow::from_db_row(&row)?.into_view()?;
            if seen_firings.insert((*work, view.scheduled_at.as_microseconds())) {
                standing_firings.entry(*work).or_default().push(view);
            }
        }
    }
    for (work, run_id) in standing_firing_runs {
        let mut q = exec.sql();
        q.push(
            "SELECT scheduled_at, fired_at, outcome_json, run_status, run_error \
             FROM standing_firings WHERE ",
        )
        .where_space()
        .push("work_id = ")
        .bind(work)
        .push(" AND run_id = ")
        .bind(run_id);
        for row in exec.fetch_all(q).await? {
            let view = StandingHistoryRow::from_db_row(&row)?.into_view()?;
            if seen_firings.insert((work, view.scheduled_at.as_microseconds())) {
                standing_firings.entry(work).or_default().push(view);
            }
        }
    }

    // Load requested Compactions.
    let mut compactions: HashMap<(Id, Option<Id>, Id), CompactionView> = HashMap::new();
    for (chat, thread, bot) in &request.sql_compactions {
        if let Some(view) = read_compaction(exec, *chat, *thread, *bot).await? {
            request
                .read_set
                .insert_compaction(view.chat, view.thread, view.bot);
            compactions.insert((view.chat, view.thread, view.bot), view);
        }
    }
    for work in standing_firings.keys() {
        request.read_set.insert_standing_firings(*work);
    }

    // Load requested Group Threads.
    let mut group_threads: HashMap<Id, HashMap<Id, ThreadView>> = HashMap::new();
    let thread_pairs: Vec<(Id, Id)> = group_threads_to_load.into_iter().collect();
    for chunk in thread_pairs.chunks(PRELOAD_PAIR_CHUNK) {
        let mut q = exec.sql();
        q.non_persistent()
            .push("SELECT ")
            .push(THREAD_COLUMNS)
            .push(" FROM threads WHERE ")
            .where_space()
            .push("(group_id, thread_id) IN (");
        for (index, (group, thread)) in chunk.iter().enumerate() {
            if index > 0 {
                q.push(", ");
            }
            q.push("(").bind(*group).push(", ").bind(*thread).push(")");
        }
        q.push(")");
        for row in exec.fetch_all(q).await? {
            let view = ThreadRow::from_db_row(&row)?.into_snapshot()?.thread;
            group_threads
                .entry(view.chat)
                .or_default()
                .insert(view.id, view);
        }
    }

    let cold = ColdSnapshot {
        watermark,
        memories,
        vault_requests,
        approvals,
        compactions,
        standing_firings,
        messages,
        files: FileLog::preloaded(files.into_values(), std::iter::empty::<(Id, Seq)>()),
        group_threads,
        pages,
        page_acls,
        tasks,
        terminal_runs: runs,
        questions,
        run_ids,
        active_run_ids,
        ..ColdSnapshot::default()
    };
    Ok(
        PreloadBatch::from_projection(watermark, request, BTreeMap::new(), BTreeMap::new())
            .with_cold(cold),
    )
}

/// Reads every projected row one prompt or recovery history needs inside one
/// repeatable-read snapshot, with an optional test hook after the Message read.
pub async fn read_history_snapshot(
    exec: &mut DbExec<'_>,
    request: HistoryRequest,
    after_messages: &mut (dyn FnMut() -> BoxFuture<'static, ()> + Send),
) -> Result<HistorySnapshot, StoreError> {
    let HistoryRequest {
        run,
        chat,
        thread,
        group,
        bot,
        acting,
        after,
        cutoff,
        run_seq,
        subagent,
        message_ids,
        run_ids,
        include_subagent_catalog,
    } = request;

    let mut current_q = exec.sql();
    current_q
        .push("SELECT ")
        .push(RUN_DETAIL_COLUMNS)
        .push(" FROM runs WHERE ")
        .where_space()
        .push("run_id = ")
        .bind(run);
    let current = exec
        .fetch_optional(current_q)
        .await?
        .ok_or_else(|| corrupt("history snapshot is missing its Run"))?;
    let current = RunRow::from_db_row(&current)?.into_view()?;

    let expected_thread = thread.filter(|_| group);
    let thread_key = expected_thread.map(|id| id.to_string()).unwrap_or_default();
    let mut comp_q = exec.sql();
    comp_q
        .push(
            "SELECT chat_id, thread_id, thread_key, bot_id, up_to_seq, summary, seq \
             FROM compactions WHERE ",
        )
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" AND thread_key = ")
        .bind(&thread_key)
        .push(" AND bot_id = ")
        .bind(bot)
        .push(" AND up_to_seq < ")
        .bind(cutoff.as_i64());
    let compactions = exec
        .fetch_all(comp_q)
        .await?
        .iter()
        .map(|row| CompactionRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()?;

    let compaction_up_to = compactions
        .first()
        .map(|view| view.up_to_seq)
        .filter(|up_to| *up_to > after);
    let (lower_op, lower_seq) = match compaction_up_to {
        // Keep the single boundary row at `up_to_seq` so `summary_up_to_at`
        // finds its date while skipping all earlier compacted Messages.
        Some(up_to) => (" >= ", up_to),
        None => (" > ", after),
    };
    let mut range_q = exec.sql();
    range_q
        .push("SELECT ")
        .push(MESSAGE_COLUMNS)
        .push(" FROM messages WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat);
    match expected_thread {
        Some(thread) => {
            range_q.push(" AND thread_id = ").bind(thread);
        }
        None => {
            range_q.push(" AND thread_id IS NULL");
        }
    }
    range_q
        .push(" AND seq")
        .push(lower_op)
        .bind(lower_seq.as_i64())
        .push(" AND seq <= ")
        .bind(cutoff.as_i64())
        .push(" ORDER BY seq ASC");
    let mut messages = exec
        .fetch_all(range_q)
        .await?
        .iter()
        .map(|row| MessageRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()?;

    let mut seen_messages: HashSet<Id> = messages.iter().map(|message| message.id).collect();
    let mut extra_ids: Vec<Id> = message_ids
        .iter()
        .copied()
        .filter(|id| !seen_messages.contains(id))
        .collect();
    if !seen_messages.contains(&current.message) {
        extra_ids.push(current.message);
    }
    let steer_set: HashSet<Id> = message_ids.iter().copied().collect();
    let extra_ids = sorted_unique_ids(extra_ids);
    for chunk in batch_chunks(exec.dialect(), &extra_ids) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(MESSAGE_COLUMNS)
            .push(" FROM messages WHERE ")
            .where_space()
            .push("chat_id = ")
            .bind(chat)
            .push(" AND message_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let message = MessageRow::from_db_row(&row)?.into_view()?;
            if message.id != current.message && message.thread_id != expected_thread {
                continue;
            }
            if seen_messages.insert(message.id) {
                messages.push(message);
            }
        }
    }
    messages.sort_by_key(|message| message.seq);
    after_messages().await;
    #[cfg(any(test, feature = "test-support"))]
    crate::store::read::run_history_snapshot_hook(run).await;

    let file_ids = sorted_unique_ids(
        messages
            .iter()
            .filter(|message| {
                compaction_up_to.is_none_or(|up_to| message.seq != up_to)
                    || steer_set.contains(&message.id)
                    || message.id == current.message
            })
            .flat_map(MessageView::file_ids)
            .collect(),
    );
    let mut files = HashMap::new();
    for chunk in batch_chunks(exec.dialect(), &file_ids) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(FILE_COLUMNS)
            .push(" FROM file_scopes WHERE ")
            .where_space()
            .push("chat_id = ")
            .bind(chat)
            .push(" AND file_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let file = FileRow::from_db_row(&row)?.into_view()?;
            files.insert((file.id, file.chat), file);
        }
    }

    let mut runs = HashMap::from([(current.id, current)]);
    let unique_runs = sorted_unique_ids(run_ids);
    for chunk in batch_chunks(exec.dialect(), &unique_runs) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(RUN_DETAIL_COLUMNS)
            .push(" FROM runs WHERE ")
            .where_space()
            .push("run_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let run = RunRow::from_db_row(&row)?.into_view()?;
            runs.insert(run.id, run);
        }
    }
    if let Some(subagent) = subagent {
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(RUN_DETAIL_COLUMNS)
            .push(" FROM runs WHERE ")
            .where_space()
            .push("subagent = ")
            .bind(subagent)
            .push(" AND chat_id = ")
            .bind(chat)
            .push(" AND bot_id = ")
            .bind(bot)
            .push(" AND acting_id = ")
            .bind(acting)
            .push(" AND seq < ")
            .bind(run_seq.as_i64())
            .push(" ORDER BY seq ASC");
        for row in exec.fetch_all(q).await? {
            let run = RunRow::from_db_row(&row)?.into_view()?;
            runs.insert(run.id, run);
        }
    }
    if include_subagent_catalog {
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(RUN_DETAIL_COLUMNS)
            .push(" FROM runs WHERE ")
            .where_space()
            .push("run_id IN (SELECT r.run_id FROM runs r JOIN messages m ON ")
            .join_space("m", "r")
            .push("m.message_id = r.message_id WHERE ")
            .where_space_of("r")
            .push("r.chat_id = ")
            .bind(chat)
            .push(" AND r.bot_id = ")
            .bind(bot)
            .push(" AND r.acting_id = ")
            .bind(acting)
            .push(" AND r.subagent IS NOT NULL AND (");
        if group && let Some(thread) = thread {
            q.push("m.thread_id = ").bind(thread);
        } else {
            q.push("m.thread_id IS NULL");
        }
        q.push("))");
        let mut catalog_anchors = Vec::new();
        for row in exec.fetch_all(q).await? {
            let run = RunRow::from_db_row(&row)?.into_view()?;
            if !seen_messages.contains(&run.message) {
                catalog_anchors.push(run.message);
            }
            runs.insert(run.id, run);
        }
        if !catalog_anchors.is_empty() {
            let anchors = sorted_unique_ids(catalog_anchors);
            for chunk in batch_chunks(exec.dialect(), &anchors) {
                let ids = id_strings(chunk);
                let mut anchor_q = exec.sql();
                anchor_q
                    .push("SELECT ")
                    .push(MESSAGE_COLUMNS)
                    .push(" FROM messages WHERE ")
                    .where_space()
                    .push("chat_id = ")
                    .bind(chat)
                    .push(" AND message_id ")
                    .in_strings(&ids);
                for row in exec.fetch_all(anchor_q).await? {
                    let message = MessageRow::from_db_row(&row)?.into_view()?;
                    if seen_messages.insert(message.id) {
                        messages.push(message);
                    }
                }
            }
            messages.sort_by_key(|message| message.seq);
        }
    }

    Ok(HistorySnapshot {
        run,
        chat,
        group,
        bot,
        acting,
        cutoff,
        messages,
        files,
        compactions,
        runs,
        consumed_messages: message_ids,
    })
}

fn push_run_read_select(q: &mut Sql<'_>, detail: bool) {
    q.push("SELECT ")
        .push(if detail {
            RUN_DETAIL_READ_COLUMNS
        } else {
            RUN_SUMMARY_COLUMNS
        })
        .push(", COALESCE(runs.finished_at, CASE WHEN runs.status IN (")
        .push(TERMINAL_RUN_STATUSES)
        .push(") THEN (SELECT at FROM events WHERE ")
        .join_space("events", "runs")
        .push(
            "seq = runs.usage_seq) END) AS finished_at, \
             m.model_name, m.thinking_level, \
             CASE WHEN EXISTS(SELECT 1 FROM run_reasoning rr WHERE ",
        )
        .join_space("rr", "runs")
        .push(
            "rr.run = runs.run_id) THEN 1 ELSE 0 END AS reasoning_present \
             FROM runs LEFT JOIN run_metadata m ON ",
        )
        .join_space("m", "runs")
        .push("m.run = runs.run_id");
}

fn push_run_list_filter(q: &mut Sql<'_>, query: &RunListQuery, chat_ids: &[String]) {
    q.where_space_of("runs")
        .push("acting_id = ")
        .bind(query.acting)
        .push(" AND subagent IS NULL AND chat_id ")
        .in_json_or_array(chat_ids);
    if let Some(bot) = query.bot {
        q.push(" AND bot_id = ").bind(bot);
    }
    if let Some(chat) = query.chat {
        q.push(" AND chat_id = ").bind(chat);
    }
    if let Some(thread) = query.thread {
        q.push(" AND thread_id = ").bind(thread);
    }
    if let Some(before) = query.before_seq {
        q.push(" AND COALESCE(started_seq, seq) < ")
            .bind(before.as_i64());
    }
}

async fn load_run_actions(
    exec: &mut DbExec<'_>,
    runs: &mut [RunSnapshot],
    detail: bool,
) -> Result<(), StoreError> {
    if runs.is_empty() {
        return Ok(());
    }
    if detail {
        let run = runs[0].run.id;
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(ACTION_COLUMNS)
            .push(" FROM run_actions WHERE ")
            .where_space()
            .push("run_id = ")
            .bind(run)
            .push(" ORDER BY step, seq, action_id");
        runs[0].run.actions = exec
            .fetch_all(q)
            .await?
            .iter()
            .map(|row| ActionRow::from_db_row(row)?.into_view())
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(());
    }
    let ids = sorted_unique_ids(runs.iter().map(|snapshot| snapshot.run.id).collect());
    let mut actions: HashMap<Id, Vec<RunActionTool>> = HashMap::new();
    for chunk in batch_chunks(exec.dialect(), &ids) {
        let run_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT run_id, tool, server_id, status, CASE WHEN server_id IS NULL AND tool IN (")
            .push(FILE_PATH_ACTION_TOOLS)
            .push(") THEN ");
        push_safe_json_string(&mut q, "arguments_json", "path");
        q.push(" ELSE NULL END AS action_path, CASE WHEN server_id IS NULL AND tool = 'shell' THEN SUBSTR(");
        push_safe_json_string(&mut q, "arguments_json", "command");
        q.push(", 1, 512) ELSE NULL END AS shell_command, CASE WHEN server_id IS NULL AND tool = 'shell' AND shell_json IS NOT NULL AND shell_json <> '' THEN CAST(")
            .json_text_field("shell_json", "exit_code")
            .push(" AS TEXT) ELSE NULL END AS shell_exit_code, CASE WHEN server_id IS NULL AND tool = 'run_skill_script' THEN script ELSE NULL END AS skill_script, CASE WHEN error IS NOT NULL THEN SUBSTR(error, 1, 512) ELSE NULL END AS action_error, SUBSTR(CASE WHEN server_id IS NULL AND tool = 'process_start' THEN ");
        push_safe_json_string(&mut q, "arguments_json", "label");
        q.push(" WHEN server_id IS NULL AND tool IN (")
            .push(WIDE_SUMMARY_TOOLS)
            .push(") THEN ");
        push_safe_json_string(&mut q, "arguments_json", "summary");
        q.push(" ELSE NULL END, 1, 4096) AS intent, ");
        push_screen_kinds(&mut q);
        q.push(" AS screen_kinds, ");
        push_browser_kinds(&mut q);
        q.push(" AS browser_kinds, CASE WHEN server_id IS NULL AND tool = 'browser_navigate' THEN SUBSTR(");
        push_safe_json_string(&mut q, "arguments_json", "url");
        q.push(", 1, 512) ELSE NULL END AS browser_url, CASE WHEN server_id IS NULL AND tool = 'browser_snapshot' THEN SUBSTR(");
        push_safe_json_string(&mut q, "arguments_json", "query");
        q.push(", 1, 200) ELSE NULL END AS browser_query, ");
        push_mcp_arg(&mut q);
        q.push(
            " AS mcp_arg, SUBSTR(CASE WHEN server_id IS NULL AND tool = 'run_skill_script' THEN ",
        );
        push_safe_json_string(&mut q, "arguments_json", "skill");
        q.push(" WHEN server_id IS NULL AND tool = 'skill' THEN ");
        push_safe_json_string(&mut q, "arguments_json", "name");
        q.push(" ELSE NULL END, 1, 4096) AS skill_arg, SUBSTR(CASE WHEN server_id IS NULL AND tool = 'transfer_file' THEN ");
        push_safe_json_string(&mut q, "arguments_json", "from_path");
        q.push(" ELSE NULL END, 1, 4096) AS from_path, SUBSTR(CASE WHEN server_id IS NULL AND tool = 'transfer_file' THEN ");
        push_safe_json_string(&mut q, "arguments_json", "to_path");
        q.push(" ELSE NULL END, 1, 4096) AS to_path, CASE WHEN server_id IS NULL AND truncated = 0 AND omitted_bytes = 0 AND tool IN (")
            .push(LISTING_OUTPUT_TOOLS)
            .push(") THEN output ELSE NULL END AS listing_output, ")
            .push("CASE WHEN server_id IS NULL AND tool = 'space_create_bot' AND status = 'succeeded' AND truncated = 0 THEN output END AS create_result, ")
            .push("CASE WHEN server_id IS NULL AND tool = 'space_update_bot' THEN arguments_json END AS bot_update ")
            .push("FROM run_actions WHERE ")
            .where_space()
            .push("run_id ")
            .in_strings(&run_ids)
            .push(" ORDER BY step, seq, action_id");
        for row in exec.fetch_all(q).await? {
            let run = row
                .get_str("run_id")?
                .parse::<Id>()
                .map_err(|_| corrupt("projection action Run id"))?;
            let status = scalar(row.get_str("status")?)?;
            let exit_code = row
                .get_opt_str("shell_exit_code")?
                .and_then(|value| value.parse::<i32>().ok());
            // Decode these two text fields tolerantly. Older results may not
            // be JSON, and even valid tool arguments can contain escapes such
            // as \u0000 that PostgreSQL's jsonb cannot represent.
            let created_bot = row.get_opt_str("create_result")?.and_then(|text| {
                let result = serde_json::from_str::<serde_json::Value>(&text).ok()?;
                result.pointer("/bot/id")?.as_str()?.parse().ok()
            });
            let instructions_bot = row.get_opt_str("bot_update")?.and_then(|text| {
                let args = serde_json::from_str::<serde_json::Value>(&text).ok()?;
                args.get("instructions")?.as_str()?;
                args.get("bot")?.as_str()?.parse().ok()
            });
            actions.entry(run).or_default().push(RunActionTool {
                tool: row.get_str("tool")?,
                server: optional_id(row.get_opt_str("server_id")?)?,
                path: row.get_opt_str("action_path")?,
                status,
                intent: row.get_opt_str("intent")?,
                screen_kinds: row.get_opt_str("screen_kinds")?,
                browser_url: row.get_opt_str("browser_url")?,
                browser_query: row.get_opt_str("browser_query")?,
                browser_kinds: row.get_opt_str("browser_kinds")?,
                mcp_arg: row.get_opt_str("mcp_arg")?,
                skill_arg: row.get_opt_str("skill_arg")?,
                from_path: row.get_opt_str("from_path")?,
                to_path: row.get_opt_str("to_path")?,
                command: row.get_opt_str("shell_command")?,
                exit_code,
                script: row.get_opt_str("skill_script")?,
                listing_output: row.get_opt_str("listing_output")?,
                created_bot,
                instructions_bot,
                error: row.get_opt_str("action_error")?,
            });
        }
    }
    for snapshot in runs {
        snapshot.action_tools = actions.remove(&snapshot.run.id).unwrap_or_default();
    }
    Ok(())
}

/// Appends an expression extracting one JSON string field from `column`.
///
/// SQLite checks `json_valid` before touching JSON functions, and PostgreSQL
/// skips the `jsonb` cast when the text carries an escaped NUL (`\u0000`)
/// that `jsonb` cannot represent. Either guard makes a broken record yield
/// NULL so summaries fall back to their other rules.
fn push_safe_json_string(q: &mut Sql<'_>, column: &'static str, key: &'static str) {
    match q.dialect() {
        Dialect::Sqlite => {
            q.push("(CASE WHEN json_valid(")
                .push(column)
                .push(") THEN (CASE WHEN json_type(")
                .push(column)
                .push(", '$.")
                .push(key)
                .push("') = 'text' THEN json_extract(")
                .push(column)
                .push(", '$.")
                .push(key)
                .push("') ELSE NULL END) ELSE NULL END)");
        }
        #[cfg(feature = "postgres")]
        Dialect::Postgres => {
            q.push("(CASE WHEN LENGTH(")
                .push(column)
                .push(") = LENGTH(REPLACE(")
                .push(column)
                .push(", '\\u0000', '')) THEN (CASE WHEN jsonb_typeof((")
                .push(column)
                .push("::jsonb) -> '")
                .push(key)
                .push("') = 'string' THEN (")
                .push(column)
                .push("::jsonb ->> '")
                .push(key)
                .push("') ELSE NULL END) ELSE NULL END)");
        }
    }
}

/// Appends an expression that extracts the first four `screen_act` action
/// kinds, joined by `|`, for the shared summary rule.
fn push_screen_kinds(q: &mut Sql<'_>) {
    push_action_kinds(q, "screen_act");
}

/// Appends the same action-kind extraction for a `browser_act` call.
fn push_browser_kinds(q: &mut Sql<'_>) {
    push_action_kinds(q, "browser_act");
}

/// Appends an expression extracting the first four action kinds of `tool`,
/// joined by `|`, for the built-in summary rule.
fn push_action_kinds(q: &mut Sql<'_>, tool: &'static str) {
    match q.dialect() {
        Dialect::Sqlite => {
            const PATHS: [&str; 4] = [
                "$.actions[0].kind",
                "$.actions[1].kind",
                "$.actions[2].kind",
                "$.actions[3].kind",
            ];
            q.push("(CASE WHEN server_id IS NULL AND tool = '")
                .push(tool)
                .push("' AND json_valid(arguments_json) THEN (CASE WHEN json_type(arguments_json, '$.actions') = 'array' THEN NULLIF(SUBSTR(");
            for (index, path) in PATHS.iter().enumerate() {
                if index > 0 {
                    q.push(" || '|' || ");
                }
                q.push("COALESCE(CASE WHEN json_type(arguments_json, '")
                    .push(path)
                    .push("') = 'text' THEN json_extract(arguments_json, '")
                    .push(path)
                    .push("') ELSE '' END, '')");
            }
            q.push(", 1, 4096), '|||') ELSE NULL END) ELSE NULL END)");
        }
        #[cfg(feature = "postgres")]
        Dialect::Postgres => {
            const PATHS: [&str; 4] = [
                "{actions,0,kind}",
                "{actions,1,kind}",
                "{actions,2,kind}",
                "{actions,3,kind}",
            ];
            const INDEXES: [&str; 4] = ["0", "1", "2", "3"];
            q.push("(CASE WHEN server_id IS NULL AND tool = '")
                .push(tool)
                .push("' AND LENGTH(arguments_json) = LENGTH(REPLACE(arguments_json, '\\u0000', '')) THEN (CASE WHEN jsonb_typeof((arguments_json::jsonb) -> 'actions') = 'array' THEN NULLIF(SUBSTR(");
            for (index, (path, action)) in PATHS.iter().zip(INDEXES).enumerate() {
                if index > 0 {
                    q.push(" || '|' || ");
                }
                q.push(
                    "COALESCE(CASE WHEN jsonb_typeof(((arguments_json::jsonb) -> 'actions') -> ",
                )
                .push(action)
                .push(" -> 'kind') = 'string' THEN ((arguments_json::jsonb) #>> '")
                .push(path)
                .push("') ELSE '' END, '')");
            }
            q.push(", 1, 4096), '|||') ELSE NULL END) ELSE NULL END)");
        }
    }
}

/// Appends the expression extracting one MCP call's most descriptive scalar
/// argument, skipping sensitive fallback keys and overlong fallback scalars.
fn push_mcp_arg(q: &mut Sql<'_>) {
    match q.dialect() {
        Dialect::Sqlite => {
            q.push("(CASE WHEN server_id IS NOT NULL AND json_valid(arguments_json) THEN (CASE WHEN json_type(arguments_json) = 'object' THEN (SELECT SUBSTR(mcp_scalar.scalar_text, 1, 4096) FROM (SELECT je.key AS key, CASE je.type WHEN 'text' THEN je.value WHEN 'true' THEN 'true' WHEN 'false' THEN 'false' ELSE CAST(je.value AS TEXT) END AS scalar_text, CASE je.key");
            push_mcp_key_order(q);
            q.push(" ELSE 9 END AS rank FROM json_each(arguments_json) AS je WHERE je.type IN ('text', 'integer', 'real', 'true', 'false')) AS mcp_scalar WHERE TRIM(mcp_scalar.scalar_text, ' ' || char(9) || char(10) || char(11) || char(12) || char(13)) <> '' AND (mcp_scalar.rank <= 8 OR (LENGTH(mcp_scalar.scalar_text) <= ");
            q.bind(i32::try_from(MCP_FALLBACK_MAX_CHARS).unwrap_or(i32::MAX));
            q.push(" AND NOT (");
            push_sensitive_key_filter(q);
            q.push("))) ORDER BY mcp_scalar.rank, mcp_scalar.key LIMIT 1) ELSE NULL END) ELSE NULL END)");
        }
        #[cfg(feature = "postgres")]
        Dialect::Postgres => {
            q.push("(CASE WHEN server_id IS NOT NULL AND LENGTH(arguments_json) = LENGTH(REPLACE(arguments_json, '\\u0000', '')) THEN (CASE WHEN jsonb_typeof(arguments_json::jsonb) = 'object' THEN (SELECT SUBSTR(mcp_scalar.scalar_text, 1, 4096) FROM (SELECT je.key AS key, CASE jsonb_typeof(je.value) WHEN 'string' THEN (je.value #>> '{}') WHEN 'number' THEN (je.value #>> '{}') WHEN 'boolean' THEN (je.value #>> '{}') ELSE NULL END AS scalar_text, CASE je.key");
            push_mcp_key_order(q);
            q.push(" ELSE 9 END AS rank FROM jsonb_each(arguments_json::jsonb) AS je(key, value) WHERE jsonb_typeof(je.value) IN ('string', 'number', 'boolean')) AS mcp_scalar WHERE BTRIM(mcp_scalar.scalar_text, ' ' || CHR(9) || CHR(10) || CHR(11) || CHR(12) || CHR(13)) <> '' AND (mcp_scalar.rank <= 8 OR (LENGTH(mcp_scalar.scalar_text) <= ");
            q.bind(i32::try_from(MCP_FALLBACK_MAX_CHARS).unwrap_or(i32::MAX));
            q.push(" AND NOT (");
            push_sensitive_key_filter(q);
            q.push("))) ORDER BY mcp_scalar.rank, mcp_scalar.key LIMIT 1) ELSE NULL END) ELSE NULL END)");
        }
    }
}

/// Appends the priority order of [`MCP_ARGUMENT_KEYS`] to the MCP argument
/// subquery.
fn push_mcp_key_order(q: &mut Sql<'_>) {
    for (position, key) in MCP_ARGUMENT_KEYS.iter().enumerate() {
        q.push(" WHEN ")
            .bind(*key)
            .push(" THEN CAST(")
            .bind(i32::try_from(position + 1).unwrap_or(i32::MAX))
            .push(" AS INTEGER)");
    }
}

/// Appends the SQL predicate that matches a sensitive MCP argument key.
fn push_sensitive_key_filter(q: &mut Sql<'_>) {
    q.push("LOWER(mcp_scalar.key) = ")
        .bind(SENSITIVE_ARGUMENT_KEY_EXACT);
    for suffix in SENSITIVE_ARGUMENT_KEY_SUFFIXES {
        q.push(" OR LOWER(mcp_scalar.key) LIKE ")
            .bind(like_suffix_pattern(suffix))
            .push(" ESCAPE '\\'");
    }
    for part in SENSITIVE_ARGUMENT_KEY_PARTS {
        q.push(" OR LOWER(mcp_scalar.key) LIKE ")
            .bind(like_contains_pattern(part))
            .push(" ESCAPE '\\'");
    }
}

/// Escapes the LIKE wildcard characters in one bound key fragment.
fn escape_like(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len() + 2);
    for character in text.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// Returns the bound LIKE pattern matching any key containing `part`.
fn like_contains_pattern(part: &str) -> String {
    format!("%{}%", escape_like(part))
}

/// Returns the bound LIKE pattern matching any key ending with `suffix`.
fn like_suffix_pattern(suffix: &str) -> String {
    format!("%{}", escape_like(suffix))
}

async fn read_runs(
    exec: &mut DbExec<'_>,
    request: RunReadRequest,
) -> Result<RunSnapshotBatch, StoreError> {
    let watermark = super::auxiliary::read_last_seq(exec).await?;
    let mut snapshots = Vec::new();
    let mut detail = false;
    match request {
        RunReadRequest::One(run) => {
            detail = true;
            let mut q = exec.sql();
            push_run_read_select(&mut q, true);
            q.push(" WHERE ")
                .where_space_of("runs")
                .push("run_id = ")
                .bind(run);
            if let Some(row) = exec.fetch_optional(q).await? {
                snapshots.push(RunReadRow::from_db_row(&row)?.into_snapshot()?);
            }
        }
        RunReadRequest::Ids(ids) => {
            let ids = sorted_unique_ids(ids);
            for chunk in batch_chunks(exec.dialect(), &ids) {
                let run_ids = id_strings(chunk);
                let mut q = exec.sql();
                push_run_read_select(&mut q, false);
                q.push(" WHERE ")
                    .where_space_of("runs")
                    .push("run_id ")
                    .in_strings(&run_ids);
                for row in exec.fetch_all(q).await? {
                    snapshots.push(RunReadRow::from_db_row(&row)?.into_snapshot()?);
                }
            }
        }
        RunReadRequest::Children(children) => {
            let limit = i64::try_from(children.limit)
                .map_err(|_| corrupt("child Run limit is too large"))?;
            let mut q = exec.sql();
            push_run_read_select(&mut q, false);
            q.push(" WHERE ")
                .where_space_of("runs")
                .push("subagent_parent = ")
                .bind(children.parent)
                .push(" AND acting_id = ")
                .bind(children.acting)
                .push(" AND chat_id = ")
                .bind(children.chat)
                .push(" AND subagent IS NOT NULL ORDER BY started_at DESC, seq DESC, run_id DESC LIMIT ")
                .bind(limit);
            for row in exec.fetch_all(q).await? {
                snapshots.push(RunReadRow::from_db_row(&row)?.into_snapshot()?);
            }
        }
        RunReadRequest::List(query) => {
            if query.chats.is_empty() {
                return Ok(RunSnapshotBatch {
                    runs: Vec::new(),
                    watermark,
                });
            }
            let chat_ids = id_strings(&query.chats);
            let terminal_limit = i64::try_from(query.terminal_limit)
                .map_err(|_| corrupt("Run page limit is too large"))?;

            let mut terminal_q = exec.sql();
            push_run_read_select(&mut terminal_q, false);
            terminal_q.push(" WHERE ");
            push_run_list_filter(&mut terminal_q, &query, &chat_ids);
            terminal_q
                .push(" AND status IN (")
                .push(TERMINAL_RUN_STATUSES)
                .push(") ORDER BY COALESCE(started_seq, seq) DESC, run_id DESC LIMIT ")
                .bind(terminal_limit);
            for row in exec.fetch_all(terminal_q).await? {
                snapshots.push(RunReadRow::from_db_row(&row)?.into_snapshot()?);
            }

            let mut active_q = exec.sql();
            push_run_read_select(&mut active_q, false);
            active_q.push(" WHERE ");
            push_run_list_filter(&mut active_q, &query, &chat_ids);
            active_q
                .push(" AND status IN (")
                .push(ACTIVE_RUN_STATUSES)
                .push(") ORDER BY COALESCE(started_seq, seq) DESC, run_id DESC");
            for row in exec.fetch_all(active_q).await? {
                snapshots.push(RunReadRow::from_db_row(&row)?.into_snapshot()?);
            }
        }
    }
    load_run_actions(exec, &mut snapshots, detail).await?;
    Ok(RunSnapshotBatch {
        runs: snapshots,
        watermark,
    })
}

async fn read_subagents(
    exec: &mut DbExec<'_>,
    query: SubagentQuery,
) -> Result<SubagentBatch, StoreError> {
    let mut q = exec.sql();
    q.push(
        "SELECT run_id, subagent, chat_id, bot_id, acting_id, origin, seq, started_at, status, ",
    );
    if query.active_only {
        q.push(
            "subagent_title, CAST(NULL AS TEXT) AS result, CAST(NULL AS TEXT) AS error, \
             0 AS step_count, 0 AS plan_count, tainted",
        );
    } else {
        q.push("subagent_title, result, error, ")
            .json_array_len("steps_json")
            .push(" AS step_count, ")
            .json_array_len("plan_json")
            .push(" AS plan_count, tainted");
    }
    q.push(" FROM runs");
    if query.thread.is_some() {
        q.indexed_by("runs_subagent_thread");
    }
    q.push(" WHERE ").where_space().push("subagent IS NOT NULL");
    if let Some(chat) = query.chat {
        q.push(" AND chat_id = ").bind(chat);
    }
    if let Some(bot) = query.bot {
        q.push(" AND bot_id = ").bind(bot);
    }
    if let Some(acting) = query.acting {
        q.push(" AND acting_id = ").bind(acting);
    }
    if let Some(subagent) = query.subagent {
        q.push(" AND subagent = ").bind(subagent);
    }
    if let Some(thread) = query.thread {
        match thread {
            Some(thread) => {
                q.push(" AND thread_id = ").bind(thread);
            }
            None => {
                q.push(" AND thread_id IS NULL");
            }
        }
    }
    if query.active_only {
        q.push(" AND status IN (")
            .push(ACTIVE_RUN_STATUSES)
            .push(")");
    }
    if query.thread.is_none() || query.limit.is_some() {
        q.push(" ORDER BY seq DESC, run_id DESC");
    }
    if let Some(limit) = query.limit {
        let limit =
            i64::try_from(limit).map_err(|_| corrupt("Subagent history limit is too large"))?;
        q.push(" LIMIT ").bind(limit);
    }
    let runs = exec
        .fetch_all(q)
        .await?
        .iter()
        .map(|row| SubagentReadRow::from_db_row(row)?.into_run())
        .collect::<Result<Vec<_>, _>>()?;
    Ok(SubagentBatch { runs })
}

async fn read_push_notifications(
    exec: &mut DbExec<'_>,
    request: PushNotificationRequest,
) -> Result<PushNotifications, StoreError> {
    let mut notifications = PushNotifications::default();
    let run_ids = sorted_unique_ids(request.runs);
    for chunk in batch_chunks(exec.dialect(), &run_ids) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push(
            "SELECT r.run_id, r.chat_id, r.thread_id, r.bot_id, r.acting_id, \
             r.message_id, r.origin, r.quiet, r.subagent, r.subagent_parent, \
             r.reply_id, \
             m.reply_to_id AS source_reply_to_id \
             FROM runs r LEFT JOIN messages m ON ",
        )
        .join_space("m", "r")
        .push("m.message_id = r.message_id WHERE ")
        .where_space_of("r")
        .push("r.run_id ")
        .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let run = PushRun::from_db_row(&row)?;
            notifications.runs.insert(run.id, run);
        }
    }

    let mut messages = request.messages;
    for run in notifications.runs.values() {
        messages.push(run.message);
        if let Some(reply_to) = run.source_reply_to {
            messages.push(reply_to);
        }
        if let Some(reply) = run.reply {
            messages.push(reply);
        }
    }
    let messages = sorted_unique_ids(messages);
    for chunk in batch_chunks(exec.dialect(), &messages) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push(
            "SELECT message_id, chat_id, thread_id, author, mentions_json, reply_to_id \
             FROM messages WHERE ",
        )
        .where_space()
        .push("message_id ")
        .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let message = PushMessage::from_db_row(&row)?;
            notifications.messages.insert(message.id, message);
        }
    }

    let mut bots = request.bots;
    bots.extend(notifications.runs.values().map(|run| run.bot));
    let bots = sorted_unique_ids(bots);
    for chunk in batch_chunks(exec.dialect(), &bots) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT bot_id, name FROM bots WHERE ")
            .where_space()
            .push("bot_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let bot = required_id(row.get_str("bot_id")?)?;
            let name = row.get_str("name")?;
            notifications.bot_names.insert(bot, name);
        }
    }

    let task_ids = sorted_unique_ids(request.tasks);
    for chunk in batch_chunks(exec.dialect(), &task_ids) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(TASK_COLUMNS)
            .push(" FROM tasks WHERE ")
            .where_space()
            .push("task_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let task = TaskRow::from_db_row(&row)?.into_view()?;
            notifications.tasks.insert(task.task, task);
        }
    }

    let mut task_threads = request.task_threads;
    for run in notifications.runs.values() {
        task_threads.push((run.chat, run.message));
    }
    task_threads.sort_unstable();
    task_threads.dedup();
    for chunk in task_threads.chunks(PRELOAD_PAIR_CHUNK) {
        let mut q = exec.sql();
        q.non_persistent()
            .push("SELECT group_id, thread_id FROM tasks WHERE ")
            .where_space()
            .push("(group_id, thread_id) IN (");
        for (index, (group, thread)) in chunk.iter().enumerate() {
            if index > 0 {
                q.push(", ");
            }
            q.push("(").bind(*group).push(", ").bind(*thread).push(")");
        }
        q.push(")");
        for row in exec.fetch_all(q).await? {
            let group = required_id(row.col_str(0)?)?;
            let thread = required_id(row.col_str(1)?)?;
            notifications.task_threads.insert((group, thread));
        }
    }

    Ok(notifications)
}

async fn read_pending_deliveries(
    exec: &mut DbExec<'_>,
    deliveries: PendingDeliveryQuery,
) -> Result<Vec<RunView>, StoreError> {
    let PendingDeliveryQuery {
        bot,
        chat,
        acting,
        cancelled,
    } = deliveries;
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(RUN_DETAIL_COLUMNS)
        .push(" FROM runs")
        .indexed_by("runs_pending_delivery")
        .push(" WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(bot);
    if let Some(chat) = chat {
        q.push(" AND chat_id = ").bind(chat);
    }
    if let Some(acting) = acting {
        q.push(" AND acting_id = ").bind(acting);
    }
    // The partial index carries the terminal statuses; a pump that excludes
    // stopped children keeps the predicate usable and filters that status out.
    q.push(" AND subagent IS NOT NULL AND delivered = 0 AND status IN (")
        .push(TERMINAL_RUN_STATUSES)
        .push(")");
    if !cancelled {
        q.push(" AND status <> 'cancelled'");
    }
    q.push(" ORDER BY seq ASC");
    let mut runs = exec
        .fetch_all(q)
        .await?
        .iter()
        .map(|row| RunRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()?;
    if !runs.is_empty() {
        let message_ids = sorted_unique_ids(runs.iter().map(|run| run.message).collect());
        let mut threads_by_anchor: HashMap<(Id, Id), Id> = HashMap::new();
        for chunk in batch_chunks(exec.dialect(), &message_ids) {
            let ids = id_strings(chunk);
            let mut anchor_q = exec.sql();
            anchor_q
                .push("SELECT message_id, chat_id, thread_id FROM messages WHERE ")
                .where_space()
                .push("message_id ")
                .in_strings(&ids)
                .push(" AND thread_id IS NOT NULL");
            for row in exec.fetch_all(anchor_q).await? {
                let message_id = required_id(row.col_str(0)?)?;
                let chat_id = required_id(row.col_str(1)?)?;
                if let Some(thread_id) = row.col_opt_str(2)? {
                    let thread_id = thread_id
                        .parse()
                        .map_err(|_| corrupt("invalid anchor message thread id"))?;
                    threads_by_anchor.insert((message_id, chat_id), thread_id);
                }
            }
        }
        for run in &mut runs {
            if let Some(&thread_id) = threads_by_anchor.get(&(run.message, run.chat)) {
                run.thread_id = Some(thread_id);
            }
        }
    }
    Ok(runs)
}

async fn read_completion_tasks(
    exec: &mut DbExec<'_>,
    run: Id,
) -> Result<CompletionTaskIds, StoreError> {
    let mut tasks = CompletionTaskIds::default();
    let mut active_q = exec.sql();
    active_q
        .push("SELECT task_id, group_id FROM tasks WHERE ")
        .where_space()
        .push("active_run_id = ")
        .bind(run)
        .push(" LIMIT 1");
    if let Some(row) = exec.fetch_optional(active_q).await? {
        let task = row.col_str(0)?;
        let group = row.col_str(1)?;
        let need_source = match exec.dialect() {
            Dialect::Sqlite => "json_each(d.needs_json) AS need",
            #[cfg(feature = "postgres")]
            Dialect::Postgres => "json_array_elements_text(d.needs_json::json) AS need(value)",
        };
        let mut dep_q = exec.sql();
        dep_q
            .push("SELECT d.task_id FROM tasks AS d WHERE ")
            .where_space_of("d")
            .push("d.group_id = ")
            .bind(&group)
            .push(" AND d.state = 'waiting' AND EXISTS (SELECT 1 FROM ")
            .push(need_source)
            .push(" WHERE need.value = ")
            .bind(&task)
            .push(") AND NOT EXISTS (SELECT 1 FROM ")
            .push(need_source)
            .push(" LEFT JOIN tasks AS completed ON ")
            .join_space("completed", "d")
            .push("completed.task_id = need.value WHERE need.value <> ")
            .bind(&task)
            .push(
                " AND (completed.task_id IS NULL OR completed.state <> 'completed')) \
                 ORDER BY d.task_id",
            );
        let dependents = exec
            .fetch_all(dep_q)
            .await?
            .into_iter()
            .map(|row| required_id(row.col_str(0)?))
            .collect::<Result<Vec<_>, _>>()?;
        tasks.active = Some(required_id(task)?);
        tasks.dependents = dependents;
    }
    Ok(tasks)
}

async fn read_run_status_counts(exec: &mut DbExec<'_>) -> Result<RunStatusCounts, StoreError> {
    let mut counts = RunStatusCounts::default();
    let mut q = exec.sql();
    q.push("SELECT status, COUNT(*) AS count FROM runs WHERE ")
        .where_space()
        .push("status IN ('queued', 'running', 'waiting') GROUP BY status");
    for row in exec.fetch_all(q).await? {
        let (status, count) = run_status_count_from_row(&row)?;
        match status {
            RunStatus::Queued => counts.queued = count,
            RunStatus::Running => counts.running = count,
            RunStatus::Waiting => counts.waiting = count,
            RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled => {}
        }
    }
    Ok(counts)
}

async fn read_metrics(exec: &mut DbExec<'_>) -> Result<ProjectionMetrics, StoreError> {
    let status = read_run_status_counts(exec).await?;
    let mut approvals_q = exec.sql();
    approvals_q
        .push("SELECT COUNT(*) FROM approvals")
        .indexed_by("approvals_pending")
        .push(" WHERE ")
        .where_space()
        .push("decided IS NULL AND expired = 0");
    let approvals_pending = u64::try_from(exec.fetch_i64(approvals_q).await?)
        .map_err(|_| corrupt("projected Approval count is negative"))?;

    let mut recent_q = exec.sql();
    recent_q
        .push(
            "SELECT run_id, bot_id, status, seq, started_seq, usage_seq, \
             usage_uncached_input, usage_cache_read, usage_cache_write, \
             usage_output, usage_reasoning FROM runs",
        )
        .where_space_only()
        .push(" ORDER BY seq DESC LIMIT 10");
    let recent_runs = exec
        .fetch_all(recent_q)
        .await?
        .iter()
        .map(ProjectionRecentRun::from_db_row)
        .collect::<Result<Vec<_>, _>>()?;

    Ok(ProjectionMetrics {
        queued: status.queued,
        running: status.running,
        waiting: status.waiting,
        approvals_pending,
        recent_runs,
    })
}

async fn read_bot_replied_since(
    exec: &mut DbExec<'_>,
    query: BotReplyQuery,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT EXISTS(SELECT 1 FROM messages WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(query.chat);
    match query.thread {
        Some(thread) => {
            q.push(" AND thread_id = ").bind(thread);
        }
        None => {
            q.push(" AND thread_id IS NULL");
        }
    }
    q.push(" AND seq > ")
        .bind(query.after.as_i64())
        .push(" AND seq <= ")
        .bind(query.upto.as_i64())
        .push(" AND bot_id IS NOT NULL)");
    Ok(exec.fetch_bool(q).await?)
}

async fn read_handoff_count(
    exec: &mut DbExec<'_>,
    request: HandoffBudgetRequest,
) -> Result<u64, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT COUNT(*) FROM messages WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(request.chat);
    match request.thread {
        Some(thread) => {
            q.push(" AND thread_id = ").bind(thread);
        }
        None => {
            q.push(" AND thread_id IS NULL");
        }
    }
    q.push(
        " AND handoff_json IS NOT NULL \
         AND seq > (SELECT COALESCE(MAX(seq), 0) FROM messages WHERE ",
    )
    .where_space()
    .push("chat_id = ")
    .bind(request.chat);
    match request.thread {
        Some(thread) => {
            q.push(" AND thread_id = ").bind(thread);
        }
        None => {
            q.push(" AND thread_id IS NULL");
        }
    }
    q.push(" AND bot_id IS NULL)");
    total(exec.fetch_i64(q).await?).map_err(StoreError::from)
}

async fn read_lane_runs(
    exec: &mut DbExec<'_>,
    query: LaneRunQuery,
) -> Result<LaneRuns, StoreError> {
    let (queued, active_run) = match query.subagent {
        Some(subagent) => {
            let mut queued_q = exec.sql();
            queued_q
                .push("SELECT run_id FROM runs")
                .indexed_by("runs_active_subagent")
                .push(" WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(query.bot)
                .push(" AND subagent = ")
                .bind(subagent)
                .push(
                    " AND subagent IS NOT NULL \
                     AND status IN ('queued', 'running', 'waiting') AND status = 'queued' \
                     ORDER BY seq ASC LIMIT 1",
                );
            let queued_id = exec.fetch_opt_str(queued_q).await?;

            let mut active_q = exec.sql();
            active_q
                .push("SELECT run_id FROM runs")
                .indexed_by("runs_active_subagent")
                .push(" WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(query.bot)
                .push(" AND subagent = ")
                .bind(subagent)
                .push(
                    " AND subagent IS NOT NULL \
                     AND status IN ('queued', 'running', 'waiting') \
                     AND status IN ('running', 'waiting') \
                     ORDER BY seq ASC LIMIT 1",
                );
            let active_id = exec.fetch_opt_str(active_q).await?;
            (parse_id(queued_id)?, parse_id(active_id)?)
        }
        None => {
            let mut queued_q = exec.sql();
            queued_q
                .push("SELECT run_id FROM runs")
                .indexed_by("runs_active_bot")
                .push(" WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(query.bot)
                .push(
                    " AND subagent IS NULL \
                     AND status IN ('queued', 'running') AND status = 'queued' \
                     ORDER BY seq ASC LIMIT 1",
                );
            let queued_id = exec.fetch_opt_str(queued_q).await?;
            // A Main lane does not block its own queue on a working Run.
            (parse_id(queued_id)?, None)
        }
    };
    Ok(LaneRuns { queued, active_run })
}

async fn read_active_subagent_runs(
    exec: &mut DbExec<'_>,
    bot: Id,
) -> Result<Vec<ActiveSubagentRun>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT run_id, subagent FROM runs")
        .indexed_by("runs_active_subagent")
        .push(" WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(bot)
        .push(
            " AND subagent IS NOT NULL \
             AND status IN ('queued', 'running', 'waiting') \
             ORDER BY seq ASC",
        );
    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ActiveSubagentRun {
                run: required_id(row.col_str(0)?)?,
                subagent: required_id(row.col_str(1)?)?,
            })
        })
        .collect()
}

async fn read_delivery_context(
    exec: &mut DbExec<'_>,
    query: DeliveryContextQuery,
) -> Result<DeliveryContext, StoreError> {
    let mut active_q = exec.sql();
    active_q
        .push("SELECT run_id FROM runs")
        .indexed_by("runs_active_bot")
        .push(" WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(query.bot)
        .push(" AND subagent IS NULL AND status IN ('queued', 'running') AND chat_id = ")
        .bind(query.chat)
        .push(" AND acting_id = ")
        .bind(query.acting);
    let active_runs = exec
        .fetch_all(active_q)
        .await?
        .into_iter()
        .map(|row| required_id(row.col_str(0)?))
        .collect::<Result<Vec<_>, _>>()?;

    let deliveries_since_user = if query.include_budget {
        // A User Message always resets the count. A Board Task's budget also
        // starts at its own claim: the later of the two cursors is where its
        // deliveries count, so a reopened Task inherits none of the claim
        // before it and a Task Thread still resets on what the User wrote.
        let mut user_q = exec.sql();
        user_q
            .push("SELECT COALESCE(MAX(seq), 0) FROM messages WHERE ")
            .where_space()
            .push("chat_id = ")
            .bind(query.chat);
        match query.thread {
            Some(thread) => {
                user_q.push(" AND thread_id = ").bind(thread);
            }
            None => {
                user_q.push(" AND thread_id IS NULL");
            }
        }
        user_q.push(" AND bot_id IS NULL");
        let last_user = exec.fetch_i64(user_q).await?;
        let last_user = match query.since {
            Some(since) => last_user.max(since.as_i64()),
            None => last_user,
        };

        let mut count_q = exec.sql();
        count_q
            .push("SELECT COUNT(*) FROM runs AS r")
            .indexed_by("runs_chat_seq")
            .push(" WHERE ")
            .where_space_of("r")
            .push("r.chat_id = ")
            .bind(query.chat)
            .push(" AND r.seq > ")
            .bind(last_user)
            .push(" AND r.bot_id = ")
            .bind(query.bot)
            .push(" AND r.acting_id = ")
            .bind(query.acting)
            .push(" AND r.origin = 'subagent_delivery'");
        // The two budgets never share a delivery: a Board Task counts the
        // deliveries its claim continued, and a Chat or Group Thread counts the
        // ordinary ones. Counting both on one side would let the other starve
        // at a limit of one.
        count_q.push(if query.claim_deliveries_only {
            " AND r.subagent_parent IS NOT NULL"
        } else {
            " AND r.subagent_parent IS NULL"
        });
        count_q
            .push(" AND (SELECT m.thread_id FROM messages AS m WHERE ")
            .join_space("m", "r")
            .push("m.message_id = r.message_id AND m.chat_id = r.chat_id)");
        match query.thread {
            Some(thread) => {
                count_q.push(" = ").bind(thread);
            }
            None => {
                count_q.push(" IS NULL");
            }
        }
        total(exec.fetch_i64(count_q).await?)?
    } else {
        0
    };

    Ok(DeliveryContext {
        active_runs,
        deliveries_since_user,
    })
}

async fn read_queue_place(
    exec: &mut DbExec<'_>,
    query: QueuePlaceQuery,
) -> Result<u32, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT COUNT(*) FROM runs")
        .indexed_by("runs_active_bot")
        .push(" WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(query.bot)
        .push(" AND subagent IS NULL AND status IN ('queued', 'running') AND seq < ")
        .bind(query.before.as_i64());
    let active = exec.fetch_i64(q).await?;
    active
        .checked_add(1)
        .and_then(|place| u32::try_from(place).ok())
        .ok_or_else(|| corrupt("queue place is out of range"))
}

async fn read_active_task_for_run(
    exec: &mut DbExec<'_>,
    run: Id,
) -> Result<Option<Id>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT task_id FROM tasks")
        .indexed_by("tasks_active_run")
        .push(" WHERE ")
        .where_space()
        .push("active_run_id = ")
        .bind(run)
        .push(" LIMIT 1");
    parse_id(exec.fetch_opt_str(q).await?)
}

async fn read_steer_messages(
    exec: &mut DbExec<'_>,
    chat: Id,
    message_ids: Vec<Id>,
) -> Result<SteerMessages, StoreError> {
    let mut messages = HashMap::new();
    let mut file_ids = Vec::new();
    let unique_messages = sorted_unique_ids(message_ids);
    for chunk in batch_chunks(exec.dialect(), &unique_messages) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(MESSAGE_COLUMNS)
            .push(" FROM messages WHERE ")
            .where_space()
            .push("chat_id = ")
            .bind(chat)
            .push(" AND message_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let message = MessageRow::from_db_row(&row)?.into_view()?;
            file_ids.extend(message.file_ids());
            messages.insert(message.id, message);
        }
    }
    let mut files = HashMap::new();
    let unique_files = sorted_unique_ids(file_ids);
    for chunk in batch_chunks(exec.dialect(), &unique_files) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(FILE_COLUMNS)
            .push(" FROM file_scopes WHERE ")
            .where_space()
            .push("chat_id = ")
            .bind(chat)
            .push(" AND file_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let file = FileRow::from_db_row(&row)?.into_view()?;
            files.insert(file.id, file);
        }
    }
    Ok(SteerMessages { messages, files })
}

async fn read_standing_active_runs(
    exec: &mut DbExec<'_>,
    work: Option<Id>,
) -> Result<Vec<Id>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT run_id FROM runs")
        .indexed_by("runs_standing_active")
        .push(" WHERE ")
        .where_space()
        .push("origin = 'standing_work' AND status IN ('queued', 'running', 'waiting')");
    if let Some(work) = work {
        q.push(" AND standing_work_id = ").bind(work);
    }
    q.push(" ORDER BY seq ASC");
    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|row| required_id(row.col_str(0)?))
        .collect()
}

async fn read_standing_occurrence(
    exec: &mut DbExec<'_>,
    work: Id,
    scheduled_at: Timestamp,
) -> Result<StandingOccurrence, StoreError> {
    let mut firing_q = exec.sql();
    firing_q
        .push(
            "SELECT scheduled_at, fired_at, outcome_json, run_status, run_error \
             FROM standing_firings WHERE ",
        )
        .where_space()
        .push("work_id = ")
        .bind(work)
        .push(" AND scheduled_at = ")
        .bind(scheduled_at)
        .push(" LIMIT 1");
    let firing = exec
        .fetch_optional(firing_q)
        .await?
        .as_ref()
        .map(|row| StandingHistoryRow::from_db_row(row)?.into_view())
        .transpose()?;

    let mut check_q = exec.sql();
    check_q
        .push("SELECT run_id FROM runs")
        .indexed_by("runs_standing_quiet")
        .push(" WHERE ")
        .where_space()
        .push("quiet = 1 AND standing_work_id = ")
        .bind(work)
        .push(" AND standing_scheduled_at = ")
        .bind(scheduled_at)
        .push(" ORDER BY seq ASC LIMIT 1");
    let check_id = exec.fetch_opt_str(check_q).await?;
    Ok(StandingOccurrence {
        firing,
        check_run: parse_id(check_id)?,
    })
}

async fn read_standing_handled_occurrences(
    exec: &mut DbExec<'_>,
    work: Id,
    from: Timestamp,
    until: Option<Timestamp>,
) -> Result<BTreeSet<Timestamp>, StoreError> {
    let mut fired_q = exec.sql();
    fired_q
        .push("SELECT scheduled_at FROM standing_firings WHERE ")
        .where_space()
        .push("work_id = ")
        .bind(work)
        .push(" AND scheduled_at >= ")
        .bind(from);
    if let Some(until) = until {
        fired_q.push(" AND scheduled_at <= ").bind(until);
    }
    let fired = exec.fetch_all(fired_q).await?;

    let mut checked_q = exec.sql();
    checked_q
        .push("SELECT DISTINCT standing_scheduled_at FROM runs")
        .indexed_by("runs_standing_quiet")
        .push(" WHERE ")
        .where_space()
        .push("quiet = 1 AND standing_work_id = ")
        .bind(work)
        .push(" AND standing_scheduled_at >= ")
        .bind(from);
    if let Some(until) = until {
        checked_q.push(" AND standing_scheduled_at <= ").bind(until);
    }
    let checked = exec.fetch_all(checked_q).await?;

    let mut handled = BTreeSet::new();
    for row in fired.into_iter().chain(checked) {
        let micros = row.col_i64(0)?;
        let timestamp = Timestamp::from_microseconds(micros)
            .ok_or_else(|| corrupt("Standing Work occurrence timestamp is out of range"))?;
        handled.insert(timestamp);
    }
    Ok(handled)
}

async fn read_standing_unfired_checks(exec: &mut DbExec<'_>) -> Result<Vec<Id>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT r.run_id FROM runs AS r")
        .indexed_by("runs_standing_quiet")
        .push(" WHERE ")
        .where_space_of("r")
        .push("r.quiet = 1 AND r.status IN (")
        .push(TERMINAL_RUN_STATUSES)
        .push(
            ") AND r.standing_work_id IS NOT NULL \
             AND r.standing_scheduled_at IS NOT NULL \
             AND NOT EXISTS (SELECT 1 FROM standing_firings AS f WHERE ",
        )
        .join_space("f", "r")
        .push(
            "f.work_id = r.standing_work_id AND f.scheduled_at = r.standing_scheduled_at) \
             ORDER BY r.seq ASC",
        );
    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|row| required_id(row.col_str(0)?))
        .collect()
}

pub(crate) async fn read_wakeup_hydration(
    exec: &mut DbExec<'_>,
    request: WakeupHydrationRequest,
) -> Result<WakeupHydration, StoreError> {
    let mut hydration = WakeupHydration::default();
    let mut works = request.works;
    works.sort_by_key(|(id, _)| *id);
    works.dedup_by_key(|(id, _)| *id);

    for &(work_id, next_due) in &works {
        let mut q = exec.sql();
        q.push("SELECT scheduled_at FROM standing_firings WHERE ")
            .where_space()
            .push("work_id = ")
            .bind(work_id);
        if let Some(anchor) = next_due {
            q.push(" AND scheduled_at >= ")
                .bind(anchor.as_microseconds());
        }
        q.push(" ORDER BY scheduled_at ASC");
        for row in exec.fetch_all(q).await? {
            let at = Timestamp::from_microseconds(row.col_i64(0)?)
                .ok_or_else(|| corrupt("Standing Work firing scheduled_at is out of range"))?;
            hydration
                .standing_firings
                .entry(work_id)
                .or_default()
                .push(at);
        }

        // Only live works with an active `effective_next_due` anchor can match
        // quiet Runs (`WakeupState::record_occurrence` is a no-op when
        // `effective_next_due` is `None` or `scheduled_at < next_due`).
        // Querying per active work keeps `INDEXED BY runs_standing_quiet`
        // selective and never loads historical quiet Runs from deleted works.
        if let Some(anchor) = next_due {
            let mut quiet_q = exec.sql();
            quiet_q
                .push(
                    "SELECT run_id, standing_work_id, bot_id, chat_id, standing_scheduled_at \
                     FROM runs",
                )
                .indexed_by("runs_standing_quiet")
                .push(" WHERE ")
                .where_space()
                .push("quiet = 1 AND standing_work_id = ")
                .bind(work_id)
                .push(" AND standing_scheduled_at >= ")
                .bind(anchor.as_microseconds())
                .push(" ORDER BY seq ASC");
            for row in exec.fetch_all(quiet_q).await? {
                let scheduled_at =
                    Timestamp::from_microseconds(row.col_i64(4)?).ok_or_else(|| {
                        corrupt("Standing Work quiet run scheduled_at is out of range")
                    })?;
                hydration.quiet_runs.push(WakeupQuietRun {
                    run: required_id(row.col_str(0)?)?,
                    work: required_id(row.col_str(1)?)?,
                    bot: required_id(row.col_str(2)?)?,
                    chat: required_id(row.col_str(3)?)?,
                    scheduled_at,
                });
            }
        }
    }

    let mut approval_exp_q = exec.sql();
    approval_exp_q
        .push(
            "SELECT approval_id, run_id, bot_id, chat_id, expires_at \
             FROM approvals",
        )
        .indexed_by("approvals_pending")
        .push(" WHERE ")
        .where_space()
        .push("decided IS NULL AND expired = 0 AND expires_at IS NOT NULL");
    for row in exec.fetch_all(approval_exp_q).await? {
        let expires_at = Timestamp::from_microseconds(row.col_i64(4)?)
            .ok_or_else(|| corrupt("Approval expires_at is out of range"))?;
        hydration.pending_expiries.push(PendingWaitExpiry {
            wait: ExpirableWait::Approval(required_id(row.col_str(0)?)?),
            run: required_id(row.col_str(1)?)?,
            bot: required_id(row.col_str(2)?)?,
            chat: required_id(row.col_str(3)?)?,
            expires_at,
        });
    }

    let mut vault_exp_q = exec.sql();
    vault_exp_q
        .push(
            "SELECT request_id, run_id, bot_id, chat_id, expires_at \
             FROM vault_requests",
        )
        .indexed_by("vault_requests_pending")
        .push(" WHERE ")
        .where_space()
        .push(
            "saved = 0 AND declined = 0 AND expired = 0 AND answered = 0 \
             AND granted_entry_id IS NULL AND expires_at IS NOT NULL",
        );
    for row in exec.fetch_all(vault_exp_q).await? {
        let expires_at = Timestamp::from_microseconds(row.col_i64(4)?)
            .ok_or_else(|| corrupt("Vault request expires_at is out of range"))?;
        hydration.pending_expiries.push(PendingWaitExpiry {
            wait: ExpirableWait::Credential(required_id(row.col_str(0)?)?),
            run: required_id(row.col_str(1)?)?,
            bot: required_id(row.col_str(2)?)?,
            chat: required_id(row.col_str(3)?)?,
            expires_at,
        });
    }

    let mut denied_q = exec.sql();
    denied_q
        .push("SELECT r.run_id FROM runs AS r JOIN approvals AS a ON ")
        .join_space("a", "r")
        .push("a.approval_id = r.approval_id WHERE ")
        .where_space_of("r")
        .push("r.status = 'waiting' AND r.approval_id IS NOT NULL AND a.decided = 0");
    for row in exec.fetch_all(denied_q).await? {
        hydration
            .denied_waiting_runs
            .push(required_id(row.col_str(0)?)?);
    }

    Ok(hydration)
}

async fn read_thread(
    exec: &mut DbExec<'_>,
    group: Option<Id>,
    thread: Id,
) -> Result<Option<ThreadView>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(THREAD_COLUMNS)
        .push(" FROM threads WHERE ")
        .where_space();
    if let Some(group) = group {
        q.push("group_id = ").bind(group).push(" AND ");
    }
    q.push("thread_id = ").bind(thread).push(" LIMIT 1");
    exec.fetch_optional(q)
        .await?
        .as_ref()
        .map(|row| Ok(ThreadRow::from_db_row(row)?.into_snapshot()?.thread))
        .transpose()
}

async fn read_files_in_scope(
    exec: &mut DbExec<'_>,
    chat: Id,
    file_ids: Vec<Id>,
) -> Result<HashMap<Id, FileView>, StoreError> {
    let mut files = HashMap::new();
    let ids = sorted_unique_ids(file_ids);
    for chunk in batch_chunks(exec.dialect(), &ids) {
        let id_strs = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(FILE_COLUMNS)
            .push(" FROM file_scopes WHERE ")
            .where_space()
            .push("chat_id = ")
            .bind(chat)
            .push(" AND file_id ")
            .in_strings(&id_strs);
        for row in exec.fetch_all(q).await? {
            let view = FileRow::from_db_row(&row)?.into_view()?;
            files.insert(view.id, view);
        }
    }
    Ok(files)
}

async fn read_compaction(
    exec: &mut DbExec<'_>,
    chat: Id,
    thread: Option<Id>,
    bot: Id,
) -> Result<Option<CompactionView>, StoreError> {
    let thread_key = thread.map(|id| id.to_string()).unwrap_or_default();
    let mut q = exec.sql();
    q.push(
        "SELECT chat_id, thread_id, thread_key, bot_id, up_to_seq, summary, seq \
         FROM compactions WHERE ",
    )
    .where_space()
    .push("chat_id = ")
    .bind(chat)
    .push(" AND thread_key = ")
    .bind(&thread_key)
    .push(" AND bot_id = ")
    .bind(bot)
    .push(" LIMIT 1");
    exec.fetch_optional(q)
        .await?
        .as_ref()
        .map(|row| CompactionRow::from_db_row(row)?.into_view())
        .transpose()
        .map_err(StoreError::from)
}

async fn read_questions_in(
    exec: &mut DbExec<'_>,
    chat: Id,
) -> Result<Vec<QuestionView>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(QUESTION_COLUMNS)
        .push(" FROM questions WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" ORDER BY seq ASC");
    exec.fetch_all(q)
        .await?
        .iter()
        .map(|row| QuestionReadRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

async fn read_question(
    exec: &mut DbExec<'_>,
    question: Id,
) -> Result<Option<QuestionView>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(QUESTION_COLUMNS)
        .push(" FROM questions WHERE ")
        .where_space()
        .push("question_id = ")
        .bind(question)
        .push(" LIMIT 1");
    exec.fetch_optional(q)
        .await?
        .as_ref()
        .map(|row| QuestionReadRow::from_db_row(row)?.into_view())
        .transpose()
        .map_err(StoreError::from)
}

fn decode_approval_card(json: &str) -> Result<ApprovalView, StoreError> {
    let dto: ApprovalCardDto = serde_json::from_str(json)
        .map_err(|error| corrupt(format!("invalid approval card json: {error}")))?;
    Ok(ApprovalView::from(dto))
}

async fn read_waiting_dependents(
    exec: &mut DbExec<'_>,
    group: Id,
    completed_task: Id,
) -> Result<Vec<TaskView>, StoreError> {
    let need_source = match exec.dialect() {
        Dialect::Sqlite => "json_each(d.needs_json) AS need",
        #[cfg(feature = "postgres")]
        Dialect::Postgres => "json_array_elements_text(d.needs_json::json) AS need(value)",
    };
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(TASK_COLUMNS)
        .push(" FROM tasks AS d WHERE ")
        .where_space_of("d")
        .push("d.group_id = ")
        .bind(group)
        .push(" AND d.state = 'waiting' AND EXISTS (SELECT 1 FROM ")
        .push(need_source)
        .push(" WHERE need.value = ")
        .bind(completed_task)
        .push(") ORDER BY d.task_id ASC");
    exec.fetch_all(q)
        .await?
        .iter()
        .map(|row| TaskRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

async fn read_approval(
    exec: &mut DbExec<'_>,
    approval: Id,
) -> Result<Option<ApprovalView>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT card_json FROM approvals WHERE ")
        .where_space()
        .push("approval_id = ")
        .bind(approval)
        .push(" LIMIT 1");
    exec.fetch_opt_str(q)
        .await?
        .map(|json| decode_approval_card(&json))
        .transpose()
}

async fn read_bot_affected_groups(exec: &mut DbExec<'_>, bot: Id) -> Result<Vec<Id>, StoreError> {
    let bot_id = bot.to_string();
    let author = serde_json::to_string(&Author::Bot(bot))
        .map_err(|error| corrupt(format!("invalid bot author json: {error}")))?;
    let mut groups = BTreeSet::new();

    let mut activity_q = exec.sql();
    activity_q
        .push("SELECT DISTINCT group_id FROM group_bot_activity WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(&bot_id);
    for row in exec.fetch_all(activity_q).await? {
        groups.insert(required_id(row.col_str(0)?)?);
    }

    let mut msg_q = exec.sql();
    msg_q
        .push("SELECT DISTINCT chat_id FROM messages WHERE ")
        .where_space()
        .push("bot_id IS NOT NULL AND bot_id = ")
        .bind(&bot_id);
    for row in exec.fetch_all(msg_q).await? {
        groups.insert(required_id(row.col_str(0)?)?);
    }

    let handoff_like = format!("%{bot_id}%");
    let mut handoff_q = exec.sql();
    handoff_q
        .push("SELECT chat_id, handoff_json FROM messages WHERE ")
        .where_space()
        .push("handoff_json IS NOT NULL AND handoff_json LIKE ")
        .bind(&handoff_like);
    for row in exec.fetch_all(handoff_q).await? {
        let chat = row.col_str(0)?;
        let handoff_json = row.col_str(1)?;
        let handoff: neha::record::Handoff = serde_json::from_str(&handoff_json)
            .map_err(|error| corrupt(format!("invalid message handoff json: {error}")))?;
        if handoff.path.contains(&bot) {
            groups.insert(required_id(chat)?);
        }
    }

    let mut file_q = exec.sql();
    file_q
        .push("SELECT DISTINCT chat_id FROM file_scopes WHERE ")
        .where_space()
        .push("author = ")
        .bind(&author);
    for row in exec.fetch_all(file_q).await? {
        groups.insert(required_id(row.col_str(0)?)?);
    }

    Ok(groups.into_iter().collect())
}

async fn read_standing_history(
    exec: &mut DbExec<'_>,
    work: Id,
    limit: usize,
) -> Result<Option<Vec<StandingWorkFireView>>, StoreError> {
    let mut legacy_q = exec.sql();
    legacy_q
        .push("SELECT COUNT(*) FROM standing_firings WHERE ")
        .where_space()
        .push("work_id = ")
        .bind(work)
        .push(" AND seq IS NULL");
    if exec.fetch_i64(legacy_q).await? != 0 {
        return Ok(None);
    }
    let limit = read_limit(Some(limit))?.expect("a Standing Work history limit");
    let mut q = exec.sql();
    q.push(
        "SELECT scheduled_at, fired_at, outcome_json, run_status, run_error \
         FROM standing_firings WHERE ",
    )
    .where_space()
    .push("work_id = ")
    .bind(work)
    .push(" ORDER BY seq DESC, fired_at DESC, scheduled_at DESC LIMIT ")
    .bind(limit);
    exec.fetch_all(q)
        .await?
        .iter()
        .map(|row| StandingHistoryRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
        .map(Some)
}

async fn read_standing_admissions_in_window(
    exec: &mut DbExec<'_>,
    since: Timestamp,
    until: Timestamp,
    excluded: Option<Id>,
) -> Result<u64, StoreError> {
    let since_us = since.as_microseconds();
    let until_us = until.as_microseconds();

    // 1. Admitted firings already recorded in `standing_firings`
    //    (backed by partial index `standing_firings_admitted`).
    let mut fired_q = exec.sql();
    fired_q
        .push("SELECT COUNT(*) FROM standing_firings WHERE ")
        .where_space()
        .push("run_id IS NOT NULL AND fired_at > ")
        .bind(since_us)
        .push(" AND fired_at <= ")
        .bind(until_us);
    if let Some(excluded) = excluded {
        fired_q.push(" AND run_id <> ").bind(excluded);
    }
    let fired = exec.fetch_i64(fired_q).await?;

    // 2. Plus in-flight / unfired quiet Watcher checks in the same window that
    //    have not yet written `StandingWorkFired` (reserves the slot until the
    //    check either stays quiet or transfers its slot on escalation).
    //    First bound the `(since, until]` window to `[min_seq, max_seq]` via
    //    `events_at` so `runs` scans only Runs from the last hour via
    //    `runs_seq_desc` rather than every historical quiet Run.
    let mut bounds_q = exec.sql();
    bounds_q
        .push("SELECT MIN(seq), MAX(seq) FROM events WHERE ")
        .where_space()
        .push("at > ")
        .bind(since_us)
        .push(" AND at <= ")
        .bind(until_us);
    let bounds_row = exec.fetch_one(bounds_q).await?;
    let (Some(min_seq), Some(max_seq)) = (bounds_row.col_opt_i64(0)?, bounds_row.col_opt_i64(1)?)
    else {
        return Ok(u64::try_from(fired).unwrap_or(0));
    };

    let mut quiet_q = exec.sql();
    quiet_q
        .push("SELECT COUNT(*) FROM runs AS r")
        .indexed_by("runs_seq_desc")
        .push(" JOIN events AS e ON ")
        .join_space("e", "r")
        .push("e.seq = r.seq WHERE ")
        .where_space_of("r")
        .push("r.seq >= ")
        .bind(min_seq)
        .push(" AND r.seq <= ")
        .bind(max_seq)
        .push(
            " AND r.quiet = 1 AND r.origin = 'standing_work' \
              AND r.standing_work_id IS NOT NULL AND r.standing_scheduled_at IS NOT NULL",
        );
    if let Some(excluded) = excluded {
        quiet_q.push(" AND r.run_id <> ").bind(excluded);
    }
    quiet_q
        .push(" AND e.at > ")
        .bind(since_us)
        .push(" AND e.at <= ")
        .bind(until_us)
        .push(" AND NOT EXISTS (SELECT 1 FROM standing_firings AS f WHERE ")
        .join_space("f", "r")
        .push("f.work_id = r.standing_work_id AND f.scheduled_at = r.standing_scheduled_at)");
    let unfired_quiet = exec.fetch_i64(quiet_q).await?;
    Ok(u64::try_from(fired.saturating_add(unfired_quiet)).unwrap_or(0))
}

async fn read_standing_baseline(
    exec: &mut DbExec<'_>,
    request: StandingBaselineRequest,
) -> Result<Option<neha::computer::ShellOutput>, StoreError> {
    let Some((command, interval, generation)) = request.comparable_identity() else {
        return Ok(None);
    };
    let manual = i64::from(request.manual);
    let initial_scheduled_at = request.scheduled_at.as_microseconds();
    let initial_seq = request.seq.as_i64();

    // 1. Preserve legacy pre-v38 fallback: if any prior quiet Run of this Work
    //    lacks its Watcher identity columns, fall back to Hot state.
    let mut legacy_q = exec.sql();
    legacy_q
        .push("SELECT EXISTS(SELECT 1 FROM runs WHERE ")
        .where_space()
        .push("standing_work_id = ")
        .bind(request.work)
        .push(" AND run_id <> ")
        .bind(request.current_run)
        .push(
            " AND quiet = 1 AND status IN ('succeeded', 'failed') \
             AND (standing_scheduled_at < ",
        )
        .bind(initial_scheduled_at)
        .push(" OR (standing_scheduled_at = ")
        .bind(initial_scheduled_at)
        .push(" AND seq < ")
        .bind(initial_seq)
        .push(
            ")) AND (standing_command IS NULL OR standing_interval IS NULL \
             OR standing_generation IS NULL OR standing_manual IS NULL))",
        );
    if exec.fetch_bool(legacy_q).await? {
        return Ok(None);
    }

    // 2. Walk prior matching quiet Runs in bounded keyset pages (index-backed by
    //    `runs_standing_baseline`), verify firing proof via point lookups on
    //    `standing_firings`, and point-read the last action's `shell_json`
    //    directly from `run_actions` (zero `runs.actions_json` reads).
    const PAGE_LIMIT: i64 = 32;
    let mut cursor_scheduled_at = initial_scheduled_at;
    let mut cursor_seq = initial_seq;
    loop {
        let mut runs_q = exec.sql();
        runs_q
            .push("SELECT run_id, standing_scheduled_at, seq FROM runs WHERE ")
            .where_space()
            .push("standing_work_id = ")
            .bind(request.work)
            .push(" AND run_id <> ")
            .bind(request.current_run)
            .push(" AND quiet = 1 AND status IN ('succeeded', 'failed') AND standing_command = ")
            .bind(command)
            .push(" AND standing_interval = ")
            .bind(interval)
            .push(" AND standing_generation = ")
            .bind(generation)
            .push(" AND standing_manual = ")
            .bind(manual)
            .push(" AND (standing_scheduled_at < ")
            .bind(cursor_scheduled_at)
            .push(" OR (standing_scheduled_at = ")
            .bind(cursor_scheduled_at)
            .push(" AND seq < ")
            .bind(cursor_seq)
            .push(")) ORDER BY standing_scheduled_at DESC, seq DESC LIMIT ")
            .bind(PAGE_LIMIT);
        let rows = exec.fetch_all(runs_q).await?;
        if rows.is_empty() {
            return Ok(None);
        }
        let page_len = rows.len() as i64;
        for row in &rows {
            let run_id_str = row.get_str("run_id")?;
            let Some(row_scheduled_at) = row.get_opt_i64("standing_scheduled_at")? else {
                return Ok(None);
            };
            let row_seq = row.get_i64("seq")?;
            cursor_scheduled_at = row_scheduled_at;
            cursor_seq = row_seq;

            let Ok(run_id) = run_id_str.parse::<Id>() else {
                return Ok(None);
            };
            let mut firing_q = exec.sql();
            firing_q
                .push("SELECT outcome_json FROM standing_firings WHERE ")
                .where_space()
                .push("work_id = ")
                .bind(request.work)
                .push(" AND (scheduled_at = ")
                .bind(row_scheduled_at)
                .push(" OR run_id = ")
                .bind(run_id)
                .push(")");
            let outcomes = exec
                .fetch_all(firing_q)
                .await?
                .into_iter()
                .map(|r| r.col_str(0))
                .collect::<Result<Vec<_>, _>>()?;
            let Some(baselines) = neha_record::store::read::standing_baseline_runs(outcomes) else {
                return Ok(None);
            };
            if !baselines.contains(&run_id) {
                continue;
            }
            let mut action_q = exec.sql();
            action_q
                .push("SELECT shell_json FROM run_actions WHERE ")
                .where_space()
                .push("run_id = ")
                .bind(run_id)
                .push(" ORDER BY step DESC, seq DESC, action_id DESC LIMIT 1");
            if let Some(action_row) = exec.fetch_optional(action_q).await?
                && let Some(shell_json) = action_row.get_opt_str("shell_json")?
            {
                let Ok(shell) = serde_json::from_str::<neha::computer::ShellOutput>(&shell_json)
                else {
                    return Ok(None);
                };
                return Ok(Some(shell));
            }
        }
        if page_len < PAGE_LIMIT {
            return Ok(None);
        }
    }
}

async fn search_messages(
    exec: &mut DbExec<'_>,
    search: MessageSearch,
) -> Result<Vec<MessageView>, StoreError> {
    if search.chats.is_empty() || search.limit == 0 {
        return Ok(Vec::new());
    }
    let chats = sorted_unique_ids(search.chats);
    let limit = read_limit(Some(search.limit))?.expect("a nonzero search limit");
    let mut rows = Vec::new();
    match exec.dialect() {
        Dialect::Sqlite => {
            let use_fts = search.query.chars().count() >= 3;
            let fts_query = use_fts.then(|| sqlite_fts_query(&search.query));
            // One indexed Conversation scan at a time keeps ORDER BY seq DESC on
            // (chat_id, seq DESC); a multi-Chat ORDER BY would need a temporary sort.
            for chat in &chats {
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(MESSAGE_COLUMNS)
                    .push(" FROM messages WHERE ");
                if let Some(ref fts) = fts_query {
                    q.push(
                        "rowid IN (SELECT rowid FROM messages_fts \
                         WHERE messages_fts MATCH ",
                    )
                    .bind(fts.as_str())
                    .push(") AND instr(text_folded, ")
                    .bind(search.query.as_str())
                    .push(") > 0 AND chat_id = ")
                    .bind(*chat);
                } else {
                    q.push("chat_id = ")
                        .bind(*chat)
                        .push(" AND instr(text_folded, ")
                        .bind(search.query.as_str())
                        .push(") > 0");
                }
                if search.files_only {
                    q.push(
                        " AND (file_id IS NOT NULL OR EXISTS \
                         (SELECT 1 FROM json_each(files_json)))",
                    );
                }
                if let Some(since) = search.since {
                    q.push(" AND at >= ").bind(since);
                }
                if let Some(until) = search.until {
                    q.push(" AND at <= ").bind(until);
                }
                q.push(" ORDER BY seq DESC LIMIT ").bind(limit);
                for row in exec.fetch_all(q).await? {
                    rows.push(MessageRow::from_db_row(&row)?);
                }
            }
        }
        #[cfg(feature = "postgres")]
        Dialect::Postgres => {
            let chat_ids = id_strings(&chats);
            let pattern = search_like_pattern(&search.query);
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(MESSAGE_COLUMNS)
                .push(" FROM messages WHERE ")
                .where_space()
                .push("chat_id ")
                .in_strings(&chat_ids)
                .push(" AND text_folded LIKE ")
                .bind(pattern.as_str())
                .push(" ESCAPE '\\'");
            if search.files_only {
                q.push(
                    " AND (file_id IS NOT NULL OR EXISTS \
                     (SELECT 1 FROM jsonb_array_elements_text(files_json::jsonb)))",
                );
            }
            if let Some(since) = search.since {
                q.push(" AND at >= ").bind(since);
            }
            if let Some(until) = search.until {
                q.push(" AND at <= ").bind(until);
            }
            q.push(" ORDER BY seq DESC LIMIT ").bind(limit);
            for row in exec.fetch_all(q).await? {
                rows.push(MessageRow::from_db_row(&row)?);
            }
        }
    }
    rows.sort_by_key(|row| std::cmp::Reverse(row.seq));
    rows.truncate(search.limit);
    rows.into_iter()
        .map(MessageRow::into_view)
        .collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

fn push_search_files_select(q: &mut Sql<'_>, dialect: Dialect) {
    q.push("SELECT ")
        .push(FILE_COLUMNS)
        .push(", (SELECT message_id FROM messages WHERE ")
        .join_space("messages", "files")
        .push("chat_id = files.chat_id AND (file_id = files.file_id OR EXISTS ");
    match dialect {
        Dialect::Sqlite => q.push(
            "(SELECT 1 FROM json_each(messages.files_json) AS attachment \
             WHERE attachment.value = files.file_id)",
        ),
        #[cfg(feature = "postgres")]
        Dialect::Postgres => q.push(
            "(SELECT 1 FROM jsonb_array_elements_text(messages.files_json::jsonb) \
             AS attachment(file_id) WHERE attachment.file_id = files.file_id)",
        ),
    };
    q.push(") ORDER BY seq ASC LIMIT 1) AS carrier_message_id FROM files WHERE ")
        .where_space();
}

fn push_search_files_tail<'a>(
    q: &mut Sql<'a>,
    pattern: &'a str,
    since: Option<Timestamp>,
    until: Option<Timestamp>,
    limit: i64,
) {
    q.push(" AND name_folded LIKE ")
        .bind(pattern)
        .push(" ESCAPE '\\'");
    if let Some(since) = since {
        q.push(" AND at >= ").bind(since);
    }
    if let Some(until) = until {
        q.push(" AND at <= ").bind(until);
    }
    q.push(" ORDER BY seq DESC LIMIT ").bind(limit);
}

async fn search_files(
    exec: &mut DbExec<'_>,
    search: FileSearch,
) -> Result<Vec<FileSearchMatch>, StoreError> {
    if search.chats.is_empty() || search.limit == 0 {
        return Ok(Vec::new());
    }
    let chats = sorted_unique_ids(search.chats);
    let limit = read_limit(Some(search.limit))?.expect("a nonzero search limit");
    let pattern = search_like_pattern(&search.query);
    let mut rows = Vec::with_capacity(search.limit);
    match exec.dialect() {
        Dialect::Sqlite => {
            for chat in &chats {
                let mut q = exec.sql();
                push_search_files_select(&mut q, exec.dialect());
                q.push("chat_id = ").bind(*chat);
                push_search_files_tail(&mut q, &pattern, search.since, search.until, limit);
                for candidate in exec.fetch_all(q).await? {
                    let carrier = candidate.get_opt_str("carrier_message_id")?;
                    rows.push((FileRow::from_db_row(&candidate)?, carrier));
                }
            }
        }
        #[cfg(feature = "postgres")]
        Dialect::Postgres => {
            let chat_ids = id_strings(&chats);
            let mut q = exec.sql();
            push_search_files_select(&mut q, exec.dialect());
            q.push("chat_id ").in_strings(&chat_ids);
            push_search_files_tail(&mut q, &pattern, search.since, search.until, limit);
            for candidate in exec.fetch_all(q).await? {
                let carrier = candidate.get_opt_str("carrier_message_id")?;
                rows.push((FileRow::from_db_row(&candidate)?, carrier));
            }
        }
    }
    rows.sort_by_key(|(file, _)| std::cmp::Reverse(file.seq));
    rows.truncate(search.limit);

    let carrier_ids: Vec<String> = rows
        .iter()
        .filter_map(|(_, carrier)| carrier.clone())
        .collect();
    let mut carriers = HashMap::new();
    for chunk in batch_chunks(exec.dialect(), &carrier_ids) {
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(MESSAGE_COLUMNS)
            .push(" FROM messages WHERE ")
            .where_space()
            .push("message_id ")
            .in_strings(chunk);
        for row in exec.fetch_all(q).await? {
            let message = MessageRow::from_db_row(&row)?.into_view()?;
            carriers.insert(message.id.to_string(), message);
        }
    }
    rows.into_iter()
        .map(|(file, carrier)| {
            Ok(FileSearchMatch {
                file: file.into_view()?,
                carrier: carrier.and_then(|id| carriers.remove(&id)),
            })
        })
        .collect()
}

/// Searches one Conversation's projection rows for every folded word.
///
/// A Message matches when its own text holds every word, or when any File it
/// carried does. The File branch joins the carrier's row, so one ORDER BY and
/// one LIMIT cover both and a page never skips a carrier.
async fn search_conversation_history(
    exec: &mut DbExec<'_>,
    request: HistorySearchRequest,
) -> Result<Vec<MessageView>, StoreError> {
    let limit = read_limit(Some(request.limit))?.expect("a history search limit");
    let mut q = exec.sql();
    q.non_persistent()
        .push("SELECT ")
        .push(MESSAGE_COLUMNS)
        .push(" FROM messages WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(request.chat);

    if !request.terms.is_empty() {
        q.push(" AND ((");
        match exec.dialect() {
            Dialect::Sqlite => {
                // One trigram phrase prefilters the rows before the exact per-word
                // `instr` checks; a word shorter than three characters cannot be a
                // trigram and is left to `instr` alone.
                let fts_term = request
                    .terms
                    .iter()
                    .filter(|term| term.chars().count() >= 3)
                    .max_by_key(|term| term.chars().count());
                if let Some(term) = fts_term {
                    q.push(
                        "rowid IN (SELECT rowid FROM messages_fts \
                         WHERE messages_fts MATCH ",
                    )
                    .bind(sqlite_fts_query(term))
                    .push(" AND chat_id = ")
                    .bind(request.chat)
                    .push(") AND ");
                }
                for (index, term) in request.terms.iter().enumerate() {
                    if index > 0 {
                        q.push(" AND ");
                    }
                    q.push("instr(text_folded, ")
                        .bind(term.as_str())
                        .push(") > 0");
                }
                q.push(
                    ") OR EXISTS (SELECT 1 FROM file_scopes f \
                     WHERE f.chat_id = messages.chat_id \
                     AND (f.file_id = messages.file_id OR EXISTS \
                     (SELECT 1 FROM json_each(messages.files_json) AS attachment \
                     WHERE attachment.value = f.file_id))",
                );
                for term in &request.terms {
                    q.push(" AND instr(f.name_folded, ")
                        .bind(term.as_str())
                        .push(") > 0");
                }
                q.push("))");
            }
            #[cfg(feature = "postgres")]
            Dialect::Postgres => {
                for (index, term) in request.terms.iter().enumerate() {
                    if index > 0 {
                        q.push(" AND ");
                    }
                    q.push("text_folded LIKE ")
                        .bind(search_like_pattern(term))
                        .push(" ESCAPE '\\'");
                }
                q.push(") OR EXISTS (SELECT 1 FROM file_scopes f WHERE ")
                    .join_space("f", "messages")
                    .push(
                        "f.chat_id = messages.chat_id AND (f.file_id = messages.file_id OR EXISTS \
                     (SELECT 1 FROM jsonb_array_elements_text(messages.files_json::jsonb) \
                     AS attachment(file_id) WHERE attachment.file_id = f.file_id))",
                    );
                for term in &request.terms {
                    q.push(" AND f.name_folded LIKE ")
                        .bind(search_like_pattern(term))
                        .push(" ESCAPE '\\'");
                }
                q.push("))");
            }
        }
    }

    if let Some(thread) = request.thread {
        q.push(" AND thread_id = ").bind(thread);
    }
    if let Some(author) = request.author {
        // The tag is one of two SQL constants, never a bound value.
        match exec.dialect() {
            Dialect::Sqlite => {
                q.push(" AND instr(author, '")
                    .push(author.tag())
                    .push("') > 0");
            }
            #[cfg(feature = "postgres")]
            Dialect::Postgres => {
                q.push(" AND position('")
                    .push(author.tag())
                    .push("' in author) > 0");
            }
        }
    }
    if let Some(since) = request.since {
        q.push(" AND at >= ").bind(since);
    }
    if let Some(until) = request.until {
        q.push(" AND at <= ").bind(until);
    }
    q.push(" AND seq <= ").bind(request.max_seq.as_i64());
    if let Some(before_seq) = request.before_seq {
        q.push(" AND seq < ").bind(before_seq.as_i64());
    }
    q.push(" ORDER BY seq DESC LIMIT ").bind(limit);

    exec.fetch_all(q)
        .await?
        .iter()
        .map(|row| MessageRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

async fn read_group_thread_activity(
    exec: &mut DbExec<'_>,
    request: ThreadActivityRequest,
) -> Result<Vec<ThreadActivity>, StoreError> {
    let bound = request.max_seq.as_i64();
    let mut q = exec.sql();
    q.push(
        "SELECT m.thread_id, m.seq, m.at, \
         (SELECT CAST(COALESCE(SUM(CASE WHEN m3.message_id <> m3.thread_id THEN 1 ELSE 0 END), 0) AS BIGINT) \
            FROM messages m3 WHERE ",
    )
    .join_space("m3", "m")
    .push("m3.chat_id = m.chat_id AND m3.thread_id = m.thread_id AND m3.seq <= ")
    .bind(bound)
    .push(") AS reply_count FROM messages m WHERE ")
    .where_space_of("m")
    .push("m.chat_id = ")
    .bind(request.group)
    .push(
        " AND m.seq <= ",
    )
    .bind(bound)
    .push(
        " AND m.thread_id IS NOT NULL \
         AND m.seq = (SELECT MAX(m2.seq) FROM messages m2 WHERE ",
    )
    .join_space("m2", "m")
    .push("m2.chat_id = m.chat_id AND m2.thread_id = m.thread_id AND m2.seq <= ")
    .bind(bound)
    .push(")");

    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|row| -> Result<ThreadActivity, StoreError> {
            Ok(ThreadActivity::from_row(
                row.col_str(0)?,
                row.col_i64(1)?,
                row.col_i64(2)?,
                row.col_i64(3)?,
            )?)
        })
        .collect()
}

fn push_history_window_base(q: &mut Sql<'_>, request: &HistoryWindowRequest) {
    q.push("SELECT ")
        .push(MESSAGE_COLUMNS)
        .push(" FROM messages WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(request.chat);
    if let Some(thread) = request.thread {
        q.push(" AND thread_id = ").bind(thread);
    }
    q.push(" AND seq <= ").bind(request.max_seq.as_i64());
}

async fn read_conversation_window(
    exec: &mut DbExec<'_>,
    request: HistoryWindowRequest,
) -> Result<Vec<MessageView>, StoreError> {
    if request.limit == 0 {
        return Ok(Vec::new());
    }
    let limit = read_limit(Some(request.limit))?.expect("a history window limit");
    let rows = if let Some(around_seq) = request.around_seq {
        // The centre Message anchors the window: half the rows read at or
        // before it, the rest after it, so the answer stays centred even when
        // one side runs out. A one-Message window still holds the centre.
        let before_count = (request.limit / 2).max(1);
        let after_count = request.limit - before_count;
        let before_limit = read_limit(Some(before_count))?.expect("a nonzero history window half");
        let after_limit =
            read_limit(Some(after_count))?.expect("a history window half fits the limit");

        let mut before_q = exec.sql();
        push_history_window_base(&mut before_q, &request);
        before_q
            .push(" AND seq <= ")
            .bind(around_seq.as_i64())
            .push(" ORDER BY seq DESC LIMIT ")
            .bind(before_limit);
        let mut before = exec
            .fetch_all(before_q)
            .await?
            .iter()
            .map(MessageRow::from_db_row)
            .collect::<Result<Vec<_>, _>>()?;
        before.reverse();
        let mut rows = before;
        if after_count > 0 {
            let mut after_q = exec.sql();
            push_history_window_base(&mut after_q, &request);
            after_q
                .push(" AND seq > ")
                .bind(around_seq.as_i64())
                .push(" ORDER BY seq ASC LIMIT ")
                .bind(after_limit);
            let after = exec
                .fetch_all(after_q)
                .await?
                .iter()
                .map(MessageRow::from_db_row)
                .collect::<Result<Vec<_>, _>>()?;
            rows.extend(after);
        }
        rows.sort_by_key(|row| row.seq);
        rows.truncate(request.limit);
        rows
    } else if let Some(after_seq) = request.after_seq {
        let mut q = exec.sql();
        push_history_window_base(&mut q, &request);
        q.push(" AND seq > ").bind(after_seq.as_i64());
        if let Some(before_seq) = request.before_seq {
            q.push(" AND seq < ").bind(before_seq.as_i64());
        }
        q.push(" ORDER BY seq ASC LIMIT ").bind(limit);
        exec.fetch_all(q)
            .await?
            .iter()
            .map(MessageRow::from_db_row)
            .collect::<Result<Vec<_>, _>>()?
    } else {
        // The newest Messages are read newest first and reversed into the
        // ascending order every window answer uses.
        let mut q = exec.sql();
        push_history_window_base(&mut q, &request);
        if let Some(before_seq) = request.before_seq {
            q.push(" AND seq < ").bind(before_seq.as_i64());
        }
        q.push(" ORDER BY seq DESC LIMIT ").bind(limit);
        let mut rows = exec
            .fetch_all(q)
            .await?
            .iter()
            .map(MessageRow::from_db_row)
            .collect::<Result<Vec<_>, _>>()?;
        rows.reverse();
        rows
    };
    rows.into_iter()
        .map(MessageRow::into_view)
        .collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

/// Aggregates Run token usage totals per Bot directly in SQL across all time,
/// the trailing 30 days, and the trailing 7 days using dialect-safe saturating
/// integer sums.
async fn read_bot_usages(
    exec: &mut DbExec<'_>,
    bot: Option<Id>,
    now: Timestamp,
) -> Result<HashMap<Id, BotUsage>, StoreError> {
    const DAY_MICROS: i64 = 24 * 60 * 60 * 1_000_000;
    const TOTAL_SUMS: [(&str, &str, &str, &str); 5] = [
        ("usage_uncached_input", "t_ui", "t_ui_hi", "t_ui_lo"),
        ("usage_cache_read", "t_cr", "t_cr_hi", "t_cr_lo"),
        ("usage_cache_write", "t_cw", "t_cw_hi", "t_cw_lo"),
        ("usage_output", "t_out", "t_out_hi", "t_out_lo"),
        ("usage_reasoning", "t_rsn", "t_rsn_hi", "t_rsn_lo"),
    ];
    const MONTH_SUMS: [(&str, &str, &str, &str); 5] = [
        (
            "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_30 THEN usage_uncached_input ELSE 0 END",
            "m_ui",
            "m_ui_hi",
            "m_ui_lo",
        ),
        (
            "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_30 THEN usage_cache_read ELSE 0 END",
            "m_cr",
            "m_cr_hi",
            "m_cr_lo",
        ),
        (
            "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_30 THEN usage_cache_write ELSE 0 END",
            "m_cw",
            "m_cw_hi",
            "m_cw_lo",
        ),
        (
            "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_30 THEN usage_output ELSE 0 END",
            "m_out",
            "m_out_hi",
            "m_out_lo",
        ),
        (
            "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_30 THEN usage_reasoning ELSE 0 END",
            "m_rsn",
            "m_rsn_hi",
            "m_rsn_lo",
        ),
    ];
    const WEEK_SUMS: [(&str, &str, &str, &str); 5] = [
        (
            "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_7 THEN usage_uncached_input ELSE 0 END",
            "w_ui",
            "w_ui_hi",
            "w_ui_lo",
        ),
        (
            "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_7 THEN usage_cache_read ELSE 0 END",
            "w_cr",
            "w_cr_hi",
            "w_cr_lo",
        ),
        (
            "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_7 THEN usage_cache_write ELSE 0 END",
            "w_cw",
            "w_cw_hi",
            "w_cw_lo",
        ),
        (
            "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_7 THEN usage_output ELSE 0 END",
            "w_out",
            "w_out_hi",
            "w_out_lo",
        ),
        (
            "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_7 THEN usage_reasoning ELSE 0 END",
            "w_rsn",
            "w_rsn_hi",
            "w_rsn_lo",
        ),
    ];

    let now_micros = now.as_microseconds();
    let thirty_days = now_micros.saturating_sub(30 * DAY_MICROS);
    let seven_days = now_micros.saturating_sub(7 * DAY_MICROS);
    let dialect = exec.dialect();
    let mut q = exec.sql();
    q.push("WITH bounds(now_at, cut_30, cut_7) AS (SELECT CAST(")
        .bind(now_micros)
        .push(" AS BIGINT), CAST(")
        .bind(thirty_days)
        .push(" AS BIGINT), CAST(")
        .bind(seven_days)
        .push(
            " AS BIGINT)) SELECT bot_id, MIN(started_at) AS min_started, MAX(started_at) AS max_started, \
             CAST(COALESCE(MAX(CASE WHEN usage_uncached_input < 0 OR usage_cache_read < 0 OR usage_cache_write < 0 \
             OR usage_output < 0 OR usage_reasoning < 0 THEN 1 ELSE 0 END), 0) AS BIGINT) AS has_negative",
        );
    for &(expr, pg, hi, lo) in TOTAL_SUMS
        .iter()
        .chain(MONTH_SUMS.iter())
        .chain(WEEK_SUMS.iter())
    {
        push_saturating_sum(&mut q, dialect, expr, pg, hi, lo);
    }
    q.push(" FROM runs CROSS JOIN bounds WHERE ")
        .where_space()
        .push("started_at IS NOT NULL");
    if let Some(bot) = bot {
        q.push(" AND bot_id = ").bind(bot);
    }
    q.push(" GROUP BY bot_id");

    let decode_usage = |row: &crate::db::DbRow,
                        specs: &[(&str, &str, &str, &str); 5]|
     -> Result<Usage, StoreError> {
        Ok(Usage {
            uncached_input: read_saturating_sum(row, dialect, specs[0].1, specs[0].2, specs[0].3)?,
            cache_read: read_saturating_sum(row, dialect, specs[1].1, specs[1].2, specs[1].3)?,
            cache_write: read_saturating_sum(row, dialect, specs[2].1, specs[2].2, specs[2].3)?,
            output: read_saturating_sum(row, dialect, specs[3].1, specs[3].2, specs[3].3)?,
            reasoning: read_saturating_sum(row, dialect, specs[4].1, specs[4].2, specs[4].3)?,
        })
    };

    let mut usages = HashMap::new();
    for row in exec.fetch_all(q).await? {
        let bot_id = row
            .get_str("bot_id")?
            .parse::<Id>()
            .map_err(|_| corrupt("invalid bot_id in runs"))?;
        if row.get_i64("has_negative")? != 0 {
            return Err(corrupt("negative usage count in runs"));
        }
        let min_started = Timestamp::from_microseconds(row.get_i64("min_started")?)
            .ok_or_else(|| corrupt("invalid min started_at in runs"))?;
        let _max_started = Timestamp::from_microseconds(row.get_i64("max_started")?)
            .ok_or_else(|| corrupt("invalid max started_at in runs"))?;
        usages.insert(
            bot_id,
            BotUsage {
                total: decode_usage(&row, &TOTAL_SUMS)?,
                last_30_days: decode_usage(&row, &MONTH_SUMS)?,
                last_7_days: decode_usage(&row, &WEEK_SUMS)?,
                since: Some(min_started),
                ..BotUsage::default()
            },
        );
    }
    Ok(usages)
}
