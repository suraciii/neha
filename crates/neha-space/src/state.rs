//! The in-process projection of the record.
//!
//! The state machine and its views live in `neha-record`; this module keeps
//! the historical `neha_space::state` paths and re-exports the process-local
//! runtime state that never enters the record from `neha-bot`.

pub use neha_record::state::*;

pub mod runtime;
pub(crate) use runtime::SharedRuntime;
