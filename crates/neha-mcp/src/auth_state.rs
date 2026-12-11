//! Deployment-wide transient authentication state and sliding-window budgets.
//!
//! Local and Standalone processes keep this state in memory. Cluster Hosting
//! uses PostgreSQL so independent root-domain replicas observe the same
//! one-time values and rate-limit counters. Space-owned ceremonies use the
//! same trait with its local implementation because their Owner Pod is the
//! single writer for their lifetime.

use std::collections::HashMap;
use std::sync::Arc;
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

/// Builds the process-local authentication state backend.
#[must_use]
pub fn local() -> Arc<dyn AuthStateBackend> {
    Arc::new(LocalAuthState::default())
}

#[derive(Default)]
struct LocalAuthState {
    values: tokio::sync::Mutex<HashMap<(String, String), StoredAuthState>>,
    rates: tokio::sync::Mutex<HashMap<(String, String), Vec<i64>>>,
}

impl AuthStateBackend for LocalAuthState {
    fn get<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let key = key.to_owned();
            let mut values = self.values.lock().await;
            let index = (kind, key);
            let Some(stored) = values.get(&index) else {
                return Ok(None);
            };
            if stored.expires_at <= unix_micros_now() {
                values.remove(&index);
                return Ok(None);
            }
            Ok(Some(stored.value.clone()))
        })
    }

    fn put<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        value: Vec<u8>,
        expires_at: i64,
    ) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let key = key.to_owned();
            self.values.lock().await.insert(
                (kind.to_owned(), key.to_owned()),
                StoredAuthState { value, expires_at },
            );
            Ok(())
        })
    }

    fn consume<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let key = key.to_owned();
            let mut values = self.values.lock().await;
            let Some(stored) = values.remove(&(kind, key)) else {
                return Ok(None);
            };
            if stored.expires_at <= unix_micros_now() {
                return Ok(None);
            }
            Ok(Some(stored.value))
        })
    }

    fn remove<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<bool, AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let key = key.to_owned();
            Ok(self
                .values
                .lock()
                .await
                .remove(&(kind.to_owned(), key.to_owned()))
                .is_some())
        })
    }

    fn entries<'a>(
        &'a self,
        kind: &'a str,
    ) -> BoxFuture<'a, Result<Vec<(String, StoredAuthState)>, AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let now = unix_micros_now();
            let mut values = self.values.lock().await;
            values.retain(|(held_kind, _), stored| held_kind != &kind || stored.expires_at > now);
            Ok(values
                .iter()
                .filter(|((held_kind, _), _)| held_kind == &kind)
                .map(|((_, key), stored)| (key.clone(), stored.clone()))
                .collect())
        })
    }

    fn update<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        expected: &'a [u8],
        value: Vec<u8>,
        expires_at: i64,
    ) -> BoxFuture<'a, Result<bool, AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let key = key.to_owned();
            let expected = expected.to_vec();
            let mut values = self.values.lock().await;
            let index = (kind, key);
            let Some(stored) = values.get(&index) else {
                return Ok(false);
            };
            if stored.expires_at <= unix_micros_now() || stored.value != expected {
                return Ok(false);
            }
            values.insert(index, StoredAuthState { value, expires_at });
            Ok(true)
        })
    }

    fn reserve_rate<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        window_seconds: i64,
        limit: u32,
        max_keys: usize,
        now_micros: i64,
    ) -> BoxFuture<'a, Result<RateLimitPermit, AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let key = key.to_owned();
            let now = now_micros;
            let window = window_seconds
                .max(1)
                .checked_mul(1_000_000)
                .unwrap_or(i64::MAX);
            let mut rates = self.rates.lock().await;
            rates.retain(|(held_kind, _), attempts| {
                if held_kind != &kind {
                    return true;
                }
                attempts.retain(|at| *at > now - window);
                !attempts.is_empty()
            });
            let index = (kind, key);
            let new_key = rates.get(&index).is_none_or(|attempts| attempts.is_empty());
            let keys = rates
                .keys()
                .filter(|(held_kind, _)| held_kind == &index.0)
                .count();
            if new_key && keys >= max_keys {
                return Ok(RateLimitPermit {
                    allowed: false,
                    window_start: now,
                });
            }
            let attempts = rates.entry(index).or_default();
            attempts.retain(|at| *at > now - window);
            if attempts.len() >= limit as usize {
                return Ok(RateLimitPermit {
                    allowed: false,
                    window_start: now,
                });
            }
            attempts.push(now);
            Ok(RateLimitPermit {
                allowed: true,
                window_start: now,
            })
        })
    }

    fn refund_rate<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        window_start: i64,
    ) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let key = key.to_owned();
            let mut rates = self.rates.lock().await;
            let index = (kind.to_owned(), key.to_owned());
            if let Some(attempts) = rates.get_mut(&index) {
                if let Some(position) = attempts
                    .iter()
                    .rposition(|attempt| *attempt == window_start)
                {
                    attempts.remove(position);
                }
                if attempts.is_empty() {
                    rates.remove(&index);
                }
            }
            Ok(())
        })
    }

    fn clear_rate<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let key = key.to_owned();
            self.rates
                .lock()
                .await
                .remove(&(kind.to_owned(), key.to_owned()));
            Ok(())
        })
    }

    fn sweep<'a>(&'a self) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async move {
            let now = unix_micros_now();
            self.values
                .lock()
                .await
                .retain(|_, stored| stored.expires_at > now);
            self.rates
                .lock()
                .await
                .retain(|_, attempts| attempts.iter().any(|at| *at > now - 86_400_000_000));
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_values_expire_and_consume_once() {
        let state = local();
        state
            .put(
                "challenge",
                "one",
                b"value".to_vec(),
                unix_micros_now() + 1_000_000,
            )
            .await
            .unwrap();
        assert_eq!(
            state.get("challenge", "one").await.unwrap(),
            Some(b"value".to_vec())
        );
        assert_eq!(
            state.consume("challenge", "one").await.unwrap(),
            Some(b"value".to_vec())
        );
        assert_eq!(state.consume("challenge", "one").await.unwrap(), None);
        state
            .put("challenge", "old", b"value".to_vec(), unix_micros_now() - 1)
            .await
            .unwrap();
        assert_eq!(state.get("challenge", "old").await.unwrap(), None);
    }

    #[tokio::test]
    async fn local_rate_limits_are_atomic_and_refundable() {
        let state = local();
        let now = unix_micros_now();
        let first = state
            .reserve_rate("login", "one", 900, 2, 10, now)
            .await
            .unwrap();
        let second = state
            .reserve_rate("login", "one", 900, 2, 10, now + 1)
            .await
            .unwrap();
        assert!(first.allowed && second.allowed);
        assert!(
            !state
                .reserve_rate("login", "one", 900, 2, 10, unix_micros_now())
                .await
                .unwrap()
                .allowed
        );
        state
            .refund_rate("login", "one", first.window_start)
            .await
            .unwrap();
        assert!(
            state
                .reserve_rate("login", "one", 900, 2, 10, now + 2)
                .await
                .unwrap()
                .allowed
        );
        assert!(
            !state
                .reserve_rate("login", "one", 900, 2, 10, now + 3)
                .await
                .unwrap()
                .allowed
        );
        state
            .refund_rate("login", "one", second.window_start)
            .await
            .unwrap();
        assert!(
            state
                .reserve_rate("login", "one", 900, 2, 10, now + 4)
                .await
                .unwrap()
                .allowed,
            "the recorded older reservation, not the newest one, was refunded"
        );
    }

    #[tokio::test]
    async fn local_rate_limit_pruning_is_scoped_to_the_requested_kind() {
        let state = local();
        let now = unix_micros_now();
        assert!(
            state
                .reserve_rate("hosting-login", "same", 900, 1, 10, now)
                .await
                .unwrap()
                .allowed
        );
        assert!(
            state
                .reserve_rate("hosting-device-poll", "same", 60, 1, 10, now + 61_000_000)
                .await
                .unwrap()
                .allowed
        );
        assert!(
            !state
                .reserve_rate("hosting-login", "same", 900, 1, 10, now + 62_000_000)
                .await
                .unwrap()
                .allowed,
            "a short device window must not erase the password budget"
        );
    }

    #[tokio::test]
    async fn local_rate_limit_capacity_is_scoped_by_kind() {
        let state = local();
        let now = unix_micros_now();
        for index in 0..10_000 {
            assert!(
                state
                    .reserve_rate(
                        "hosting-code",
                        &format!("email:{index}"),
                        900,
                        3,
                        usize::MAX,
                        now
                    )
                    .await
                    .unwrap()
                    .allowed
            );
        }
        assert!(
            state
                .reserve_rate("hosting-login", "owner@example.com", 900, 5, 10_000, now)
                .await
                .unwrap()
                .allowed,
            "email-code keys must not consume the login bucket"
        );
    }
}
