//! PostgreSQL projection writes inside the caller's append transaction.

use neha::id::Id;
use sqlx::Row;
use sqlx::postgres::PgConnection;

use super::*;
use crate::postgres::{PgQuery, space_raw_query};
use crate::store::StoreError;

const MAX_BATCH_ROWS: usize = 500;
const MAX_BINDS: usize = 65_535;

pub(crate) async fn write_projections(
    transaction: &mut PgConnection,
    space_id: Id,
    mutations: &[ProjectionMutation],
) -> Result<(), StoreError> {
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
            .collect::<Vec<_>>();
        for chunk in rows.chunks(
            (MAX_BINDS / table.primary_key().len().max(1))
                .min(MAX_BATCH_ROWS)
                .min((MAX_BINDS / chunk_width(rows.first().copied())).max(1)),
        ) {
            upsert_rows(transaction, space_id, chunk).await?;
        }
    }
    for mutation in mutations {
        match mutation {
            ProjectionMutation::MessageCompaction {
                message_id,
                compacted,
                summary,
            } => {
                space_raw_query(
                    space_id,
                    "UPDATE proj_messages SET compacted = $2, compacted_summary = $3 \
                     WHERE space_id = $1 AND message_id = $4",
                )
                .bind(*space_id.as_uuid())
                .bind(i64::from(*compacted))
                .bind(summary.as_deref())
                .bind(message_id.to_string())
                .execute(&mut *transaction)
                .await?;
            }
            ProjectionMutation::RefreshThreadRunStatus { chat_id, thread_id } => {
                refresh_thread_status(transaction, space_id, *chat_id, *thread_id).await?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn chunk_width(row: Option<&dyn ProjectionRow>) -> usize {
    row.map_or(1, |row| row.values().len().max(1))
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
        ProjectionMutation::RunDelete {
            run_id, actions, ..
        } => {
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
                    },
                );
            }
            query.execute(&mut *transaction).await?;
        }
    }
    Ok(())
}

async fn upsert_rows(
    transaction: &mut PgConnection,
    space_id: Id,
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
    let mut sql = format!("INSERT INTO {} (space_id, ", table.name());
    sql.push_str(&first.columns().join(", "));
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
        .columns()
        .iter()
        .filter(|column| !first.table().primary_key().contains(column))
        .map(|column| format!("{column} = excluded.{column}"))
        .collect::<Vec<_>>()
        .join(", ");
    sql.push_str(" ON CONFLICT(space_id, ");
    sql.push_str(&first.table().primary_key().join(", "));
    sql.push_str(") DO UPDATE SET ");
    sql.push_str(&updates);
    let mut query = space_raw_query(space_id, &sql).bind(*space_id.as_uuid());
    for row in rows {
        for value in row.values() {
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
    let rows = space_raw_query(
        space_id,
        "SELECT status FROM proj_runs WHERE space_id = $1 AND chat_id = $2 AND thread_id = $3 \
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
