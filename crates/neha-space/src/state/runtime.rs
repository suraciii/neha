//! Compatibility shim for process-local runtime state.
//!
//! The process-local state types live in `neha-bot`; this module keeps the
//! historical `crate::state::runtime` path.

pub(crate) use neha_bot::runtime::*;
