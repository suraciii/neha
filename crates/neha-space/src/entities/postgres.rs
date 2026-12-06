//! PostgreSQL `space_entities` writes inside the caller's append transaction.

use neha::id::Id;
use neha::seq::Seq;
use sqlx::postgres::PgConnection;

use super::{EntityChange, EntityKindName, EntityMutation};
use crate::postgres::space_raw_query;
use crate::store::StoreError;

const MAX_BATCH_ROWS: usize = 500;
const MAX_BINDS: usize = 65_535;
pub(crate) const RUN_CHILDREN_DELETE_SQL: &str = "DELETE FROM space_entities WHERE space_id = $1 AND kind = $2 \
     AND (entity_id COLLATE \"C\") >= $3 AND (entity_id COLLATE \"C\") < $4";
const RUN_TUPLE_KINDS: [EntityKindName; 6] = [
    EntityKindName::RunStep,
    EntityKindName::RunReply,
    EntityKindName::RunSteer,
    EntityKindName::RunAnswer,
    EntityKindName::ReplySeq,
    EntityKindName::WaitSkip,
];

pub(crate) async fn write_entities(
    transaction: &mut PgConnection,
    space_id: Id,
    mutations: &[EntityMutation],
) -> Result<(), StoreError> {
    for mutation in mutations {
        if let EntityChange::DeleteRunChildren {
            run,
            action_ids,
            updated_seq,
        } = &mutation.change
        {
            delete_run_children(transaction, space_id, *run, action_ids, *updated_seq).await?;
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
        let mut sql = String::from(
            "DELETE FROM space_entities WHERE space_id = $1 AND (kind, entity_id) IN (",
        );
        for index in 0..chunk.len() {
            if index > 0 {
                sql.push(',');
            }
            let placeholder = 2 + index * 2;
            sql.push_str(&format!("(${placeholder},${})", placeholder + 1));
        }
        sql.push(')');
        let mut query = space_raw_query(space_id, &sql).bind(*space_id.as_uuid());
        for (mutation, _) in chunk {
            query = query
                .bind(mutation.kind.as_str())
                .bind(mutation.entity_id.as_str());
        }
        query.execute(&mut *transaction).await?;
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
    for chunk in upserts.chunks((MAX_BINDS / 6).min(MAX_BATCH_ROWS)) {
        let mut sql = String::from(
            "INSERT INTO space_entities (space_id, kind, entity_id, dto_version, data_json, updated_seq) VALUES ",
        );
        for index in 0..chunk.len() {
            if index > 0 {
                sql.push(',');
            }
            let first = 2 + index * 5;
            sql.push_str(&format!(
                "($1,${},${},${},${},${})",
                first,
                first + 1,
                first + 2,
                first + 3,
                first + 4,
            ));
        }
        sql.push_str(
            " ON CONFLICT(space_id, kind, entity_id) DO UPDATE SET \
             dto_version = excluded.dto_version, data_json = excluded.data_json, \
             updated_seq = excluded.updated_seq",
        );
        let mut query = space_raw_query(space_id, &sql).bind(*space_id.as_uuid());
        for (mutation, data_json, updated_seq) in chunk {
            query = query
                .bind(mutation.kind.as_str())
                .bind(mutation.entity_id.as_str())
                .bind(i32::from(mutation.dto_version))
                .bind(*data_json)
                .bind(updated_seq.as_i64());
        }
        query.execute(&mut *transaction).await?;
    }
    Ok(())
}

async fn delete_run_children(
    transaction: &mut PgConnection,
    space_id: Id,
    run: Id,
    action_ids: &[Id],
    _updated_seq: Seq,
) -> Result<(), StoreError> {
    // Bound prefix ranges need custom planning to keep the C-collation
    // expression index in the plan on every supported PostgreSQL version.
    // This is transaction-local and costs six small plans per RunFinished.
    space_raw_query(space_id, "SET LOCAL plan_cache_mode = force_custom_plan")
        .execute(&mut *transaction)
        .await?;
    let prefix = format!("[\"{run}\",");
    let upper = format!("[\"{run}\"-");
    for kind in RUN_TUPLE_KINDS {
        space_raw_query(space_id, RUN_CHILDREN_DELETE_SQL)
            .bind(*space_id.as_uuid())
            .bind(kind.as_str())
            .bind(&prefix)
            .bind(&upper)
            .execute(&mut *transaction)
            .await?;
    }
    for chunk in action_ids.chunks(MAX_BATCH_ROWS) {
        let actions = chunk.iter().map(Id::to_string).collect::<Vec<_>>();
        space_raw_query(
            space_id,
            "DELETE FROM space_entities WHERE space_id = $1 AND kind = 'run_action' \
             AND entity_id = ANY($2)",
        )
        .bind(*space_id.as_uuid())
        .bind(actions)
        .execute(&mut *transaction)
        .await?;
    }
    Ok(())
}
