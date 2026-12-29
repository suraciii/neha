//! The Record domain: persisted read models, state, projections, and ports.
//!
//! The Record owns the Space's events, the projected state views, the commit
//! plan, and the backend-neutral persistence contracts. SQL implementations
//! live in `neha-record-sql`; Space keeps only the composition facade.

pub mod approval_text;
pub mod audience;
pub mod billing;
pub mod channel;
pub mod clock;
pub mod commit;
pub mod config;
pub mod conversation;
pub mod entities;
pub mod locks;
pub mod ownership;
#[cfg(any(test, feature = "test-support"))]
pub mod pause;
pub mod projection;
pub mod state;
pub mod store;
pub mod store_error;
pub mod wait_window;
