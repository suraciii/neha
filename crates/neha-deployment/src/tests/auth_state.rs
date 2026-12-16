//! Process-local and PostgreSQL authentication state tests moved from
//! `neha-host` with the Deployment runtime database.

use neha::auth_state::{self, AuthStateBackend, local, unix_micros_now};
use neha_host::auth::state::postgres;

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
    sqlx::query("INSERT INTO auth_state (kind, key, value, expires_at) VALUES ($1, $2, $3, $4)")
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
