//! The Bot domain: its Run engine, automation, approvals, and memory rules.
//!
//! The Built-in Bot runs in-process. [`run`] owns the per-Bot Run queue and
//! the Model loop; [`automation`] owns Standing Work scheduling and expiry;
//! `approval` owns lasting Rules and consent derivation; `memory` owns the
//! Memory rules the loop and the command handlers share. Auto review and
//! `remember` use the Space's shared credential scanner in
//! [`run::redaction`]. [`expiry`] holds the Bot-facing background entry
//! points. The Bot-facing command handlers and delivery adapters live in
//! [`crate::commands`].

pub(crate) mod approval;
pub(crate) mod automation;
pub(crate) mod computer_access;
pub(crate) mod error;
pub(crate) mod expiry;
pub(crate) mod memory;
pub(crate) mod process_events;
pub(crate) mod process_sessions;
pub(crate) mod run;
