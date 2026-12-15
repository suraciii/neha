//! SSH Computers: hosts the Space reaches itself, with no process installed.
//!
//! The SSH protocol adapter lives in `neha-ssh`; this module keeps the Space's
//! historical `crate::ssh::*` paths and its test-support mock server.

pub use neha_ssh::*;
