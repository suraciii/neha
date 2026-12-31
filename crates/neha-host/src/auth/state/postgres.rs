//! PostgreSQL authentication state for Cluster Hosting replicas.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use sqlx::Row;
use sqlx::postgres::PgPool;
use tokio::sync::Semaphore;

use super::{AuthStateBackend, AuthStateError, RateLimitPermit, StoredAuthState, unix_micros_now};

/// Advisory-lock statement that serializes reservations for one `(kind, key)`.
///
/// The lock is sharded by both fields through a NUL-free, length-prefixed
/// string so different keys of one kind never contend, and the lock domain
/// stays the existing two-argument [`neha_sql::advisory_locks::AUTH_RATE_LIMIT_LOCK`]
/// namespace (bound as `$1`, with `kind` as `$2` and `key` as `$3`).
/// `reserve_rate`, `refund_rate`, and `clear_rate` all take the same lock.
#[doc(hidden)]
pub const RATE_LIMIT_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock($1, \
     (hashtextextended(length($2)::text || ':' || $2 || ':' || $3, 0) % 2147483647)::integer)";

/// Maximum expired attempt rows deleted by one `sweep` statement.
const SWEEP_DELETE_BATCH: i64 = 5_000;

fn sqlx_error(error: sqlx::Error) -> AuthStateError {
    AuthStateError::new(error.to_string())
}

/// Returns the process-local permit count that bounds concurrent
/// authentication-state queries against the business pool.
fn rate_limit_permits(max_connections: u32) -> usize {
    usize::try_from((max_connections / 3).max(2)).unwrap_or(usize::MAX)
}

/// Serializes rate-limit operations for one `(kind, key)` on `transaction`.
async fn lock_rate_key(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    kind: &str,
    key: &str,
) -> Result<(), AuthStateError> {
    sqlx::query(RATE_LIMIT_LOCK_SQL)
        .bind(neha_sql::advisory_locks::AUTH_RATE_LIMIT_LOCK)
        .bind(kind)
        .bind(key)
        .execute(&mut **transaction)
        .await
        .map_err(sqlx_error)?;
    Ok(())
}

/// Builds the Cluster Hosting authentication state backend.
#[must_use]
pub fn postgres(pool: PgPool) -> Arc<dyn AuthStateBackend> {
    let permits = rate_limit_permits(pool.options().get_max_connections());
    Arc::new(PostgresAuthState {
        pool,
        gate: Arc::new(Semaphore::new(permits)),
    })
}

/// PostgreSQL authentication state for Cluster Hosting replicas.
///
/// It stays on the shared business pool and bounds its own concurrent queries
/// with a process-local semaphore, so a login or verification flood cannot
/// exhaust the pool's connections or touch the small control plane pool.
pub struct PostgresAuthState {
    pool: PgPool,
    gate: Arc<Semaphore>,
}

impl PostgresAuthState {
    async fn permit(&self) -> Result<tokio::sync::SemaphorePermit<'_>, AuthStateError> {
        self.gate
            .acquire()
            .await
            .map_err(|_| AuthStateError::new("the authentication state gate is closed"))
    }
}

impl AuthStateBackend for PostgresAuthState {
    fn get<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AuthStateError>> {
        Box::pin(async move {
            let _permit = self.permit().await?;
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
            .await
            .map_err(sqlx_error)?;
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
            let _permit = self.permit().await?;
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
            .await
            .map_err(sqlx_error)?;
            Ok(())
        })
    }

    fn consume<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AuthStateError>> {
        Box::pin(async move {
            let _permit = self.permit().await?;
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
            .await
            .map_err(sqlx_error)?;
            Ok(value)
        })
    }

    fn remove<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<bool, AuthStateError>> {
        Box::pin(async move {
            let _permit = self.permit().await?;
            let kind = kind.to_owned();
            let key = key.to_owned();
            let removed = sqlx::query("DELETE FROM auth_state WHERE kind = $1 AND key = $2")
                .bind(&kind)
                .bind(&key)
                .execute(&self.pool)
                .await
                .map_err(sqlx_error)?;
            Ok(removed.rows_affected() != 0)
        })
    }

    fn entries<'a>(
        &'a self,
        kind: &'a str,
    ) -> BoxFuture<'a, Result<Vec<(String, StoredAuthState)>, AuthStateError>> {
        Box::pin(async move {
            let _permit = self.permit().await?;
            let kind = kind.to_owned();
            let rows = sqlx::query(
                "SELECT key, value, expires_at FROM auth_state \
                 WHERE kind = $1 AND expires_at > $2",
            )
            .bind(&kind)
            .bind(unix_micros_now())
            .fetch_all(&self.pool)
            .await
            .map_err(sqlx_error)?;
            rows.into_iter()
                .map(|row| {
                    Ok((
                        row.try_get("key")?,
                        StoredAuthState {
                            value: row.try_get("value")?,
                            expires_at: row.try_get("expires_at")?,
                        },
                    ))
                })
                .collect::<Result<Vec<_>, sqlx::Error>>()
                .map_err(sqlx_error)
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
            let _permit = self.permit().await?;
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
            .await
            .map_err(sqlx_error)?;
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
            let _permit = self.permit().await?;
            let kind = kind.to_owned();
            let key = key.to_owned();
            let window_seconds = window_seconds.max(1);
            let window = window_seconds.checked_mul(1_000_000).unwrap_or(i64::MAX);
            let cutoff = now_micros.saturating_sub(window);
            let mut transaction = self.pool.begin().await.map_err(sqlx_error)?;
            lock_rate_key(&mut transaction, &kind, &key).await?;
            // Drop only this key's expired attempts, matching the
            // `(kind, key, at)` index instead of scanning the whole kind.
            sqlx::query(
                "DELETE FROM rate_limit_attempts WHERE kind = $1 AND key = $2 AND at <= $3",
            )
            .bind(&kind)
            .bind(&key)
            .bind(cutoff)
            .execute(&mut *transaction)
            .await
            .map_err(sqlx_error)?;
            let existing: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM rate_limit_attempts \
                 WHERE kind = $1 AND key = $2 AND at > $3",
            )
            .bind(&kind)
            .bind(&key)
            .bind(cutoff)
            .fetch_one(&mut *transaction)
            .await
            .map_err(sqlx_error)?;
            if existing >= i64::from(limit) {
                transaction.commit().await.map_err(sqlx_error)?;
                return Ok(RateLimitPermit {
                    allowed: false,
                    window_start: now_micros,
                });
            }
            if existing == 0 && max_keys != usize::MAX {
                let max_keys = i64::try_from(max_keys).unwrap_or(i64::MAX);
                // Phase one: indexed short-circuit on `(kind, at)`. Counting
                // live rows stops at `max_keys`, and fewer rows than keys can
                // never exceed the key cap, so admission skips the distinct
                // scan on every hot-path request.
                let live_rows: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM (SELECT 1 FROM rate_limit_attempts \
                     WHERE kind = $1 AND at > $2 LIMIT $3) t",
                )
                .bind(&kind)
                .bind(cutoff)
                .bind(max_keys)
                .fetch_one(&mut *transaction)
                .await
                .map_err(sqlx_error)?;
                if live_rows >= max_keys {
                    // Phase two: bounded distinct-key check. Only kinds at
                    // their row threshold pay this query, and its result is
                    // capped at `max_keys` keys.
                    let keys: Vec<String> = sqlx::query_scalar(
                        "SELECT DISTINCT key FROM rate_limit_attempts \
                         WHERE kind = $1 AND at > $2 LIMIT $3",
                    )
                    .bind(&kind)
                    .bind(cutoff)
                    .bind(max_keys)
                    .fetch_all(&mut *transaction)
                    .await
                    .map_err(sqlx_error)?;
                    if keys.len() as i64 >= max_keys {
                        // Free a batch of expired rows for this kind before
                        // refusing, so stale keys do not hold the cap while
                        // waiting for the periodic sweep.
                        sqlx::query(
                            "DELETE FROM rate_limit_attempts WHERE id IN ( \
                             SELECT id FROM rate_limit_attempts \
                             WHERE kind = $1 AND at <= $2 LIMIT $3)",
                        )
                        .bind(&kind)
                        .bind(cutoff)
                        .bind(SWEEP_DELETE_BATCH)
                        .execute(&mut *transaction)
                        .await
                        .map_err(sqlx_error)?;
                        transaction.commit().await.map_err(sqlx_error)?;
                        return Ok(RateLimitPermit {
                            allowed: false,
                            window_start: now_micros,
                        });
                    }
                }
            }
            sqlx::query("INSERT INTO rate_limit_attempts (kind, key, at) VALUES ($1, $2, $3)")
                .bind(&kind)
                .bind(&key)
                .bind(now_micros)
                .execute(&mut *transaction)
                .await
                .map_err(sqlx_error)?;
            transaction.commit().await.map_err(sqlx_error)?;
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
            let _permit = self.permit().await?;
            let kind = kind.to_owned();
            let key = key.to_owned();
            let mut transaction = self.pool.begin().await.map_err(sqlx_error)?;
            lock_rate_key(&mut transaction, &kind, &key).await?;
            sqlx::query(
                "DELETE FROM rate_limit_attempts WHERE id = ( \
                 SELECT id FROM rate_limit_attempts \
                 WHERE kind = $1 AND key = $2 AND at = $3 ORDER BY id DESC LIMIT 1)",
            )
            .bind(&kind)
            .bind(&key)
            .bind(window_start)
            .execute(&mut *transaction)
            .await
            .map_err(sqlx_error)?;
            transaction.commit().await.map_err(sqlx_error)?;
            Ok(())
        })
    }

    fn clear_rate<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async move {
            let _permit = self.permit().await?;
            let kind = kind.to_owned();
            let key = key.to_owned();
            let mut transaction = self.pool.begin().await.map_err(sqlx_error)?;
            lock_rate_key(&mut transaction, &kind, &key).await?;
            sqlx::query("DELETE FROM rate_limit_attempts WHERE kind = $1 AND key = $2")
                .bind(&kind)
                .bind(&key)
                .execute(&mut *transaction)
                .await
                .map_err(sqlx_error)?;
            transaction.commit().await.map_err(sqlx_error)?;
            Ok(())
        })
    }

    fn sweep<'a>(&'a self) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async move {
            let _permit = self.permit().await?;
            let now = unix_micros_now();
            sqlx::query("DELETE FROM auth_state WHERE expires_at <= $1")
                .bind(now)
                .execute(&self.pool)
                .await
                .map_err(sqlx_error)?;
            let cutoff = now - 86_400_000_000;
            loop {
                let deleted = sqlx::query(
                    "DELETE FROM rate_limit_attempts WHERE id IN ( \
                     SELECT id FROM rate_limit_attempts WHERE at < $1 LIMIT $2)",
                )
                .bind(cutoff)
                .bind(SWEEP_DELETE_BATCH)
                .execute(&self.pool)
                .await
                .map_err(sqlx_error)?
                .rows_affected();
                if deleted < SWEEP_DELETE_BATCH as u64 {
                    break;
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::rate_limit_permits;

    #[test]
    fn rate_limit_permits_isolate_authentication_from_the_business_pool() {
        for (max_connections, expected) in
            [(2, 2), (4, 2), (5, 2), (6, 2), (9, 3), (10, 3), (24, 8)]
        {
            assert_eq!(
                rate_limit_permits(max_connections),
                expected,
                "pool size {max_connections}"
            );
        }
    }
}
