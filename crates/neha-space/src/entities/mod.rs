//! The versioned `space_entities` write model.
//!
//! Events remain authoritative. This module only derives cache rows from the
//! already validated touched-state delta and writes them in the append's own
//! transaction.

mod dto;
mod hydrate;
mod materialize;
#[cfg(feature = "postgres")]
mod postgres;
mod sqlite;
#[cfg(test)]
mod tests;

use neha::id::Id;
use neha::seq::Seq;

pub(crate) use dto::EntityPayload;
pub(crate) use dto::{AccessDto, ActionDto, ApprovalCardDto, StepDto};
pub(crate) use dto::{ENTITY_DTO_VERSION, EntityKindName};
#[cfg(test)]
pub(crate) use hydrate::hydrate_hot_state;
pub(crate) use hydrate::hydrate_hot_state_checked;
pub(crate) use hydrate::recorded_computer;
#[cfg(test)]
pub(crate) use hydrate::verify_hot_state_parity;
pub(crate) use materialize::EntityMaterializer;
#[cfg(all(test, feature = "postgres"))]
pub(crate) use postgres::RUN_CHILDREN_DELETE_SQL;

use crate::projection::RunScope;

/// Writes coalesced entity mutations inside the caller's active transaction.
pub(crate) async fn write_entities(
    exec: &mut crate::db::DbExec<'_>,
    mutations: &[EntityMutation],
) -> Result<(), crate::store_error::StoreError> {
    if let Some(conn) = exec.sqlite_conn_mut() {
        return sqlite::write_entities(conn, mutations).await;
    }
    #[cfg(feature = "postgres")]
    if let Some((conn, space_id)) = exec.pg_conn_mut() {
        let space_id = space_id.and_then(Id::from_uuid).ok_or_else(|| {
            crate::store_error::StoreError::Corrupt(
                "PostgreSQL entity writes require a Space-scoped transaction".to_owned(),
            )
        })?;
        return postgres::write_entities(conn, space_id, mutations).await;
    }
    unreachable!("DbExec always holds either a SQLite or PostgreSQL connection")
}

/// One coalesced cache change. `kind` is always a catalog value, never
/// caller-provided text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EntityMutation {
    pub(crate) kind: EntityKindName,
    pub(crate) entity_id: String,
    pub(crate) dto_version: u16,
    pub(crate) change: EntityChange,
}

/// The final change to one entity row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EntityChange {
    Upsert {
        data_json: String,
        updated_seq: Seq,
    },
    Delete {
        updated_seq: Seq,
    },
    /// Deletes every tuple-key child of a run.
    DeleteRunChildren {
        run: Id,
        updated_seq: Seq,
    },
    /// Deletes every Run a cascade removes and its tuple-key children,
    /// resolved from the projection tables inside the same transaction instead
    /// of from a Hot State Run view.
    DeleteRunScope {
        scope: RunScope,
    },
}

/// The entity kinds keyed by a Run prefix, deleted with every Run.
pub(crate) const RUN_TUPLE_KINDS: [EntityKindName; 5] = [
    EntityKindName::RunReply,
    EntityKindName::RunSteer,
    EntityKindName::RunAnswer,
    EntityKindName::ReplySeq,
    EntityKindName::WaitSkip,
];
