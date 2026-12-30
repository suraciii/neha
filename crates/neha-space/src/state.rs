//! The Space's process-local runtime state.
//!
//! The state machine and its views live in `neha-record`; this module owns
//! only the Space's process-local runtime state that never enters the record.

pub mod runtime;
pub mod window_preview;
pub(crate) use runtime::SharedRuntime;
