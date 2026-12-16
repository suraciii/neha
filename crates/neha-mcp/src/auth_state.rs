//! Process-local authentication state re-exported from the domain.
//!
//! The storage trait, its value vocabulary, and the process-local backend live
//! in [`neha::auth_state`]; the Cluster PostgreSQL backend lives in `neha-host`
//! alongside the `auth_state` and `rate_limit_attempts` Host tables.

pub use neha::auth_state::{
    AuthStateBackend, AuthStateError, RateLimitPermit, StoredAuthState, local, unix_micros_now,
};
