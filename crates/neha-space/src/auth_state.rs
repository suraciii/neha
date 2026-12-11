//! Deployment-wide transient authentication state and sliding-window budgets.
//!
//! The trait and process-local backend live in [`neha_mcp::auth_state`]; the
//! Cluster PostgreSQL backend lives in `neha-host` alongside the `auth_state`
//! and `rate_limit_attempts` Host tables.

pub use neha_mcp::auth_state::{
    AuthStateBackend, AuthStateError, RateLimitPermit, StoredAuthState, local, unix_micros_now,
};
