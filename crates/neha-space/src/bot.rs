//! Compatibility facade for the Bot domain.
//!
//! The Bot engine, its ports, and their rules live in `neha-bot`; this module
//! keeps the Space's historical `crate::bot` paths. The delivery adapters and
//! command handlers that implement the ports live in [`crate::commands`].

#[allow(unused_imports)]
pub(crate) use neha_bot::{
    approval, automation, computer_access, error, expiry, memory, ports, process_events,
    process_sessions, run, runtime,
};
