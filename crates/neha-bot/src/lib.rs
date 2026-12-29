//! The Bot domain: its Run engine, automation, approvals, memory, and process
//! session rules.
//!
//! The Built-in Bot runs in-process. [`run`] owns the per-Bot Run queue and
//! the Model loop; [`automation`] owns Automation scheduling and expiry;
//! [`approval`] owns lasting Rules and consent derivation; [`memory`] owns the
//! Memory rules the loop and the command handlers share; [`expiry`] holds the
//! expiry policy and deadline rules; [`runtime`] holds process-local runtime
//! state that never enters the record. Every external capability the domain
//! needs — delivery, Model calls, Computers, blobs, secrets, and managed
//! processes — arrives through the narrow ports in [`ports`].
//!
//! The Bot-facing command handlers, delivery adapters, and background loop
//! entry points live in `neha-space::commands`.

pub mod approval;
pub mod automation;
pub mod computer_access;
pub mod concurrency;
pub mod error;
pub mod expiry;
pub mod memory;
pub mod ports;
pub mod process_events;
pub mod process_sessions;
pub mod run;
pub mod runtime;
