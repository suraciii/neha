//! SQLite projection and FTS writes inside the caller's append transaction.

use std::collections::BTreeSet;

use neha::id::Id;
use neha::seq::Seq;
use sqlx::Row;
use sqlx::SqliteConnection;
use sqlx::sqlite::{Sqlite, SqliteArguments};

use super::*;
use crate::store::StoreError;

const MAX_BATCH_ROWS: usize = 500;
const MAX_BINDS: usize = 999;

#[doc(hidden)]
pub async fn write_sqlite_marker(
    transaction: &mut sqlx::Transaction<'_, Sqlite>,
    seq: Seq,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO meta (key, value) VALUES \
         ('projection_seq', ?), ('hot_state_manifest_version', ?), \
         ('max_authority_kind_version', ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(seq.as_i64().to_string())
    .bind(HOT_STATE_MANIFEST_VERSION)
    .bind(MAX_AUTHORITY_KIND_VERSION.to_string())
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

#[doc(hidden)]
pub async fn invalidate_sqlite_marker(
    transaction: &mut sqlx::Transaction<'_, Sqlite>,
) -> Result<(), StoreError> {
    sqlx::query("DELETE FROM meta WHERE key IN ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')")
        .execute(&mut **transaction)
        .await?;
    Ok(())
}

#[doc(hidden)]
pub async fn reset_sqlite_projections(
    transaction: &mut sqlx::Transaction<'_, Sqlite>,
) -> Result<(), StoreError> {
    // The invalidation is committed before any rebuild batch. Once this
    // transaction commits, no previous or partially rebuilt cache is trusted.
    invalidate_sqlite_marker(transaction).await?;
    sqlx::query("DELETE FROM proj_messages_fts")
        .execute(&mut **transaction)
        .await?;
    sqlx::query("DELETE FROM space_entities")
        .execute(&mut **transaction)
        .await?;
    for table in ProjectionTable::ALL {
        sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {}", table.name())))
            .execute(&mut **transaction)
            .await?;
    }
    Ok(())
}

#[doc(hidden)]
pub async fn write_projections(
    transaction: &mut sqlx::Transaction<'_, Sqlite>,
    mutations: &[ProjectionMutation],
) -> Result<(), StoreError> {
    // FTS rows must be removed by the mirrored message rowid before the base
    // row disappears. UNINDEXED message_id is not an FTS deletion key.
    for mutation in mutations {
        if let ProjectionMutation::MessageDelete(id) = mutation {
            delete_fts(transaction, &id.to_string()).await?;
        }
    }
    // A scoped Run delete refreshes each Thread it emptied once. The rows it
    // names must be read before the delete below removes them.
    let mut thread_refreshes = BTreeSet::new();
    for mutation in mutations {
        if let ProjectionMutation::RunScopeDelete { scope } = mutation {
            collect_run_scope_threads(transaction, scope, &mut thread_refreshes).await?;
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
                delete_one(transaction, mutation).await?;
            }
        }
    }

    for table in ProjectionTable::ALL {
        let rows = mutations
            .iter()
            .filter_map(|mutation| mutation.row().filter(|row| row.table() == table))
            .map(ProjectionRowData::new)
            .collect::<Vec<_>>();
        for chunk in rows.chunks(chunk_row_limit(table, chunk_width(rows.first()))) {
            if table == ProjectionTable::Messages {
                // RETURNING gives the exact FTS rowid mapping; multi-row
                // RETURNING order is not a portable contract.
                for data in chunk {
                    upsert_message(transaction, data).await?;
                }
            } else {
                upsert_rows(transaction, chunk).await?;
            }
        }
    }
    for mutation in mutations {
        match mutation {
            ProjectionMutation::ResolveRunThread {
                run_id,
                chat_id,
                message_id,
                refresh_status,
                ..
            } => {
                let current = sqlx::query_scalar::<_, Option<String>>(
                    "SELECT thread_id FROM proj_runs WHERE run_id = ?",
                )
                .bind(run_id.to_string())
                .fetch_optional(&mut **transaction)
                .await?
                .flatten();
                let had_current = current.is_some();
                let thread = match current {
                    Some(thread) => Some(thread),
                    None => sqlx::query_scalar::<_, Option<String>>(
                        "SELECT thread_id FROM proj_messages \
                         WHERE message_id = ? AND chat_id = ? \
                           AND seq <= (SELECT seq FROM proj_runs WHERE run_id = ?) \
                         ORDER BY seq DESC LIMIT 1",
                    )
                    .bind(message_id.to_string())
                    .bind(chat_id.to_string())
                    .bind(run_id.to_string())
                    .fetch_optional(&mut **transaction)
                    .await?
                    .flatten(),
                };
                if let Some(thread) = thread {
                    if !had_current {
                        sqlx::query("UPDATE proj_runs SET thread_id = ? WHERE run_id = ?")
                            .bind(&thread)
                            .bind(run_id.to_string())
                            .execute(&mut **transaction)
                            .await?;
                    }
                    if *refresh_status && let Ok(thread) = thread.parse() {
                        thread_refreshes.insert((*chat_id, thread));
                    }
                }
            }
            ProjectionMutation::RefreshThreadRunStatus { chat_id, thread_id } => {
                thread_refreshes.insert((*chat_id, *thread_id));
            }
            _ => {}
        }
    }
    for (chat_id, thread_id) in thread_refreshes {
        refresh_thread_status(transaction, chat_id, thread_id).await?;
    }
    for mutation in mutations {
        if let ProjectionMutation::MessageCompaction {
            chat_id,
            boundary_seq,
            compacted,
            summary,
        } = mutation
        {
            sqlx::query(
                "UPDATE proj_messages SET compacted = ?, compacted_summary = ? \
                 WHERE chat_id = ? AND seq = ?",
            )
            .bind(i64::from(*compacted))
            .bind(summary.as_deref())
            .bind(chat_id.to_string())
            .bind(boundary_seq.as_i64())
            .execute(&mut **transaction)
            .await?;
        }
    }
    Ok(())
}

fn chunk_width(row: Option<&ProjectionRowData<'_>>) -> usize {
    row.map_or(1, |row| row.values.len().max(1))
}

pub(super) fn chunk_row_limit(table: ProjectionTable, width: usize) -> usize {
    (MAX_BINDS / table.primary_key().len().max(1))
        .min(MAX_BATCH_ROWS)
        .min((MAX_BINDS / width.max(1)).max(1))
}

fn bind_value<'q>(
    query: sqlx::query::Query<'q, Sqlite, SqliteArguments>,
    value: ProjectionValue,
) -> sqlx::query::Query<'q, Sqlite, SqliteArguments> {
    match value {
        ProjectionValue::Text(value) => query.bind(value),
        ProjectionValue::Integer(value) => query.bind(value),
        ProjectionValue::Null => query.bind(None::<String>),
        ProjectionValue::NullInteger => query.bind(None::<i64>),
    }
}

async fn delete_one(
    transaction: &mut SqliteConnection,
    mutation: &ProjectionMutation,
) -> Result<(), StoreError> {
    match mutation {
        ProjectionMutation::MessageDelete(id) => {
            sqlx::query("DELETE FROM proj_messages WHERE message_id = ?")
                .bind(id.to_string())
                .execute(&mut *transaction)
                .await?;
        }
        ProjectionMutation::MessageCursorDelete { message_id, seq } => {
            sqlx::query("DELETE FROM proj_message_cursors WHERE message_id = ? AND seq = ?")
                .bind(message_id.to_string())
                .bind(seq.as_i64())
                .execute(&mut *transaction)
                .await?;
        }
        ProjectionMutation::MessageScopeDelete { chat_id } => {
            sqlx::query("DELETE FROM proj_message_cursors WHERE chat_id = ?")
                .bind(chat_id.to_string())
                .execute(&mut *transaction)
                .await?;
            sqlx::query(
                "DELETE FROM proj_messages_fts WHERE rowid IN \
                 (SELECT rowid FROM proj_messages WHERE chat_id = ?)",
            )
            .bind(chat_id.to_string())
            .execute(&mut *transaction)
            .await?;
            sqlx::query("DELETE FROM proj_messages WHERE chat_id = ?")
                .bind(chat_id.to_string())
                .execute(&mut *transaction)
                .await?;
        }
        ProjectionMutation::GroupThreadsDelete { group_id } => {
            sqlx::query("DELETE FROM proj_threads WHERE group_id = ?")
                .bind(group_id.to_string())
                .execute(&mut *transaction)
                .await?;
        }
        ProjectionMutation::ApprovalBotDelete { bot_id } => {
            sqlx::query("DELETE FROM proj_approvals WHERE bot_id = ?")
                .bind(bot_id.to_string())
                .execute(&mut *transaction)
                .await?;
        }
        ProjectionMutation::CompactionBotDelete { bot_id } => {
            sqlx::query("DELETE FROM proj_compactions WHERE bot_id = ?")
                .bind(bot_id.to_string())
                .execute(&mut *transaction)
                .await?;
        }
        ProjectionMutation::CompactionScopeDelete { chat_id } => {
            sqlx::query("DELETE FROM proj_compactions WHERE chat_id = ?")
                .bind(chat_id.to_string())
                .execute(&mut *transaction)
                .await?;
        }
        ProjectionMutation::PageDelete(page) => {
            sqlx::query("DELETE FROM proj_page_versions WHERE page_id = ?")
                .bind(page.to_string())
                .execute(&mut *transaction)
                .await?;
            sqlx::query("DELETE FROM proj_pages WHERE page_id = ?")
                .bind(page.to_string())
                .execute(&mut *transaction)
                .await?;
        }
        ProjectionMutation::PageVersionsDelete(page) => {
            sqlx::query("DELETE FROM proj_page_versions WHERE page_id = ?")
                .bind(page.to_string())
                .execute(&mut *transaction)
                .await?;
        }
        ProjectionMutation::RunActionsReconcile {
            run_id,
            final_action_ids,
            stale_action_ids,
            delete_all,
        } => {
            if *delete_all {
                sqlx::query("DELETE FROM proj_run_actions WHERE run_id = ?")
                    .bind(run_id.to_string())
                    .execute(&mut *transaction)
                    .await?;
            } else if final_action_ids.len() < MAX_BINDS {
                let mut sql = String::from(
                    "DELETE FROM proj_run_actions WHERE run_id = ? AND action_id NOT IN (",
                );
                for index in 0..final_action_ids.len() {
                    if index > 0 {
                        sql.push(',');
                    }
                    sql.push('?');
                }
                sql.push(')');
                let mut query =
                    sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(run_id.to_string());
                for action in final_action_ids {
                    query = query.bind(action.to_string());
                }
                query.execute(&mut *transaction).await?;
            } else {
                for chunk in stale_action_ids.chunks(MAX_BINDS - 1) {
                    let mut sql = String::from(
                        "DELETE FROM proj_run_actions WHERE run_id = ? AND action_id IN (",
                    );
                    for index in 0..chunk.len() {
                        if index > 0 {
                            sql.push(',');
                        }
                        sql.push('?');
                    }
                    sql.push(')');
                    let mut query =
                        sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(run_id.to_string());
                    for action in chunk {
                        query = query.bind(action.to_string());
                    }
                    query.execute(&mut *transaction).await?;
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
                sqlx::query_scalar::<_, Option<String>>(
                    "SELECT thread_id FROM proj_runs WHERE run_id = ?",
                )
                .bind(run_id.to_string())
                .fetch_optional(&mut *transaction)
                .await?
                .flatten()
            } else {
                None
            };
            for chunk in actions.chunks(MAX_BINDS) {
                let mut sql = String::from("DELETE FROM proj_run_actions WHERE action_id IN (");
                for index in 0..chunk.len() {
                    if index > 0 {
                        sql.push(',');
                    }
                    sql.push('?');
                }
                sql.push(')');
                let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
                for action in chunk {
                    query = query.bind(action.to_string());
                }
                query.execute(&mut *transaction).await?;
            }
            sqlx::query("DELETE FROM proj_runs WHERE run_id = ?")
                .bind(run_id.to_string())
                .execute(&mut *transaction)
                .await?;
            if let Some(thread) = thread.and_then(|thread| thread.parse().ok()) {
                refresh_thread_status(&mut *transaction, *chat_id, thread).await?;
            }
        }
        ProjectionMutation::RunScopeDelete { scope } => {
            for (predicate, binds) in scope_predicates(scope) {
                let action_sql = format!(
                    "DELETE FROM proj_run_actions WHERE run_id IN \
                     (SELECT run_id FROM proj_runs WHERE {predicate})"
                );
                let mut query = sqlx::query(sqlx::AssertSqlSafe(action_sql.as_str()));
                for bind in &binds {
                    query = query.bind(bind.as_str());
                }
                query.execute(&mut *transaction).await?;
                let run_sql = format!("DELETE FROM proj_runs WHERE {predicate}");
                let mut query = sqlx::query(sqlx::AssertSqlSafe(run_sql.as_str()));
                for bind in &binds {
                    query = query.bind(bind.as_str());
                }
                query.execute(&mut *transaction).await?;
            }
        }
        _ => {
            let key = mutation.key();
            let predicates = key
                .table
                .primary_key()
                .iter()
                .map(|column| format!("{column} = ?"))
                .collect::<Vec<_>>()
                .join(" AND ");
            let sql = format!("DELETE FROM {} WHERE {predicates}", key.table.name());
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
            for part in key.parts {
                query = bind_value(
                    query,
                    match part {
                        ProjectionKey::Text(value) => ProjectionValue::Text(value),
                        ProjectionKey::Integer(value) => ProjectionValue::Integer(value),
                        ProjectionKey::Reconcile(_) => {
                            unreachable!("reconcile keys have dedicated delete statements")
                        }
                    },
                );
            }
            query.execute(&mut *transaction).await?;
        }
    }
    Ok(())
}

/// States one SQL predicate per statement's bind budget for a Run scope.
///
/// A Bot scope is one predicate. A Chat scope may name more Chats than one
/// SQLite statement accepts, so it becomes one predicate per chunk; every
/// statement still deletes by scope, never by Run.
fn scope_predicates(scope: &RunScope) -> Vec<(String, Vec<String>)> {
    match scope {
        RunScope::Bot { bot, chats } if chats.is_empty() => {
            vec![("bot_id = ?".to_owned(), vec![bot.to_string()])]
        }
        RunScope::Bot { bot, chats } => chats
            .chunks(MAX_BINDS - 1)
            .map(|chunk| {
                let placeholders = std::iter::repeat_n("?", chunk.len())
                    .collect::<Vec<_>>()
                    .join(",");
                let mut binds = Vec::with_capacity(chunk.len() + 1);
                binds.push(bot.to_string());
                binds.extend(chunk.iter().map(Id::to_string));
                (
                    format!("(bot_id = ? OR chat_id IN ({placeholders}))"),
                    binds,
                )
            })
            .collect(),
        RunScope::Chats(chats) => chats
            .chunks(MAX_BINDS)
            .map(|chunk| {
                let placeholders = std::iter::repeat_n("?", chunk.len())
                    .collect::<Vec<_>>()
                    .join(",");
                (
                    format!("chat_id IN ({placeholders})"),
                    chunk.iter().map(Id::to_string).collect(),
                )
            })
            .collect(),
    }
}

async fn collect_run_scope_threads(
    transaction: &mut SqliteConnection,
    scope: &RunScope,
    refreshes: &mut BTreeSet<(Id, Id)>,
) -> Result<(), StoreError> {
    for (predicate, binds) in scope_predicates(scope) {
        let sql = format!(
            "SELECT DISTINCT chat_id, thread_id FROM proj_runs \
             WHERE {predicate} AND thread_id IS NOT NULL AND subagent IS NULL"
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        for bind in &binds {
            query = query.bind(bind.as_str());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let chat: String = row.try_get("chat_id")?;
            let thread: String = row.try_get("thread_id")?;
            if let (Ok(chat), Ok(thread)) = (chat.parse(), thread.parse()) {
                refreshes.insert((chat, thread));
            }
        }
    }
    Ok(())
}

async fn upsert_rows(
    transaction: &mut SqliteConnection,
    rows: &[ProjectionRowData<'_>],
) -> Result<(), StoreError> {
    let Some(first) = rows.first() else {
        return Ok(());
    };
    let table = first.row.table();
    let width = first.values.len();
    debug_assert!(
        rows.iter()
            .all(|data| data.row.table() == table && data.values.len() == width)
    );
    let mut sql = format!("INSERT INTO {} (", table.name());
    sql.push_str(&first.row.columns().join(", "));
    sql.push_str(") VALUES ");
    for index in 0..rows.len() {
        if index > 0 {
            sql.push(',');
        }
        sql.push('(');
        for column in 0..width {
            if column > 0 {
                sql.push(',');
            }
            sql.push('?');
        }
        sql.push(')');
    }
    let updates = first
        .row
        .columns()
        .iter()
        .filter(|column| !first.row.table().primary_key().contains(column))
        .map(|column| {
            if table == ProjectionTable::StandingFirings && *column == "seq" {
                // Status-only updates do not repeat StandingWorkFired.
                format!("seq = COALESCE(excluded.seq, {}.seq)", table.name())
            } else if table == ProjectionTable::Runs && *column == "thread_id" {
                // An older snapshot has no captured Thread. Keep the row's
                // existing Thread instead of clearing it to NULL.
                "thread_id = CASE WHEN excluded.thread_id IS NOT NULL THEN excluded.thread_id                  WHEN excluded.seq > proj_runs.seq THEN NULL                  ELSE proj_runs.thread_id END"
                    .to_owned()
            } else {
                format!("{column} = excluded.{column}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    sql.push_str(" ON CONFLICT(");
    sql.push_str(&first.row.table().primary_key().join(", "));
    sql.push_str(") DO UPDATE SET ");
    sql.push_str(&updates);
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
    for data in rows {
        for value in data.values.iter().cloned() {
            query = bind_value(query, value);
        }
    }
    query.execute(&mut *transaction).await?;
    Ok(())
}

async fn delete_fts(transaction: &mut SqliteConnection, message: &str) -> Result<(), StoreError> {
    let rowid =
        sqlx::query_scalar::<_, i64>("SELECT rowid FROM proj_messages WHERE message_id = ?")
            .bind(message)
            .fetch_optional(&mut *transaction)
            .await?;
    if let Some(rowid) = rowid {
        sqlx::query("DELETE FROM proj_messages_fts WHERE rowid = ?")
            .bind(rowid)
            .execute(&mut *transaction)
            .await?;
    }
    Ok(())
}

async fn upsert_message(
    transaction: &mut SqliteConnection,
    data: &ProjectionRowData<'_>,
) -> Result<(), StoreError> {
    let message = data.row;
    let message_id = data.values[0].clone();
    let ProjectionValue::Text(message_id) = message_id else {
        unreachable!("message_id is text")
    };
    delete_fts(transaction, &message_id).await?;
    let mut sql = format!(
        "INSERT INTO proj_messages ({}) VALUES (",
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
    for value in data.values.iter().cloned() {
        statement = bind_value(statement, value);
    }
    let inserted = statement.fetch_one(&mut *transaction).await?;
    let rowid = inserted.get::<i64, _>("rowid");
    let mut fts = sqlx::query(
        "INSERT INTO proj_messages_fts(rowid, message_id, chat_id, text_folded) VALUES (?, ?, ?, ?)",
    )
    .bind(rowid);
    fts = bind_value(fts, ProjectionValue::Text(message_id));
    fts = bind_value(fts, data.values[1].clone());
    fts = bind_value(fts, data.values[7].clone());
    fts.execute(&mut *transaction).await?;
    Ok(())
}

async fn refresh_thread_status(
    transaction: &mut SqliteConnection,
    chat: Id,
    thread: Id,
) -> Result<(), StoreError> {
    // SubagentDelivery has no subagent identity and stays visible.
    let statuses = sqlx::query_scalar::<_, String>(
        "SELECT status FROM proj_runs WHERE chat_id = ? AND thread_id = ? \
         AND subagent IS NULL ORDER BY seq DESC",
    )
    .bind(chat.to_string())
    .bind(thread.to_string())
    .fetch_all(&mut *transaction)
    .await?;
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
    sqlx::query("UPDATE proj_threads SET last_run_status = ? WHERE thread_id = ?")
        .bind(status)
        .bind(thread.to_string())
        .execute(&mut *transaction)
        .await?;
    Ok(())
}
