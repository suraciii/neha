//! SQLite `space_entities` writes inside the caller's append transaction.

use neha::seq::Seq;
use sqlx::Row;
use sqlx::SqliteConnection;
use sqlx::sqlite::Sqlite;

use super::{EntityChange, EntityKindName, EntityMutation, RUN_TUPLE_KINDS};
use crate::projection::RunScope;
use crate::store::StoreError;

const MAX_BATCH_ROWS: usize = 500;
const MAX_BINDS: usize = 999;
/// Two prefix bounds per Run leave room for the kind bind.
const RUN_PREFIXES_PER_STATEMENT: usize = (MAX_BINDS - 1) / 2;

pub(crate) async fn write_entities(
    transaction: &mut sqlx::Transaction<'_, Sqlite>,
    mutations: &[EntityMutation],
) -> Result<(), StoreError> {
    for mutation in mutations {
        if let EntityChange::DeleteRunScope { scope } = &mutation.change {
            delete_run_scope(transaction, scope).await?;
        }
    }
    for mutation in mutations {
        if let EntityChange::DeleteRunChildren {
            run,
            action_ids,
            updated_seq,
        } = &mutation.change
        {
            delete_run_children(transaction, *run, action_ids, *updated_seq).await?;
        }
    }
    let deletes = mutations
        .iter()
        .filter_map(|mutation| match &mutation.change {
            EntityChange::Delete { updated_seq } => Some((mutation, *updated_seq)),
            _ => None,
        })
        .collect::<Vec<_>>();
    for chunk in deletes.chunks((MAX_BINDS / 2).min(MAX_BATCH_ROWS)) {
        let mut sql = String::from("DELETE FROM space_entities WHERE (kind, entity_id) IN (");
        for index in 0..chunk.len() {
            if index > 0 {
                sql.push(',');
            }
            sql.push_str("(?,?)");
        }
        sql.push(')');
        // Only the placeholder count is dynamic; every business value is bound.
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        for (mutation, _) in chunk {
            query = query
                .bind(mutation.kind.as_str())
                .bind(mutation.entity_id.as_str());
        }
        query.execute(&mut **transaction).await?;
    }
    let upserts = mutations
        .iter()
        .filter_map(|mutation| match &mutation.change {
            EntityChange::Upsert {
                data_json,
                updated_seq,
            } => Some((mutation, data_json.as_str(), *updated_seq)),
            _ => None,
        })
        .collect::<Vec<_>>();
    for chunk in upserts.chunks((MAX_BINDS / 5).min(MAX_BATCH_ROWS)) {
        let mut sql = String::from(
            "INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) VALUES ",
        );
        for index in 0..chunk.len() {
            if index > 0 {
                sql.push(',');
            }
            sql.push_str("(?,?,?,?,?)");
        }
        sql.push_str(
            " ON CONFLICT(kind, entity_id) DO UPDATE SET dto_version = excluded.dto_version, \
             data_json = excluded.data_json, updated_seq = excluded.updated_seq",
        );
        // Only the placeholder count is dynamic; every business value is bound.
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        for (mutation, data_json, updated_seq) in chunk {
            query = query
                .bind(mutation.kind.as_str())
                .bind(mutation.entity_id.as_str())
                .bind(i64::from(mutation.dto_version))
                .bind(*data_json)
                .bind(updated_seq.as_i64());
        }
        query.execute(&mut **transaction).await?;
    }
    Ok(())
}

async fn delete_run_children(
    transaction: &mut SqliteConnection,
    run: neha::id::Id,
    action_ids: &[neha::id::Id],
    _updated_seq: Seq,
) -> Result<(), StoreError> {
    let prefix = format!("[\"{run}\",");
    let upper = format!("[\"{run}\"-");
    for kind in RUN_TUPLE_KINDS {
        sqlx::query(
            "DELETE FROM space_entities WHERE kind = ? AND entity_id >= ? AND entity_id < ?",
        )
        .bind(kind.as_str())
        .bind(&prefix)
        .bind(&upper)
        .execute(&mut *transaction)
        .await?;
    }
    for chunk in action_ids.chunks(MAX_BINDS) {
        let mut sql =
            String::from("DELETE FROM space_entities WHERE kind = 'run_action' AND entity_id IN (");
        for index in 0..chunk.len() {
            if index > 0 {
                sql.push(',');
            }
            sql.push('?');
        }
        sql.push(')');
        // Only the placeholder count is dynamic; every business value is bound.
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        for action in chunk {
            query = query.bind(action.to_string());
        }
        query.execute(&mut *transaction).await?;
    }
    Ok(())
}

async fn delete_run_scope(
    transaction: &mut SqliteConnection,
    scope: &RunScope,
) -> Result<(), StoreError> {
    let runs = scope_run_ids(transaction, scope).await?;
    if runs.is_empty() {
        return Ok(());
    }
    for chunk in runs.chunks(MAX_BINDS - 1) {
        delete_entities_by_id(transaction, EntityKindName::ActiveRun, chunk).await?;
    }
    for kind in RUN_TUPLE_KINDS {
        for chunk in runs.chunks(RUN_PREFIXES_PER_STATEMENT) {
            delete_entities_by_run_prefix(transaction, kind, chunk).await?;
        }
    }
    for chunk in runs.chunks(MAX_BINDS - 1) {
        delete_actions_of_runs(transaction, chunk).await?;
    }
    Ok(())
}

async fn scope_run_ids(
    transaction: &mut SqliteConnection,
    scope: &RunScope,
) -> Result<Vec<String>, StoreError> {
    match scope {
        RunScope::Bot(bot) => {
            let runs = sqlx::query_scalar("SELECT run_id FROM proj_runs WHERE bot_id = ?")
                .bind(bot.to_string())
                .fetch_all(&mut *transaction)
                .await?;
            Ok(runs)
        }
        RunScope::Chats(chats) => {
            let mut runs = Vec::new();
            for chunk in chats.chunks(MAX_BINDS) {
                let placeholders = std::iter::repeat_n("?", chunk.len())
                    .collect::<Vec<_>>()
                    .join(",");
                let sql = format!("SELECT run_id FROM proj_runs WHERE chat_id IN ({placeholders})");
                let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
                for chat in chunk {
                    query = query.bind(chat.to_string());
                }
                runs.extend(
                    query
                        .fetch_all(&mut *transaction)
                        .await?
                        .into_iter()
                        .map(|row| row.get::<String, _>("run_id")),
                );
            }
            Ok(runs)
        }
    }
}

async fn delete_entities_by_id(
    transaction: &mut SqliteConnection,
    kind: EntityKindName,
    ids: &[String],
) -> Result<(), StoreError> {
    let placeholders = std::iter::repeat_n("?", ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql =
        format!("DELETE FROM space_entities WHERE kind = ? AND entity_id IN ({placeholders})");
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(kind.as_str());
    for id in ids {
        query = query.bind(id.as_str());
    }
    query.execute(&mut *transaction).await?;
    Ok(())
}

async fn delete_entities_by_run_prefix(
    transaction: &mut SqliteConnection,
    kind: EntityKindName,
    runs: &[String],
) -> Result<(), StoreError> {
    let mut sql = String::from("DELETE FROM space_entities WHERE kind = ? AND (");
    for index in 0..runs.len() {
        if index > 0 {
            sql.push_str(" OR ");
        }
        sql.push_str("(entity_id >= ? AND entity_id < ?)");
    }
    sql.push(')');
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(kind.as_str());
    for run in runs {
        query = query
            .bind(format!("[\"{run}\","))
            .bind(format!("[\"{run}\"-"));
    }
    query.execute(&mut *transaction).await?;
    Ok(())
}

async fn delete_actions_of_runs(
    transaction: &mut SqliteConnection,
    runs: &[String],
) -> Result<(), StoreError> {
    let placeholders = std::iter::repeat_n("?", runs.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "DELETE FROM space_entities WHERE kind = ? AND entity_id IN \
         (SELECT action_id FROM proj_run_actions WHERE run_id IN ({placeholders}))"
    );
    let mut query =
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(EntityKindName::RunAction.as_str());
    for run in runs {
        query = query.bind(run.as_str());
    }
    query.execute(&mut *transaction).await?;
    Ok(())
}
