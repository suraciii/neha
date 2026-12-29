//! Deployment-wide transient authentication state and sliding-window budgets.
//!
//! The trait and clock-injected backend live in [`neha::auth_state`]; the
//! operating-system default backend lives in `neha-net`; this module adds the
//! Cluster PostgreSQL backend when the `postgres` feature is enabled.

pub use neha::auth_state::{AuthStateBackend, AuthStateError, RateLimitPermit, StoredAuthState};
pub use neha_net::auth_state::{local, unix_micros_now};

#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "postgres")]
pub use postgres::{PostgresAuthState, RATE_LIMIT_LOCK_SQL, postgres};
