//! Deployment-wide transient authentication state and sliding-window budgets.
//!
//! The storage boundary and its value vocabulary live in the domain so the
//! Space and the Control Plane share one contract. The process-local backend
//! lives in `neha-mcp::auth_state`; the Cluster PostgreSQL backend lives in
//! `neha-host` alongside the `auth_state` and `rate_limit_attempts` Host tables.

use std::time::{SystemTime, UNIX_EPOCH};

use futures_util::future::BoxFuture;

/// Transient authentication storage failed.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct AuthStateError(String);

impl AuthStateError {
    /// Creates an authentication state storage error with the given message.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// One stored value and its Unix-microsecond expiry.
#[derive(Clone, Debug)]
pub struct StoredAuthState {
    /// The serialized value.
    pub value: Vec<u8>,
    /// The Unix-microsecond deadline.
    pub expires_at: i64,
}

/// Whether one rate-limit reservation entered the current window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimitPermit {
    /// Whether the request may proceed.
    pub allowed: bool,
    /// The reservation timestamp returned for a later refund.
    pub window_start: i64,
}

/// The storage boundary for short-lived authentication state.
///
/// Methods are object-safe through boxed futures. `consume` is the atomic
/// one-use operation; `update` compares the previous bytes so concurrent
/// settlements cannot both replace the same value.
pub trait AuthStateBackend: Send + Sync {
    /// Reads one live value.
    fn get<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AuthStateError>>;
    /// Stores one value until its Unix-microsecond deadline.
    fn put<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        value: Vec<u8>,
        expires_at: i64,
    ) -> BoxFuture<'a, Result<(), AuthStateError>>;
    /// Atomically removes and returns one live value.
    fn consume<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AuthStateError>>;
    /// Removes one value and reports whether it existed.
    fn remove<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<bool, AuthStateError>>;
    /// Lists the live values of one kind for bounded-ceremony cleanup.
    fn entries<'a>(
        &'a self,
        kind: &'a str,
    ) -> BoxFuture<'a, Result<Vec<(String, StoredAuthState)>, AuthStateError>>;
    /// Replaces a value only when its previous bytes still match.
    fn update<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        expected: &'a [u8],
        value: Vec<u8>,
        expires_at: i64,
    ) -> BoxFuture<'a, Result<bool, AuthStateError>>;
    /// Atomically reserves one attempt in a sliding window.
    fn reserve_rate<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        window_seconds: i64,
        limit: u32,
        max_keys: usize,
        now_micros: i64,
    ) -> BoxFuture<'a, Result<RateLimitPermit, AuthStateError>>;
    /// Returns one reservation identified by its timestamp.
    fn refund_rate<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        window_start: i64,
    ) -> BoxFuture<'a, Result<(), AuthStateError>>;
    /// Clears every attempt for one key.
    fn clear_rate<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<(), AuthStateError>>;
    /// Deletes expired values and old rate-limit attempts.
    fn sweep<'a>(&'a self) -> BoxFuture<'a, Result<(), AuthStateError>>;
}

/// Returns the process wall clock in Unix microseconds.
pub fn unix_micros_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_micros()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}
