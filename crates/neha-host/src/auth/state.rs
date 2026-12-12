//! Deployment-wide transient authentication state and sliding-window budgets.
//!
//! The trait and process-local backend live in [`neha_space::auth_state`]; this
//! module adds the Cluster PostgreSQL backend when the `postgres` feature is
//! enabled.

#[cfg(feature = "postgres")]
use std::sync::Arc;

#[cfg(feature = "postgres")]
use futures_util::future::BoxFuture;
#[cfg(feature = "postgres")]
use sqlx::Row;
#[cfg(feature = "postgres")]
use sqlx::postgres::PgPool;

pub use neha_space::auth_state::{
    AuthStateBackend, AuthStateError, RateLimitPermit, StoredAuthState, local, unix_micros_now,
};

#[cfg(feature = "postgres")]
fn sqlx_error(error: sqlx::Error) -> AuthStateError {
    AuthStateError::new(error.to_string())
}

/// Builds the Cluster Hosting authentication state backend.
#[cfg(feature = "postgres")]
#[must_use]
pub fn postgres(pool: PgPool) -> Arc<dyn AuthStateBackend> {
    Arc::new(PostgresAuthState { pool })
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
            let kind = kind.to_owned();
            let key = key.to_owned();
            let window_seconds = window_seconds.max(1);
            let window = window_seconds.checked_mul(1_000_000).unwrap_or(i64::MAX);
            let cutoff = now_micros.saturating_sub(window);
            let mut transaction = self.pool.begin().await.map_err(sqlx_error)?;
            sqlx::query("SELECT pg_advisory_xact_lock(734_220_100, (hashtextextended($1, 0) % 2147483647)::integer)")
                .bind(&kind)
                .execute(&mut *transaction)
                .await.map_err(sqlx_error)?;
            sqlx::query("DELETE FROM rate_limit_attempts WHERE kind = $1 AND at <= $2")
                .bind(&kind)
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
            if existing == 0 {
                let keys: i64 = sqlx::query_scalar(
                    "SELECT COUNT(DISTINCT key) FROM rate_limit_attempts \
                     WHERE kind = $1 AND at > $2",
                )
                .bind(&kind)
                .bind(cutoff)
                .fetch_one(&mut *transaction)
                .await
                .map_err(sqlx_error)?;
                if max_keys != usize::MAX && keys >= max_keys as i64 {
                    transaction.commit().await.map_err(sqlx_error)?;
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
            let kind = kind.to_owned();
            let key = key.to_owned();
            let mut transaction = self.pool.begin().await.map_err(sqlx_error)?;
            sqlx::query("SELECT pg_advisory_xact_lock(734_220_100, (hashtextextended($1, 0) % 2147483647)::integer)")
                .bind(&kind)
                .execute(&mut *transaction)
                .await.map_err(sqlx_error)?;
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
            let kind = kind.to_owned();
            let key = key.to_owned();
            let mut transaction = self.pool.begin().await.map_err(sqlx_error)?;
            sqlx::query("SELECT pg_advisory_xact_lock(734_220_100, (hashtextextended($1, 0) % 2147483647)::integer)")
                .bind(&kind)
                .execute(&mut *transaction)
                .await.map_err(sqlx_error)?;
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
            let now = unix_micros_now();
            sqlx::query("DELETE FROM auth_state WHERE expires_at <= $1")
                .bind(now)
                .execute(&self.pool)
                .await
                .map_err(sqlx_error)?;
            sqlx::query("DELETE FROM rate_limit_attempts WHERE at < $1")
                .bind(now - 86_400_000_000)
                .execute(&self.pool)
                .await
                .map_err(sqlx_error)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rate_limits_slide_across_aligned_window_boundaries() {
        #[cfg_attr(not(feature = "postgres"), allow(unused_mut))]
        let mut backends = vec![local()];
        #[cfg(feature = "postgres")]
        if let Some(url) = crate::postgres::test_database_url() {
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
        let Some(url) = crate::postgres::test_database_url() else {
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

    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn remembering_a_nonce_sweeps_expired_bindings() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
        sqlx::query(
            "INSERT INTO auth_state (kind, key, value, expires_at) VALUES ($1, $2, $3, $4)",
        )
        .bind("oauth-nonce:test")
        .bind("expired")
        .bind(b"old".to_vec())
        .bind(unix_micros_now() - 1)
        .execute(&*pool)
        .await
        .unwrap();
        let mut client = neha_space::oauth::OAuthClient::new();
        client.set_nonces(postgres((*pool).clone()));
        client
            .remember_nonce(
                "test",
                neha::id::Id::new(),
                "fresh",
                std::time::Duration::from_secs(60),
            )
            .await
            .unwrap();
        let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM auth_state WHERE kind = $1")
            .bind("oauth-nonce:test")
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert_eq!(
            remaining, 1,
            "the expired binding was swept before the new nonce"
        );
    }
}
