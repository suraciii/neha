//! Bot-facing command handlers: Bots, Memory, Questions, Subagents, and Runs.
//!
//! These handlers are dispatched by the shared command router in
//! [`crate::commands`] and use its context, admission, and append helpers.
//! The Run engine they drive lives in [`crate::bot::run`].

pub(crate) mod approvals;
pub(crate) mod bots;
pub(crate) mod memory;
pub(crate) mod questions;
pub(crate) mod runs;
pub(crate) mod subagents;
