//! Internal persistence DTOs and Hot directory hydration from canonical SQL tables.
//!
//! Legacy `space_entities` rows were retired at schema 53; `dto` retains the
//! active-run/projection JSON DTOs plus decode-only legacy DTOs required for
//! in-place SQLite upgrades from pre-v52 databases.

pub mod dto;
pub mod hydrate;

pub use dto::EntityPayload;
pub use dto::{AccessDto, ActionDto, ApprovalCardDto, StepDto};
pub use dto::{ENTITY_DTO_VERSION, EntityKindName};
#[cfg(any(test, feature = "test-support"))]
pub use hydrate::hydrate_hot_state;
pub use hydrate::hydrate_hot_state_checked;
pub use hydrate::recorded_computer;
#[cfg(any(test, feature = "test-support"))]
pub use hydrate::verify_hot_state_parity;

#[cfg(test)]
mod tests;
