//! Process-local and PostgreSQL authentication state tests moved from
//! `neha-host` with the Deployment runtime database.

use neha::auth_state::{local, unix_micros_now};
use neha_host::auth::state::{RATE_LIMIT_LOCK_SQL, postgres};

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
async fn postgres_rate_limit_capacity_reprunes_between_periodic_prunes() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
    let backend = postgres((*pool).clone());
    let kind = format!("capacity-{}", unique_suffix());
    let now = 1_900_000_000_000_000_i64;
    let window = 10_000_000_i64;
    let reserve = |key: &'static str, at: i64| {
        let backend = backend.clone();
        let kind = kind.clone();
        async move {
            backend
                .reserve_rate(&kind, key, 10, 3, 2, at)
                .await
                .unwrap()
                .allowed
        }
    };
    assert!(reserve("first", now).await);
    assert!(reserve("second", now + 1).await);
    assert!(
        !reserve("third", now + 1).await,
        "a new key is refused once the kind holds max_keys live keys"
    );
    // One window later the fast indexed count excludes `first`; `third` takes
    // the freed slot. Two seconds later `second` is stale even though no
    // periodic prune exists on PostgreSQL; the exact-cutoff capacity check must
    // still admit `fourth`. `fifth` is then refused and the refusal deletes
    // the expired rows of the kind.
    assert!(reserve("third", now + window).await);
    assert!(reserve("fourth", now + window + 2_000_000).await);
    assert!(
        !reserve("fifth", now + window + 3_000_000).await,
        "the freed slot was taken by `fourth`"
    );
    let remaining: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM rate_limit_attempts WHERE kind = $1")
            .bind(&kind)
            .fetch_one(&*pool)
            .await
            .unwrap();
    assert_eq!(
        remaining, 2,
        "a refused reservation cleans expired rows of the kind and keeps the live ones"
    );
}

#[cfg(feature = "postgres")]
async fn wait_for_rate_limit_advisory_waiter(pool: &sqlx::PgPool) {
    for _ in 0..500 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pg_locks \
             WHERE locktype = 'advisory' AND NOT granted \
             AND database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
             AND classid = 734220100)",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the rate-limit operation never waited on its per-key advisory lock");
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_rate_limits_shard_advisory_locks_per_key() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
    let backend = postgres((*pool).clone());
    let kind = format!("shard-{}", unique_suffix());
    let key_a = format!("a-{}", unique_suffix());
    let key_b = format!("b-{}", unique_suffix());
    let timeout = std::time::Duration::from_secs(5);

    let mut holder = pool.begin().await.unwrap();
    sqlx::query(RATE_LIMIT_LOCK_SQL)
        .bind(&kind)
        .bind(&key_a)
        .execute(&mut *holder)
        .await
        .unwrap();

    // Another key of the same kind never waits on key A's lock.
    let other_key = tokio::time::timeout(
        timeout,
        backend.reserve_rate(&kind, &key_b, 60, 5, 10, unix_micros_now()),
    )
    .await
    .expect("a different key must not block on the held key")
    .unwrap();
    assert!(other_key.allowed);

    // A same-key reservation waits for the holder and then completes.
    let task = {
        let backend = backend.clone();
        let kind = kind.clone();
        let key = key_a.clone();
        tokio::spawn(async move {
            backend
                .reserve_rate(&kind, &key, 60, 5, 10, unix_micros_now())
                .await
                .unwrap()
                .allowed
        })
    };
    wait_for_rate_limit_advisory_waiter(&pool).await;
    assert!(
        !task.is_finished(),
        "a same-key reservation must wait for the key lock"
    );
    holder.commit().await.unwrap();
    assert!(
        tokio::time::timeout(timeout, task)
            .await
            .expect("the same-key reservation completes after the lock is released")
            .unwrap()
    );

    // `refund_rate` and `clear_rate` take the same per-(kind, key) lock.
    for operation in ["refund", "clear"] {
        let mut holder = pool.begin().await.unwrap();
        sqlx::query(RATE_LIMIT_LOCK_SQL)
            .bind(&kind)
            .bind(&key_a)
            .execute(&mut *holder)
            .await
            .unwrap();
        let task = {
            let backend = backend.clone();
            let kind = kind.clone();
            let key = key_a.clone();
            tokio::spawn(async move {
                if operation == "refund" {
                    backend.refund_rate(&kind, &key, 0).await.unwrap();
                } else {
                    backend.clear_rate(&kind, &key).await.unwrap();
                }
            })
        };
        wait_for_rate_limit_advisory_waiter(&pool).await;
        assert!(
            !task.is_finished(),
            "{operation}_rate must wait for the same key lock"
        );
        holder.commit().await.unwrap();
        tokio::time::timeout(timeout, task)
            .await
            .unwrap_or_else(|_| panic!("{operation}_rate completes after the lock is released"))
            .unwrap();
    }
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
