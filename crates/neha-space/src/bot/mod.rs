//! The Bot domain: its Run engine, automation, approvals, and command handlers.
//!
//! The Built-in Bot runs in-process. [`run`] owns the per-Bot Run queue and
//! the Model loop; [`automation`] owns Standing Work scheduling and expiry;
//! `approval` owns lasting Rules and consent derivation; `memory` owns the
//! Memory rules the loop and the command handlers share; `secret` owns the
//! high-confidence credential shapes Auto review masks and `remember` refuses;
//! `management`, `commands`, and [`expiry`] hold the Bot-facing command and
//! background entry points. `commands` and `plane` remain the shared client
//! command authority, while this module owns the Bot-specific handlers.

pub(crate) mod approval;
pub(crate) mod automation;
pub(crate) mod commands;
pub(crate) mod computer_access;
pub(crate) mod expiry;
pub(crate) mod management;
pub(crate) mod memory;
pub(crate) mod process_sessions;
pub(crate) mod run;
pub(crate) mod secret;
