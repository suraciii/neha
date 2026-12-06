//! SQLite projection and FTS writes inside the caller's append transaction.

use neha::id::Id;
use sqlx::Row;
use sqlx::SqliteConnection;
use sqlx::sqlite::{Sqlite, SqliteArguments};

use super::*;
use crate::store::StoreError;

const MAX_BATCH_ROWS: usize = 500;
const MAX_BINDS: usize = 999;

pub(crate) async fn write_projections(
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
            .collect::<Vec<_>>();
        for chunk in rows.chunks(
            (MAX_BINDS / table.primary_key().len().max(1))
                .min(MAX_BATCH_ROWS)
                .min((MAX_BINDS / chunk_width(rows.first().copied())).max(1)),
        ) {
            if table == ProjectionTable::Messages {
                // RETURNING gives the exact FTS rowid mapping; multi-row
                // RETURNING order is not a portable contract.
                for row in chunk {
                    upsert_message(transaction, *row).await?;
                }
            } else {
                upsert_rows(transaction, chunk).await?;
            }
        }
    }
    for mutation in mutations {
        if let ProjectionMutation::MessageCompaction {
            message_id,
            compacted,
            summary,
        } = mutation
        {
            sqlx::query(
                "UPDATE proj_messages SET compacted = ?, compacted_summary = ? WHERE message_id = ?",
            )
            .bind(i64::from(*compacted))
            .bind(summary.as_deref())
            .bind(message_id.to_string())
            .execute(&mut **transaction)
            .await?;
        }
    }
    for mutation in mutations {
        if let ProjectionMutation::RefreshThreadRunStatus { chat_id, thread_id } = mutation {
            refresh_thread_status(transaction, *chat_id, *thread_id).await?;
        }
    }
    Ok(())
}

fn chunk_width(row: Option<&dyn ProjectionRow>) -> usize {
    row.map_or(1, |row| row.values().len().max(1))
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
        ProjectionMutation::RunDelete {
            run_id, actions, ..
        } => {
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
                    },
                );
            }
            query.execute(&mut *transaction).await?;
        }
    }
    Ok(())
}

async fn upsert_rows(
    transaction: &mut SqliteConnection,
    rows: &[&dyn ProjectionRow],
) -> Result<(), StoreError> {
    let Some(first) = rows.first() else {
        return Ok(());
    };
    let table = first.table();
    let width = first.values().len();
    debug_assert!(
        rows.iter()
            .all(|row| row.table() == table && row.values().len() == width)
    );
    let mut sql = format!("INSERT INTO {} (", table.name());
    sql.push_str(&first.columns().join(", "));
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
        .columns()
        .iter()
        .filter(|column| !first.table().primary_key().contains(column))
        .map(|column| format!("{column} = excluded.{column}"))
        .collect::<Vec<_>>()
        .join(", ");
    sql.push_str(" ON CONFLICT(");
    sql.push_str(&first.table().primary_key().join(", "));
    sql.push_str(") DO UPDATE SET ");
    sql.push_str(&updates);
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
    for row in rows {
        for value in row.values() {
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
    message: &dyn ProjectionRow,
) -> Result<(), StoreError> {
    let message_id = message.values()[0].clone();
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
    for value in message.values() {
        statement = bind_value(statement, value);
    }
    let inserted = statement.fetch_one(&mut *transaction).await?;
    let rowid = inserted.get::<i64, _>("rowid");
    let mut fts = sqlx::query(
        "INSERT INTO proj_messages_fts(rowid, message_id, chat_id, text_folded) VALUES (?, ?, ?, ?)",
    )
    .bind(rowid);
    fts = bind_value(fts, ProjectionValue::Text(message_id));
    fts = bind_value(fts, message.values()[1].clone());
    fts = bind_value(fts, message.values()[7].clone());
    fts.execute(&mut *transaction).await?;
    Ok(())
}

async fn refresh_thread_status(
    transaction: &mut SqliteConnection,
    chat: Id,
    thread: Id,
) -> Result<(), StoreError> {
    let statuses = sqlx::query_scalar::<_, String>(
        "SELECT status FROM proj_runs WHERE chat_id = ? AND thread_id = ? ORDER BY seq DESC",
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
