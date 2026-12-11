//! The versioned `space_entities` write model.
//!
//! Events remain authoritative. This module only derives cache rows from the
//! already validated touched-state delta and writes them in the append's own
//! transaction.

#[doc(hidden)]
pub mod dto;
mod hydrate;
#[doc(hidden)]
pub mod materialize;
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
#[cfg(test)]
pub(crate) use hydrate::verify_hot_state_parity;
#[doc(hidden)]
pub use materialize::EntityMaterializer;
#[cfg(all(test, feature = "postgres"))]
pub(crate) use postgres::RUN_CHILDREN_DELETE_SQL;
#[cfg(feature = "postgres")]
#[doc(hidden)]
pub use postgres::write_entities as write_postgres_entities;
#[doc(hidden)]
pub use sqlite::write_entities as write_sqlite_entities;

use crate::projection::RunScope;

/// One coalesced cache change. `kind` is always a catalog value, never
/// caller-provided text.
#[derive(Clone, Debug, PartialEq, Eq)]
#[doc(hidden)]
pub struct EntityMutation {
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
