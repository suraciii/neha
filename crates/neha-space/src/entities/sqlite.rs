//! SQLite `space_entities` writes inside the caller's append transaction.

use neha::seq::Seq;
use sqlx::SqliteConnection;
use sqlx::sqlite::Sqlite;

use super::{EntityChange, EntityKindName, EntityMutation};
use crate::store::StoreError;

const MAX_BATCH_ROWS: usize = 500;
const MAX_BINDS: usize = 999;
const RUN_TUPLE_KINDS: [EntityKindName; 6] = [
    EntityKindName::RunStep,
    EntityKindName::RunReply,
    EntityKindName::RunSteer,
    EntityKindName::RunAnswer,
    EntityKindName::ReplySeq,
    EntityKindName::WaitSkip,
];

pub(crate) async fn write_entities(
    transaction: &mut sqlx::Transaction<'_, Sqlite>,
    mutations: &[EntityMutation],
) -> Result<(), StoreError> {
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
