//! Process-local and PostgreSQL authentication state tests moved from
//! `neha-host` with the Deployment runtime database.

use neha::auth_state::{local, unix_micros_now};
use neha_host::auth::state::postgres;

fn unique_suffix() -> String {
    let id = neha::id::Id::new().to_string();
    let hex: String = id.chars().filter(char::is_ascii_hexdigit).collect();
    hex[hex.len() - 12..].to_owned()
}

#[tokio::test]
async fn rate_limits_slide_across_aligned_window_boundaries() {
    #[cfg_attr(not(feature = "postgres"), allow(unused_mut))]
    let mut backends = vec![local()];
    #[cfg(feature = "postgres")]
    if let Some(url) = crate::postgres::test_database_url() {
        let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
        backends.push(postgres((*pool).clone()));
    }
    let kind = format!("sliding-{}", unique_suffix());
    let key = format!("same-key-{}", unique_suffix());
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
                .reserve_rate(&kind, &key, 900, 5, 10, at)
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
    let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
    let state_key = format!("shared-{}", unique_suffix());
    let rate_kind = format!("login-{}", unique_suffix());
    let rate_key = format!("shared-{}", unique_suffix());
    let first = postgres((*pool).clone());
    let second = postgres((*pool).clone());
    first
        .put(
            "challenge",
            &state_key,
            b"value".to_vec(),
            unix_micros_now() + 60_000_000,
        )
        .await
        .unwrap();
    assert_eq!(
        second.consume("challenge", &state_key).await.unwrap(),
        Some(b"value".to_vec())
    );
    assert_eq!(first.consume("challenge", &state_key).await.unwrap(), None);
    for _ in 0..2 {
        assert!(
            first
                .reserve_rate(&rate_kind, &rate_key, 900, 2, 10, unix_micros_now())
                .await
                .unwrap()
                .allowed
        );
    }
    assert!(
        !second
            .reserve_rate(&rate_kind, &rate_key, 900, 2, 10, unix_micros_now())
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
    let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
    let scope = format!("test-{}", unique_suffix());
    let kind = format!("oauth-nonce:{scope}");
    let expired_key = format!("expired-{}", unique_suffix());
    sqlx::query("INSERT INTO auth_state (kind, key, value, expires_at) VALUES ($1, $2, $3, $4)")
        .bind(&kind)
        .bind(&expired_key)
        .bind(b"old".to_vec())
        .bind(unix_micros_now() - 1)
        .execute(&*pool)
        .await
        .unwrap();
    let mut client = neha_space::oauth::OAuthClient::new();
    client.set_nonces(postgres((*pool).clone()));
    client
        .remember_nonce(
            &scope,
            neha::id::Id::new(),
            "fresh",
            std::time::Duration::from_secs(60),
        )
        .await
        .unwrap();
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM auth_state WHERE kind = $1")
        .bind(&kind)
        .fetch_one(&*pool)
        .await
        .unwrap();
    assert_eq!(
        remaining, 1,
        "the expired binding was swept before the new nonce"
    );
}
