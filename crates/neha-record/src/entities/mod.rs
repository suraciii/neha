//! The versioned `space_entities` write model.
//!
//! Events remain authoritative. This module derives the pure entity DTOs,
//! hydration, and mutation types; the SQL writers stay in the hosting shell.

pub mod dto;
pub mod hydrate;
pub mod materialize;

use neha::id::Id;
use neha::seq::Seq;

pub use dto::EntityPayload;
pub use dto::{AccessDto, ActionDto, ApprovalCardDto, StepDto};
pub use dto::{ENTITY_DTO_VERSION, EntityKindName};
#[cfg(any(test, feature = "test-support"))]
pub use hydrate::hydrate_hot_state;
pub use hydrate::hydrate_hot_state_checked;
pub use hydrate::recorded_computer;
#[cfg(any(test, feature = "test-support"))]
pub use hydrate::verify_hot_state_parity;
pub use materialize::{DualWriteOptions, EntityMaterializer};

use crate::projection::RunScope;

/// One coalesced cache change. `kind` is always a catalog value, never
/// caller-provided text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntityMutation {
    pub kind: EntityKindName,
    pub entity_id: String,
    pub dto_version: u16,
    pub change: EntityChange,
}

/// The final change to one entity row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntityChange {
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
    /// Rolling-upgrade dual-write helper: deletes every `space_entities` row of
    /// kind `'memory'` whose `memory_id` belongs to `bot_id` in `memories`
    /// (runs before `write_projections` deletes the canonical rows).
    DeleteMemoryBot {
        bot_id: Id,
    },
    /// Rolling-upgrade dual-write helper: deletes every `space_entities` row of
    /// kind `'vault_request'` whose `request_id` belongs to `bot_id` in
    /// `vault_requests` (runs before `write_projections` deletes the rows).
    DeleteVaultRequestBot {
        bot_id: Id,
    },
    /// Rolling-upgrade dual-write helper: deletes every `space_entities` row of
    /// kind `'vault_request'` whose `request_id` belongs to `chat_id` in
    /// `vault_requests` (runs before `write_projections` deletes the rows).
    DeleteVaultRequestScope {
        chat_id: Id,
    },
}

/// The entity kinds keyed by a Run prefix, deleted with every Run.
pub const RUN_TUPLE_KINDS: [EntityKindName; 5] = [
    EntityKindName::RunReply,
    EntityKindName::RunSteer,
    EntityKindName::RunAnswer,
    EntityKindName::ReplySeq,
    EntityKindName::WaitSkip,
];

#[cfg(test)]
mod tests;
