//! Internal persistence DTOs and Hot directory hydration from canonical SQL tables.
//!
//! `dto` retains the active-run and projection JSON DTOs that canonical columns
//! encode; legacy `space_entities` rows were retired at schema 53.

pub mod dto;
pub mod hydrate;

pub use dto::{AccessDto, ApprovalCardDto, StepDto};
#[cfg(any(test, feature = "test-support"))]
pub use hydrate::hydrate_hot_state;
pub use hydrate::hydrate_hot_state_checked;
pub use hydrate::recorded_computer;
#[cfg(any(test, feature = "test-support"))]
pub use hydrate::verify_hot_state_parity;

#[cfg(test)]
mod tests;
