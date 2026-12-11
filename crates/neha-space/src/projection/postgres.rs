//! PostgreSQL projection writes inside the caller's append transaction.

use std::collections::BTreeSet;

use neha::id::Id;
use neha::seq::Seq;
use sqlx::Row;
use sqlx::postgres::PgConnection;

use super::*;
use crate::postgres::{PgQuery, space_raw_query, space_raw_query_scalar};
use crate::store::StoreError;

const MAX_BATCH_ROWS: usize = 500;
const MAX_BINDS: usize = 65_535;

pub(crate) async fn write_postgres_marker(
    transaction: &mut PgConnection,
    space_id: Id,
    seq: Seq,
) -> Result<(), StoreError> {
    space_raw_query(
        space_id,
        "INSERT INTO meta (space_id, key, value) VALUES \
         ($1, 'projection_seq', $2), ($1, 'hot_state_manifest_version', $3), \
         ($1, 'max_authority_kind_version', $4) \
         ON CONFLICT(space_id, key) DO UPDATE SET value = excluded.value",
    )
    .bind(*space_id.as_uuid())
    .bind(seq.as_i64().to_string())
    .bind(HOT_STATE_MANIFEST_VERSION)
    .bind(MAX_AUTHORITY_KIND_VERSION.to_string())
    .execute(&mut *transaction)
    .await?;
    Ok(())
}

pub(crate) async fn invalidate_postgres_marker(
    transaction: &mut PgConnection,
    space_id: Id,
) -> Result<(), StoreError> {
    space_raw_query(
        space_id,
        "DELETE FROM meta WHERE space_id = $1 AND key = ANY($2)",
    )
    .bind(*space_id.as_uuid())
    .bind(MARKER_KEYS.to_vec())
    .execute(&mut *transaction)
    .await?;
    Ok(())
}

pub(crate) async fn reset_postgres_projections(
    transaction: &mut PgConnection,
    space_id: Id,
) -> Result<(), StoreError> {
    invalidate_postgres_marker(transaction, space_id).await?;
    space_raw_query(space_id, "DELETE FROM space_entities WHERE space_id = $1")
        .bind(*space_id.as_uuid())
        .execute(&mut *transaction)
        .await?;
    space_raw_query(
        space_id,
        "DELETE FROM space_next_wakeups WHERE space_id = $1",
    )
    .bind(*space_id.as_uuid())
    .execute(&mut *transaction)
    .await?;
    for table in ProjectionTable::ALL {
        space_raw_query(
            space_id,
            &format!("DELETE FROM {} WHERE space_id = $1", table.name()),
        )
        .bind(*space_id.as_uuid())
        .execute(&mut *transaction)
        .await?;
    }
    Ok(())
}

#[doc(hidden)]
pub async fn write_projections(
    transaction: &mut PgConnection,
    space_id: Id,
    mutations: &[ProjectionMutation],
) -> Result<(), StoreError> {
    // A scoped Run delete refreshes each Thread it emptied once. The rows it
    // names must be read before the delete below removes them.
    let mut thread_refreshes = BTreeSet::new();
    for mutation in mutations {
        if let ProjectionMutation::RunScopeDelete { scope } = mutation {
            collect_run_scope_threads(transaction, space_id, scope, &mut thread_refreshes).await?;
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
                delete_one(transaction, space_id, mutation).await?;
            }
        }
    }
    for table in ProjectionTable::ALL {
        let rows = mutations
            .iter()
            .filter_map(|mutation| mutation.row().filter(|row| row.table() == table))
            .map(ProjectionRowData::new)
            .collect::<Vec<_>>();
        for chunk in rows.chunks(
            (MAX_BINDS / table.primary_key().len().max(1))
                .min(MAX_BATCH_ROWS)
                .min((MAX_BINDS / chunk_width(rows.first())).max(1)),
        ) {
            upsert_rows(transaction, space_id, chunk).await?;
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
                let current = space_raw_query_scalar::<Option<String>>(
                    space_id,
                    "SELECT thread_id FROM proj_runs WHERE space_id = $1 AND run_id = $2",
                )
                .bind(*space_id.as_uuid())
                .bind(run_id.to_string())
                .fetch_optional(&mut *transaction)
                .await?
                .flatten();
                let had_current = current.is_some();
                let thread = match current {
                    Some(thread) => Some(thread),
                    None => space_raw_query_scalar::<Option<String>>(
                        space_id,
                        "SELECT thread_id FROM proj_messages \
                         WHERE space_id = $1 AND message_id = $2 AND chat_id = $3 \
                           AND seq <= (SELECT seq FROM proj_runs WHERE space_id = $1 AND run_id = $4) \
                         ORDER BY seq DESC LIMIT 1",
                    )
                    .bind(*space_id.as_uuid())
                    .bind(message_id.to_string())
                    .bind(chat_id.to_string())
                    .bind(run_id.to_string())
                    .fetch_optional(&mut *transaction)
                    .await?
                    .flatten(),
                };
                if let Some(thread) = thread {
                    if !had_current {
                        space_raw_query(
                            space_id,
                            "UPDATE proj_runs SET thread_id = $2 WHERE space_id = $1 AND run_id = $3",
                        )
                        .bind(*space_id.as_uuid())
                        .bind(&thread)
                        .bind(run_id.to_string())
                        .execute(&mut *transaction)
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
        refresh_thread_status(transaction, space_id, chat_id, thread_id).await?;
    }
    for mutation in mutations {
        if let ProjectionMutation::MessageCompaction {
            chat_id,
            boundary_seq,
            compacted,
            summary,
        } = mutation
        {
            space_raw_query(
                space_id,
                "UPDATE proj_messages SET compacted = $2, compacted_summary = $3 \
                 WHERE space_id = $1 AND chat_id = $4 AND seq = $5",
            )
            .bind(*space_id.as_uuid())
            .bind(i64::from(*compacted))
            .bind(summary.as_deref())
            .bind(chat_id.to_string())
            .bind(boundary_seq.as_i64())
            .execute(&mut *transaction)
            .await?;
        }
    }
    Ok(())
}

fn chunk_width(row: Option<&ProjectionRowData<'_>>) -> usize {
    row.map_or(1, |row| row.values.len().max(1))
}

fn bind_value(query: PgQuery, value: ProjectionValue) -> PgQuery {
    match value {
        ProjectionValue::Text(value) => query.bind(value),
        ProjectionValue::Integer(value) => query.bind(value),
        ProjectionValue::Null => query.bind(None::<String>),
        ProjectionValue::NullInteger => query.bind(None::<i64>),
    }
}

async fn delete_one(
    transaction: &mut PgConnection,
    space_id: Id,
    mutation: &ProjectionMutation,
) -> Result<(), StoreError> {
    match mutation {
        ProjectionMutation::MessageCursorDelete { message_id, seq } => {
            space_raw_query(
                space_id,
                "DELETE FROM proj_message_cursors \
                 WHERE space_id = $1 AND message_id = $2 AND seq = $3",
            )
            .bind(*space_id.as_uuid())
            .bind(message_id.to_string())
            .bind(seq.as_i64())
            .execute(&mut *transaction)
            .await?;
        }
        ProjectionMutation::MessageScopeDelete { chat_id } => {
            space_raw_query(
                space_id,
                "DELETE FROM proj_message_cursors WHERE space_id = $1 AND chat_id = $2",
            )
            .bind(*space_id.as_uuid())
            .bind(chat_id.to_string())
            .execute(&mut *transaction)
            .await?;
            space_raw_query(
                space_id,
                "DELETE FROM proj_messages WHERE space_id = $1 AND chat_id = $2",
            )
            .bind(*space_id.as_uuid())
            .bind(chat_id.to_string())
            .execute(&mut *transaction)
            .await?;
        }
        ProjectionMutation::GroupThreadsDelete { group_id } => {
            space_raw_query(
                space_id,
                "DELETE FROM proj_threads WHERE space_id = $1 AND group_id = $2",
            )
            .bind(*space_id.as_uuid())
            .bind(group_id.to_string())
            .execute(&mut *transaction)
            .await?;
        }
        ProjectionMutation::ApprovalBotDelete { bot_id } => {
            space_raw_query(
                space_id,
                "DELETE FROM proj_approvals WHERE space_id = $1 AND bot_id = $2",
            )
            .bind(*space_id.as_uuid())
            .bind(bot_id.to_string())
            .execute(&mut *transaction)
            .await?;
        }
        ProjectionMutation::CompactionBotDelete { bot_id } => {
            space_raw_query(
                space_id,
                "DELETE FROM proj_compactions WHERE space_id = $1 AND bot_id = $2",
            )
            .bind(*space_id.as_uuid())
            .bind(bot_id.to_string())
            .execute(&mut *transaction)
            .await?;
        }
        ProjectionMutation::CompactionScopeDelete { chat_id } => {
            space_raw_query(
                space_id,
                "DELETE FROM proj_compactions WHERE space_id = $1 AND chat_id = $2",
            )
            .bind(*space_id.as_uuid())
            .bind(chat_id.to_string())
            .execute(&mut *transaction)
            .await?;
        }
        ProjectionMutation::PageDelete(page) => {
            space_raw_query(
                space_id,
                "DELETE FROM proj_page_versions WHERE space_id = $1 AND page_id = $2",
            )
            .bind(*space_id.as_uuid())
            .bind(page.to_string())
            .execute(&mut *transaction)
            .await?;
            space_raw_query(
                space_id,
                "DELETE FROM proj_pages WHERE space_id = $1 AND page_id = $2",
            )
            .bind(*space_id.as_uuid())
            .bind(page.to_string())
            .execute(&mut *transaction)
            .await?;
        }
        ProjectionMutation::PageVersionsDelete(page) => {
            space_raw_query(
                space_id,
                "DELETE FROM proj_page_versions WHERE space_id = $1 AND page_id = $2",
            )
            .bind(*space_id.as_uuid())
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
                space_raw_query(
                    space_id,
                    "DELETE FROM proj_run_actions WHERE space_id = $1 AND run_id = $2",
                )
                .bind(*space_id.as_uuid())
                .bind(run_id.to_string())
                .execute(&mut *transaction)
                .await?;
            } else if final_action_ids.len() <= MAX_BATCH_ROWS {
                let mut sql = String::from(
                    "DELETE FROM proj_run_actions WHERE space_id = $1 AND run_id = $2 \
                     AND action_id NOT IN (",
                );
                for index in 0..final_action_ids.len() {
                    if index > 0 {
                        sql.push(',');
                    }
                    sql.push_str(&format!("${}", index + 3));
                }
                sql.push(')');
                let mut query = space_raw_query(space_id, &sql)
                    .bind(*space_id.as_uuid())
                    .bind(run_id.to_string());
                for action in final_action_ids {
                    query = query.bind(action.to_string());
                }
                query.execute(&mut *transaction).await?;
            } else {
                for chunk in stale_action_ids.chunks(MAX_BATCH_ROWS) {
                    space_raw_query(
                        space_id,
                        "DELETE FROM proj_run_actions WHERE space_id = $1 AND run_id = $2 \
                         AND action_id = ANY($3)",
                    )
                    .bind(*space_id.as_uuid())
                    .bind(run_id.to_string())
                    .bind(chunk.iter().map(Id::to_string).collect::<Vec<_>>())
                    .execute(&mut *transaction)
                    .await?;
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
                space_raw_query_scalar::<Option<String>>(
                    space_id,
                    "SELECT thread_id FROM proj_runs WHERE space_id = $1 AND run_id = $2",
                )
                .bind(*space_id.as_uuid())
                .bind(run_id.to_string())
                .fetch_optional(&mut *transaction)
                .await?
                .flatten()
            } else {
                None
            };
            for chunk in actions.chunks(MAX_BATCH_ROWS) {
                space_raw_query(
                    space_id,
                    "DELETE FROM proj_run_actions WHERE space_id = $1 AND action_id = ANY($2)",
                )
                .bind(*space_id.as_uuid())
                .bind(chunk.iter().map(Id::to_string).collect::<Vec<_>>())
                .execute(&mut *transaction)
                .await?;
            }
            space_raw_query(
                space_id,
                "DELETE FROM proj_runs WHERE space_id = $1 AND run_id = $2",
            )
            .bind(*space_id.as_uuid())
            .bind(run_id.to_string())
            .execute(&mut *transaction)
            .await?;
            if let Some(thread) = thread.and_then(|thread| thread.parse().ok()) {
                refresh_thread_status(transaction, space_id, *chat_id, thread).await?;
            }
        }
        ProjectionMutation::RunScopeDelete { scope } => {
            let (predicate, bind_scope) = run_scope_filter(scope);
            let action_sql = format!(
                "DELETE FROM proj_run_actions WHERE space_id = $1 AND run_id IN \
                 (SELECT run_id FROM proj_runs WHERE space_id = $1 AND {predicate})"
            );
            bind_scope(
                space_raw_query(space_id, &action_sql).bind(*space_id.as_uuid()),
                scope,
            )
            .execute(&mut *transaction)
            .await?;
            let run_sql = format!("DELETE FROM proj_runs WHERE space_id = $1 AND {predicate}");
            bind_scope(
                space_raw_query(space_id, &run_sql).bind(*space_id.as_uuid()),
                scope,
            )
            .execute(&mut *transaction)
            .await?;
        }
        _ => {
            let key = mutation.key();
            let predicates = key
                .table
                .primary_key()
                .iter()
                .enumerate()
                .map(|(index, column)| format!("{column} = ${}", index + 2))
                .collect::<Vec<_>>()
                .join(" AND ");
            let sql = format!(
                "DELETE FROM {} WHERE space_id = $1 AND {predicates}",
                key.table.name()
            );
            let mut query = space_raw_query(space_id, &sql).bind(*space_id.as_uuid());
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

/// States a Run scope as one PostgreSQL predicate plus its `$2` binding.
fn run_scope_filter(scope: &RunScope) -> (&'static str, fn(PgQuery, &RunScope) -> PgQuery) {
    match scope {
        RunScope::Bot { .. } => ("(bot_id = $2 OR chat_id = ANY($3))", |query, scope| {
            let RunScope::Bot { bot, chats } = scope else {
                unreachable!("a Bot scope binds its Bot and owned Chats")
            };
            query
                .bind(bot.to_string())
                .bind(chats.iter().map(Id::to_string).collect::<Vec<_>>())
        }),
        RunScope::Chats(_) => ("chat_id = ANY($2)", |query, scope| {
            let RunScope::Chats(chats) = scope else {
                unreachable!("a Chat scope binds its Chats")
            };
            query.bind(chats.iter().map(Id::to_string).collect::<Vec<_>>())
        }),
    }
}

async fn collect_run_scope_threads(
    transaction: &mut PgConnection,
    space_id: Id,
    scope: &RunScope,
    refreshes: &mut BTreeSet<(Id, Id)>,
) -> Result<(), StoreError> {
    let (predicate, bind_scope) = run_scope_filter(scope);
    let sql = format!(
        "SELECT DISTINCT chat_id, thread_id FROM proj_runs \
         WHERE space_id = $1 AND {predicate} AND thread_id IS NOT NULL AND subagent IS NULL"
    );
    let rows = bind_scope(
        space_raw_query(space_id, &sql).bind(*space_id.as_uuid()),
        scope,
    )
    .fetch_all(&mut *transaction)
    .await?;
    for row in rows {
        let chat: String = row.try_get("chat_id")?;
        let thread: String = row.try_get("thread_id")?;
        if let (Ok(chat), Ok(thread)) = (chat.parse(), thread.parse()) {
            refreshes.insert((chat, thread));
        }
    }
    Ok(())
}

async fn upsert_rows(
    transaction: &mut PgConnection,
    space_id: Id,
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
    let mut sql = format!("INSERT INTO {} (space_id, ", table.name());
    sql.push_str(&first.row.columns().join(", "));
    sql.push_str(") VALUES ");
    for index in 0..rows.len() {
        if index > 0 {
            sql.push(',');
        }
        sql.push_str("($1,");
        for column in 0..width {
            if column > 0 {
                sql.push(',');
            }
            sql.push_str(&format!("${}", 2 + index * width + column));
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
    sql.push_str(" ON CONFLICT(space_id, ");
    sql.push_str(&first.row.table().primary_key().join(", "));
    sql.push_str(") DO UPDATE SET ");
    sql.push_str(&updates);
    let mut query = space_raw_query(space_id, &sql).bind(*space_id.as_uuid());
    for data in rows {
        for value in data.values.iter().cloned() {
            query = bind_value(query, value);
        }
    }
    query.execute(&mut *transaction).await?;
    Ok(())
}

async fn refresh_thread_status(
    transaction: &mut PgConnection,
    space_id: Id,
    chat: Id,
    thread: Id,
) -> Result<(), StoreError> {
    // SubagentDelivery has no subagent identity and stays visible.
    let rows = space_raw_query(
        space_id,
        "SELECT status FROM proj_runs WHERE space_id = $1 AND chat_id = $2 AND thread_id = $3 \
         AND subagent IS NULL \
         ORDER BY seq DESC",
    )
    .bind(*space_id.as_uuid())
    .bind(chat.to_string())
    .bind(thread.to_string())
    .fetch_all(&mut *transaction)
    .await?;
    let statuses = rows
        .iter()
        .map(|row| row.get::<String, _>("status"))
        .collect::<Vec<_>>();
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
    space_raw_query(
        space_id,
        "UPDATE proj_threads SET last_run_status = $2 WHERE space_id = $1 AND thread_id = $3",
    )
    .bind(*space_id.as_uuid())
    .bind(status)
    .bind(thread.to_string())
    .execute(&mut *transaction)
    .await?;
    Ok(())
}
