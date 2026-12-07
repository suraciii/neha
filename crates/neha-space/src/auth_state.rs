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

#[cfg(feature = "postgres")]
use sqlx::Row;
#[cfg(feature = "postgres")]
use sqlx::postgres::PgPool;

/// Transient authentication storage failed.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct AuthStateError(String);

#[cfg(feature = "postgres")]
impl From<sqlx::Error> for AuthStateError {
    fn from(error: sqlx::Error) -> Self {
        Self(error.to_string())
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

/// Builds the Cluster Hosting authentication state backend.
#[cfg(feature = "postgres")]
#[must_use]
pub fn postgres(pool: PgPool) -> Arc<dyn AuthStateBackend> {
    Arc::new(PostgresAuthState { pool })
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

/// PostgreSQL authentication state for Cluster Hosting replicas.
#[cfg(feature = "postgres")]
pub struct PostgresAuthState {
    pool: PgPool,
}

#[cfg(feature = "postgres")]
impl AuthStateBackend for PostgresAuthState {
    fn get<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let key = key.to_owned();
            let value: Option<Vec<u8>> = sqlx::query_scalar(
                "SELECT value FROM auth_state \
                 WHERE kind = $1 AND key = $2 AND expires_at > $3",
            )
            .bind(&kind)
            .bind(&key)
            .bind(unix_micros_now())
            .fetch_optional(&self.pool)
            .await?;
            Ok(value)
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
            sqlx::query(
                "INSERT INTO auth_state (kind, key, value, expires_at) VALUES ($1, $2, $3, $4) \
                 ON CONFLICT(kind, key) DO UPDATE SET value = excluded.value, \
                 expires_at = excluded.expires_at",
            )
            .bind(&kind)
            .bind(&key)
            .bind(value)
            .bind(expires_at)
            .execute(&self.pool)
            .await?;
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
            let value: Option<Vec<u8>> = sqlx::query_scalar(
                "DELETE FROM auth_state WHERE kind = $1 AND key = $2 AND expires_at > $3 \
                 RETURNING value",
            )
            .bind(&kind)
            .bind(&key)
            .bind(unix_micros_now())
            .fetch_optional(&self.pool)
            .await?;
            Ok(value)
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
            let removed = sqlx::query("DELETE FROM auth_state WHERE kind = $1 AND key = $2")
                .bind(&kind)
                .bind(&key)
                .execute(&self.pool)
                .await?;
            Ok(removed.rows_affected() != 0)
        })
    }

    fn entries<'a>(
        &'a self,
        kind: &'a str,
    ) -> BoxFuture<'a, Result<Vec<(String, StoredAuthState)>, AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let rows = sqlx::query(
                "SELECT key, value, expires_at FROM auth_state \
                 WHERE kind = $1 AND expires_at > $2",
            )
            .bind(&kind)
            .bind(unix_micros_now())
            .fetch_all(&self.pool)
            .await?;
            Ok(rows
                .into_iter()
                .map(|row| {
                    Ok((
                        row.try_get("key")?,
                        StoredAuthState {
                            value: row.try_get("value")?,
                            expires_at: row.try_get("expires_at")?,
                        },
                    ))
                })
                .collect::<Result<Vec<_>, sqlx::Error>>()?)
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
            let updated = sqlx::query(
                "UPDATE auth_state SET value = $3, expires_at = $4 \
                 WHERE kind = $1 AND key = $2 AND value = $5 AND expires_at > $6",
            )
            .bind(&kind)
            .bind(&key)
            .bind(value)
            .bind(expires_at)
            .bind(&expected)
            .bind(unix_micros_now())
            .execute(&self.pool)
            .await?;
            Ok(updated.rows_affected() != 0)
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
            let window_seconds = window_seconds.max(1);
            let window = window_seconds.checked_mul(1_000_000).unwrap_or(i64::MAX);
            let cutoff = now_micros.saturating_sub(window);
            let mut transaction = self.pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock(734_220_100, (hashtextextended($1, 0) % 2147483647)::integer)")
                .bind(&kind)
                .execute(&mut *transaction)
                .await?;
            sqlx::query("DELETE FROM rate_limit_attempts WHERE kind = $1 AND at <= $2")
                .bind(&kind)
                .bind(cutoff)
                .execute(&mut *transaction)
                .await?;
            let existing: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM rate_limit_attempts \
                 WHERE kind = $1 AND key = $2 AND at > $3",
            )
            .bind(&kind)
            .bind(&key)
            .bind(cutoff)
            .fetch_one(&mut *transaction)
            .await?;
            if existing >= i64::from(limit) {
                transaction.commit().await?;
                return Ok(RateLimitPermit {
                    allowed: false,
                    window_start: now_micros,
                });
            }
            if existing == 0 {
                let keys: i64 = sqlx::query_scalar(
                    "SELECT COUNT(DISTINCT key) FROM rate_limit_attempts \
                     WHERE kind = $1 AND at > $2",
                )
                .bind(&kind)
                .bind(cutoff)
                .fetch_one(&mut *transaction)
                .await?;
                if max_keys != usize::MAX && keys >= max_keys as i64 {
                    transaction.commit().await?;
                    return Ok(RateLimitPermit {
                        allowed: false,
                        window_start: now_micros,
                    });
                }
            }
            sqlx::query("INSERT INTO rate_limit_attempts (kind, key, at) VALUES ($1, $2, $3)")
                .bind(&kind)
                .bind(&key)
                .bind(now_micros)
                .execute(&mut *transaction)
                .await?;
            transaction.commit().await?;
            Ok(RateLimitPermit {
                allowed: true,
                window_start: now_micros,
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
            let mut transaction = self.pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock(734_220_100, (hashtextextended($1, 0) % 2147483647)::integer)")
                .bind(&kind)
                .execute(&mut *transaction)
                .await?;
            sqlx::query(
                "DELETE FROM rate_limit_attempts WHERE id = ( \
                 SELECT id FROM rate_limit_attempts \
                 WHERE kind = $1 AND key = $2 AND at = $3 ORDER BY id DESC LIMIT 1)",
            )
            .bind(&kind)
            .bind(&key)
            .bind(window_start)
            .execute(&mut *transaction)
            .await?;
            transaction.commit().await?;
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
            let mut transaction = self.pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock(734_220_100, (hashtextextended($1, 0) % 2147483647)::integer)")
                .bind(&kind)
                .execute(&mut *transaction)
                .await?;
            sqlx::query("DELETE FROM rate_limit_attempts WHERE kind = $1 AND key = $2")
                .bind(&kind)
                .bind(&key)
                .execute(&mut *transaction)
                .await?;
            transaction.commit().await?;
            Ok(())
        })
    }

    fn sweep<'a>(&'a self) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async move {
            let now = unix_micros_now();
            sqlx::query("DELETE FROM auth_state WHERE expires_at <= $1")
                .bind(now)
                .execute(&self.pool)
                .await?;
            sqlx::query("DELETE FROM rate_limit_attempts WHERE at < $1")
                .bind(now - 86_400_000_000)
                .execute(&self.pool)
                .await?;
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

    #[tokio::test]
    async fn rate_limits_slide_across_aligned_window_boundaries() {
        let mut backends = vec![local()];
        #[cfg(feature = "postgres")]
        if let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") {
            let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
            backends.push(postgres((*pool).clone()));
        }
        let boundary = 1_800_000_000_000_000_i64;
        let times = [
            boundary - 1_000,
            boundary - 1_000,
            boundary - 1_000,
            boundary - 1_000,
            boundary + 1_000,
            boundary + 1_000,
        ];
        for backend in backends {
            for (index, at) in times.into_iter().enumerate() {
                let allowed = backend
                    .reserve_rate("sliding", "same-key", 900, 5, 10, at)
                    .await
                    .unwrap()
                    .allowed;
                assert_eq!(allowed, index < 5, "attempt {index} at {at}");
            }
        }
    }

    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn postgres_state_is_shared_and_one_use() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
        let first = postgres((*pool).clone());
        let second = postgres((*pool).clone());
        first
            .put(
                "challenge",
                "shared",
                b"value".to_vec(),
                unix_micros_now() + 60_000_000,
            )
            .await
            .unwrap();
        assert_eq!(
            second.consume("challenge", "shared").await.unwrap(),
            Some(b"value".to_vec())
        );
        assert_eq!(first.consume("challenge", "shared").await.unwrap(), None);
        for _ in 0..2 {
            assert!(
                first
                    .reserve_rate("login", "shared", 900, 2, 10, unix_micros_now())
                    .await
                    .unwrap()
                    .allowed
            );
        }
        assert!(
            !second
                .reserve_rate("login", "shared", 900, 2, 10, unix_micros_now())
                .await
                .unwrap()
                .allowed
        );
    }
}
