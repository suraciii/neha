//! Unified SQLite + PostgreSQL projection writes inside the caller's append transaction.

use std::collections::BTreeSet;

use neha::id::Id;
use neha::seq::Seq;
use sqlx::Row as _;
use sqlx::SqliteConnection;
use sqlx::sqlite::{Sqlite, SqliteArguments};

use super::{
    HOT_STATE_MANIFEST_VERSION, MAX_AUTHORITY_KIND_VERSION, ProjectionKey, ProjectionMutation,
    ProjectionRowData, ProjectionTable, ProjectionValue, RunScope,
};
use crate::db::{DbExec, DbVal, Dialect, Sql, batch_chunks};
use crate::store::sql_error::SqlError as StoreError;

const MAX_BATCH_ROWS: usize = 500;
const SQLITE_MAX_BINDS: usize = 999;
const POSTGRES_MAX_BINDS: usize = 65_535;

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

pub async fn write_marker(exec: &mut DbExec<'_>, seq: Seq) -> Result<(), StoreError> {
    ensure_scoped(exec)?;
    let seq_text = seq.as_i64().to_string();
    let authority_text = MAX_AUTHORITY_KIND_VERSION.to_string();
    let mut q = exec.sql();
    q.push("INSERT INTO meta (")
        .push_space_col()
        .push("key, value) VALUES (")
        .bind_space_col()
        .push("'projection_seq', ")
        .bind(seq_text.as_str())
        .push("), (")
        .bind_space_col()
        .push("'hot_state_manifest_version', ")
        .bind(HOT_STATE_MANIFEST_VERSION)
        .push("), (")
        .bind_space_col()
        .push("'max_authority_kind_version', ")
        .bind(authority_text.as_str())
        .push(")")
        .on_conflict(&["key"])
        .push(" DO UPDATE SET value = excluded.value");
    exec.execute(q).await?;
    Ok(())
}

/// Writes the Bot folder names ever reserved in this Space beside the
/// projection marker. It uses the existing `meta` key-value table, so the
/// tombstone needs no SQL migration and survives a cold open.
pub async fn write_used_bot_workspace_dirs(
    exec: &mut DbExec<'_>,
    directories: &std::collections::BTreeSet<String>,
) -> Result<(), StoreError> {
    ensure_scoped(exec)?;
    let value = serde_json::to_string(directories)
        .map_err(|_| StoreError::Corrupt("used Bot folders are not encodable".to_owned()))?;
    let mut q = exec.sql();
    q.push("INSERT INTO meta (")
        .push_space_col()
        .push("key, value) VALUES (")
        .bind_space_col()
        .push("'used_bot_workspace_dirs', ")
        .bind(value.as_str())
        .push(")")
        .on_conflict(&["key"])
        .push(" DO UPDATE SET value = excluded.value");
    exec.execute(q).await?;
    Ok(())
}

/// Persists the one-time watermark of a completed legacy Computer MCP rule
/// repair pass in the existing `meta` key-value table (no SQL migration).
pub async fn write_legacy_computer_mcp_rules_repaired_seq(
    exec: &mut DbExec<'_>,
    seq: Seq,
) -> Result<(), StoreError> {
    ensure_scoped(exec)?;
    let seq_text = seq.as_i64().to_string();
    let mut q = exec.sql();
    q.push("INSERT INTO meta (")
        .push_space_col()
        .push("key, value) VALUES (")
        .bind_space_col()
        .push("'legacy_computer_mcp_rules_repaired_seq', ")
        .bind(seq_text.as_str())
        .push(")")
        .on_conflict(&["key"])
        .push(" DO UPDATE SET value = excluded.value");
    exec.execute(q).await?;
    Ok(())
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

pub async fn write_projections(
    exec: &mut DbExec<'_>,
    mutations: &[ProjectionMutation],
) -> Result<(), StoreError> {
    ensure_scoped(exec)?;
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
    for mutation in mutations {
        if let ProjectionMutation::RunScopeDelete { scope } = mutation {
            collect_run_scope_threads(exec, scope, &mut thread_refreshes).await?;
        }
    }
    for child_first in [true, false] {
        for table in ProjectionTable::ALL {
            if table.child_first() != child_first {
                continue;
            }
            for mutation in mutations {
                if mutation.key().table != table || !mutation.is_delete() {
                    continue;
                }
                delete_one(exec, mutation).await?;
            }
        }
    }

    for table in ProjectionTable::ALL {
        let rows = mutations
            .iter()
            .filter_map(|mutation| mutation.row().filter(|row| row.table() == table))
            .map(ProjectionRowData::new)
            .collect::<Vec<_>>();
        if rows.is_empty() {
            continue;
        }
        if table == ProjectionTable::Messages
            && let Some(conn) = exec.sqlite_conn_mut()
        {
            // RETURNING gives the exact FTS rowid mapping; multi-row
            // RETURNING order is not a portable contract.
            for data in &rows {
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
            _ => {}
        }
    }
    for (chat_id, thread_id) in thread_refreshes {
        refresh_thread_status(exec, chat_id, thread_id).await?;
    }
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
                .bind(summary.as_deref())
                .push(" WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(*chat_id)
                .push(" AND seq = ")
                .bind(boundary_seq.as_i64());
            exec.execute(q).await?;
        }
    }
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

fn projection_val(value: &ProjectionValue) -> DbVal<'_> {
    match value {
        ProjectionValue::Text(value) => DbVal::Text(Some(value.as_str())),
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
            let mut q = exec.sql();
            q.push("DELETE FROM memories WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(*bot_id);
            exec.execute(q).await?;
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
        ProjectionMutation::BoardDelete(board_id) => {
            let mut pins = exec.sql();
            pins.push("DELETE FROM library_pins WHERE ")
                .where_space()
                .push("scope_id = ")
                .bind(*board_id);
            exec.execute(pins).await?;
            delete_by_primary_key(exec, mutation).await?;
        }
        ProjectionMutation::BotDelete(bot_id) => {
            let mut pins = exec.sql();
            pins.push("DELETE FROM library_pins WHERE ")
                .where_space()
                .push("scope_id = ")
                .bind(*bot_id);
            exec.execute(pins).await?;
            delete_by_primary_key(exec, mutation).await?;
        }
        ProjectionMutation::SpaceUserDelete(user_id) => {
            let mut pins = exec.sql();
            pins.push("DELETE FROM library_pins WHERE ")
                .where_space()
                .push("user_id = ")
                .bind(*user_id);
            exec.execute(pins).await?;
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
            q.bind(projection_val(value));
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
            if table == ProjectionTable::StandingFirings && *column == "seq" {
                // Status-only updates do not repeat StandingWorkFired.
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
                // delivery/preload upsert carries NULL `finished_at`.
                q.push("finished_at = COALESCE(excluded.finished_at, runs.finished_at)");
            } else {
                q.push(column).push(" = excluded.").push(column);
            }
        }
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
    let mut select = exec.sql();
    select
        .push("SELECT status FROM runs")
        .indexed_by("runs_chat_thread_seq")
        .push(" WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" AND thread_id = ")
        .bind(thread)
        .push(" AND subagent IS NULL ORDER BY seq DESC");
    let rows = exec.fetch_all(select).await?;
    let statuses = rows
        .iter()
        .map(|row| row.get_str("status"))
        .collect::<Result<Vec<_>, _>>()?;
    let status = if statuses.iter().any(|status| status == "waiting") {
        "waiting"
    } else if statuses
        .iter()
        .any(|status| matches!(status.as_str(), "queued" | "running"))
    {
        "working"
    } else if statuses.first().is_some_and(|status| status == "failed") {
        "failed"
    } else {
        "idle"
    };
    let mut update = exec.sql();
    update
        .push("UPDATE threads SET last_run_status = ")
        .bind(status)
        .push(" WHERE ")
        .where_space()
        .push("thread_id = ")
        .bind(thread);
    exec.execute(update).await?;
    Ok(())
}
