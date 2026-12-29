//! Process-local authentication state re-exported for MCP OAuth.
//!
//! The storage trait, its value vocabulary, and the clock-injected backend
//! live in [`neha::auth_state`]; the operating-system default backend lives in
//! `neha-net`, and the Cluster PostgreSQL backend lives in `neha-host`
//! alongside the `auth_state` and `rate_limit_attempts` Host tables.

pub use neha::auth_state::{AuthStateBackend, AuthStateError, RateLimitPermit, StoredAuthState};
pub use neha_net::auth_state::{local, unix_micros_now};
