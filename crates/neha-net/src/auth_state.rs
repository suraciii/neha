//! Process-local authentication state backed by the operating system clock.
//!
//! The trait, value vocabulary, and clock-injected backend live in
//! [`neha::auth_state`]; this module supplies the production wall clock and
//! the default process-local backend.

use std::sync::Arc;

use neha::auth_state::{AuthStateBackend, local_with_clock};

pub use crate::clock::unix_micros_now;

/// Builds the process-local authentication state backend using the operating
/// system wall clock.
#[must_use]
pub fn local() -> Arc<dyn AuthStateBackend> {
    local_with_clock(Arc::new(crate::clock::unix_micros_now))
}
