//! PostgreSQL Control Plane store and schema rollout tests.

use std::sync::Arc;

use crate::postgres::{
    HOST_SCHEMA, HOST_V16_SCHEMA, host_v15_schema_present, host_v16_schema_present,
    host_v17_schema_present, host_v18_schema_present, host_v19_schema_present,
    host_v20_schema_present, host_v21_schema_present, host_v22_schema_present,
    host_v23_schema_present, host_v24_schema_present, initialize, test_admin_pool, test_pool,
    test_pool_shared_host, verify_schema_versions,
};
use neha::id::Id;
use neha::time::Timestamp;
use neha_host::HOST_SCHEMA_VERSION;
use neha_record_sql::postgres::build_pool;
use neha_space::test_support::postgres::{
    purge_space_for_test, purge_tables_for_test, seed_space_secret_for_test,
};
use neha_sql::db::ScopedPgTx;
use sqlx::postgres::PgConnectOptions;

use neha_host::HostStore;

async fn drop_v16_host_tables(admin: &sqlx::PgPool) {
    for statement in HOST_V16_SCHEMA {
        let table = statement
            .strip_prefix("CREATE TABLE IF NOT EXISTS ")
            .and_then(|rest| rest.split_whitespace().next())
            .expect("a Host schema 16 table statement");
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
            .execute(admin)
            .await
            .unwrap();
    }
}

async fn drop_v17_host_columns(admin: &sqlx::PgPool) {
    for column in ["landing_kind", "landing_id"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE space_invitations DROP COLUMN IF EXISTS {column}"
        )))
        .execute(admin)
        .await
        .unwrap();
    }
}

async fn drop_v18_host_columns(admin: &sqlx::PgPool) {
    for statement in [
        "ALTER TABLE host_deployment_config DROP COLUMN IF EXISTS web_search_json",
        "ALTER TABLE host_deployment_config DROP COLUMN IF EXISTS sealed_web_search_api_key",
        "ALTER TABLE host_deployment_usage DROP COLUMN IF EXISTS web_search_requests",
    ] {
        sqlx::query(statement).execute(admin).await.unwrap();
    }
}

async fn drop_v19_host_columns(admin: &sqlx::PgPool) {
    for statement in [
        "DROP INDEX IF EXISTS host_spaces_custom_host",
        "ALTER TABLE host_spaces DROP COLUMN IF EXISTS custom_host",
    ] {
        sqlx::query(statement).execute(admin).await.unwrap();
    }
}

async fn drop_v20_host_objects(admin: &sqlx::PgPool) {
    for statement in [
        "DROP TABLE IF EXISTS host_account_credit_grants",
        "DROP TABLE IF EXISTS host_account_credits",
        "DROP INDEX IF EXISTS host_deployment_usage_account_created",
        "DROP INDEX IF EXISTS host_deployment_compute_usage_account_created",
        "ALTER TABLE host_deployment_usage DROP COLUMN IF EXISTS account_id",
        "ALTER TABLE host_deployment_compute_usage DROP COLUMN IF EXISTS account_id",
    ] {
        sqlx::query(statement).execute(admin).await.unwrap();
    }
}

async fn drop_v21_host_objects(admin: &sqlx::PgPool) {
    for statement in [
        "DROP TABLE IF EXISTS push_relay_messages",
        "DROP TABLE IF EXISTS push_relay_channels",
    ] {
        sqlx::query(statement).execute(admin).await.unwrap();
    }
}

async fn drop_v22_host_objects(admin: &sqlx::PgPool) {
    sqlx::query("ALTER TABLE host_deployment_config DROP COLUMN IF EXISTS catalog_credits_per_usd")
        .execute(admin)
        .await
        .unwrap();
}

async fn drop_v23_host_objects(admin: &sqlx::PgPool) {
    for (name, _) in neha_host::store::schema::PUSH_RELAY_INDEXES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX IF EXISTS {name}")))
            .execute(admin)
            .await
            .unwrap();
    }
}

async fn drop_v24_host_objects(admin: &sqlx::PgPool) {
    for (name, _) in neha_host::store::schema::SESSION_INDEXES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX IF EXISTS {name}")))
            .execute(admin)
            .await
            .unwrap();
    }
}

/// Grants the test runtime role the new Host schema 16, 20, and 21 tables, as the
/// deploy Job's `grant_runtime_role` does once `NEHA_PG_RUNTIME_ROLE` is set.
async fn grant_v16_host_tables_to_runtime(admin: &sqlx::PgPool, schema: &str) {
    let schema = neha_sql::postgres::test_schema_name(schema);
    for table in [
        "host_plugin_settings",
        "host_mcp_oauth_clients",
        "host_account_credits",
        "host_account_credit_grants",
        "push_relay_channels",
        "push_relay_messages",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "GRANT SELECT, INSERT, UPDATE, DELETE ON {schema}.{table} TO neha_runtime"
        )))
        .execute(admin)
        .await
        .unwrap();
    }
}

fn unique_suffix() -> String {
    let id = Id::new().to_string();
    let hex: String = id.chars().filter(char::is_ascii_hexdigit).collect();
    hex[hex.len() - 12..].to_owned()
}

fn unique_token() -> [u8; 32] {
    let first = Id::new();
    let second = Id::new();
    let mut token = [0_u8; 32];
    token[..16].copy_from_slice(first.as_uuid().as_bytes());
    token[16..].copy_from_slice(second.as_uuid().as_bytes());
    token
}

#[tokio::test]
async fn sqlite_and_postgres_host_schemas_agree_on_tables_and_indexes() {
    use neha_record_sql::postgres::schema::test_support::{
        compare_tables, index_expressions, normalize_expression, postgres_indexes, postgres_tables,
        sqlite_table_shape,
    };
    use std::collections::BTreeMap;
    let directory = tempfile::tempdir().unwrap();
    let host = neha_host::store::schema::schema_snapshot(directory.path()).await;
    let postgres_host_tables = postgres_tables(HOST_SCHEMA);
    let relay_indexes = neha_host::store::schema::PUSH_RELAY_INDEXES
        .map(|(name, target)| format!("CREATE INDEX IF NOT EXISTS {name} ON {target}"));
    let session_indexes = neha_host::store::schema::SESSION_INDEXES
        .map(|(name, target)| format!("CREATE INDEX IF NOT EXISTS {name} ON {target}"));
    let mut host_index_statements = HOST_SCHEMA.to_vec();
    host_index_statements.extend(relay_indexes.iter().map(String::as_str));
    host_index_statements.extend(session_indexes.iter().map(String::as_str));
    let postgres_host_indexes = postgres_indexes(&host_index_statements);
    const PG_ONLY_HOST_TABLES: [&str; 3] = ["host_schema", "auth_state", "rate_limit_attempts"];
    for table in PG_ONLY_HOST_TABLES {
        assert!(
            postgres_host_tables.contains_key(table),
            "PostgreSQL must keep its server-local {table} table"
        );
    }
    assert_eq!(
        neha_host::store::schema::HOST_SHARED_TABLES.len(),
        postgres_host_tables.len() - PG_ONLY_HOST_TABLES.len(),
        "HOST_SHARED_TABLES must list every shared Host table"
    );
    for (pg_name, pg) in &postgres_host_tables {
        if PG_ONLY_HOST_TABLES.contains(&pg_name.as_str()) {
            continue;
        }
        assert!(
            neha_host::store::schema::HOST_SHARED_TABLES.contains(&pg_name.as_str()),
            "HOST_SHARED_TABLES is missing {pg_name}"
        );
        let rows = host
            .tables
            .get(pg_name)
            .unwrap_or_else(|| panic!("SQLite is missing the Host table {pg_name}"));
        let unique = host.unique.get(pg_name).cloned().unwrap_or_default();
        let sqlite = sqlite_table_shape(rows, unique);
        compare_tables(&format!("Host {pg_name}"), &sqlite, pg, false, &[]);
    }
    assert_eq!(
        host.tables.len(),
        postgres_host_tables.len() - PG_ONLY_HOST_TABLES.len(),
        "SQLite and PostgreSQL must have identical shared Host table sets"
    );

    const HOST_EXPRESSION_INDEXES: [(&str, &str); 1] =
        [("host_accounts_username", "lower(username)")];
    let mut host_sqlite_indexes = BTreeMap::new();
    for (name, table, columns, predicate, sql, unique) in &host.indexes {
        host_sqlite_indexes.insert(
            name.clone(),
            (
                table.clone(),
                columns.clone(),
                predicate.clone(),
                sql.clone(),
                *unique,
            ),
        );
    }
    let mut matched_host_sqlite = std::collections::BTreeSet::new();
    for (pg_name, pg) in &postgres_host_indexes {
        if PG_ONLY_HOST_TABLES.contains(&pg.table.as_str()) {
            continue;
        }
        let Some((table, columns, predicate, sql, unique)) = host_sqlite_indexes.get(pg_name)
        else {
            panic!("PostgreSQL Host index {pg_name} has no SQLite counterpart");
        };
        matched_host_sqlite.insert(pg_name.clone());
        assert_eq!(&pg.table, table, "{pg_name} table");
        assert_eq!(&pg.predicate, predicate, "{pg_name} predicate");
        assert_eq!(&pg.unique, unique, "{pg_name} uniqueness");
        if let Some((_, expression)) = HOST_EXPRESSION_INDEXES
            .iter()
            .find(|(name, _)| *name == pg_name.as_str())
        {
            assert_eq!(
                pg.columns,
                vec![normalize_expression(expression)],
                "{pg_name} expression key"
            );
            assert_eq!(
                index_expressions(sql),
                vec![normalize_expression(expression)],
                "{pg_name} must index the complete expression {expression}: {sql}"
            );
        } else {
            let sqlite_columns: Vec<String> = columns
                .iter()
                .map(|column| {
                    column
                        .clone()
                        .unwrap_or_else(|| panic!("unexpected expression in {sql}"))
                })
                .collect();
            assert_eq!(pg.columns, sqlite_columns, "{pg_name} columns");
        }
    }
    let unmatched_host_sqlite: Vec<&String> = host_sqlite_indexes
        .keys()
        .filter(|name| !matched_host_sqlite.contains(name.as_str()))
        .collect();
    assert!(
        unmatched_host_sqlite.is_empty(),
        "SQLite-only Host indexes are not on a whitelist: {unmatched_host_sqlite:?}"
    );
}

#[tokio::test]
async fn a_closed_space_can_be_purged_with_its_host_row() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL purge test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_host(&url).await.unwrap();
    let space = Id::new();
    let suffix = unique_suffix();
    let email = format!("purge-{suffix}@example.com");
    let address = format!("purge-{suffix}");
    let host = neha_host::HostStore::open_postgres((*pool).clone())
        .await
        .unwrap();
    let account = host
        .create_account(&email, "Purge", "hash", true, 1)
        .await
        .unwrap();
    host.insert_space(space, &address, "Purge", account.id)
        .await
        .unwrap();
    host.activate_space(space).await.unwrap();
    seed_space_secret_for_test(&pool, space, "worker:purge".to_owned(), vec![1, 2, 3])
        .await
        .unwrap();
    let old = Timestamp::now().as_microseconds()
        - i64::try_from(neha_host::SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX)
        - 1;
    host.delete_space(space, account.id, "Purge", old)
        .await
        .unwrap();

    let token_before = neha_record_sql::postgres::cluster::fencing_token_for_test(&pool, space)
        .await
        .unwrap();
    purge_space_for_test(&pool, space).await.unwrap();
    host.delete_space_row(space).await.unwrap();
    assert!(host.space(space).await.unwrap().is_none());
    let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
    for table in purge_tables_for_test() {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM {table} WHERE space_id = $1"
        )))
        .bind(*space.as_uuid())
        .fetch_one(tx.conn_mut())
        .await
        .unwrap();
        assert_eq!(count, 0, "{table} still has rows for the purged Space");
    }
    tx.commit().await.unwrap();
    let tombstone = neha_record_sql::postgres::cluster::lease_for_test(&pool, space)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tombstone.0, None);
    assert_eq!(
        tombstone.1,
        i64::try_from(token_before).unwrap() + 1,
        "purge advances the fencing token"
    );
    assert!(tombstone.2, "purge keeps the fencing tombstone");
}

#[tokio::test]
async fn concurrent_space_reservations_have_one_quota_winner() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL quota race test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_host(&url).await.unwrap();
    let host = Arc::new(
        neha_host::HostStore::open_postgres((*pool).clone())
            .await
            .unwrap(),
    );
    let suffix = unique_suffix();
    let email = format!("quota-{suffix}@example.com");
    let first_address = format!("first-{suffix}");
    let second_address = format!("second-{suffix}");
    let account = host
        .create_account(&email, "Quota", "hash", true, 1)
        .await
        .unwrap();
    let first_space = Id::new();
    let second_space = Id::new();
    let (first, second) = tokio::join!(
        host.reserve_space(first_space, &first_address, "First", account.id, 1, None),
        host.reserve_space(second_space, &second_address, "Second", account.id, 1, None)
    );
    assert_eq!(first.is_ok() as u8 + second.is_ok() as u8, 1);
    assert!(
        matches!(first, Err(neha_host::HostError::Quota))
            || matches!(second, Err(neha_host::HostError::Quota))
    );
}

#[tokio::test]
async fn concurrent_space_reservations_obey_deployment_capacity() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL capacity race test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = test_pool(&url).await.unwrap();
    let host = Arc::new(
        neha_host::HostStore::open_postgres((*pool).clone())
            .await
            .unwrap(),
    );
    let first_account = host
        .create_account("capacity-a@example.com", "A", "hash", true, 5)
        .await
        .unwrap();
    let second_account = host
        .create_account("capacity-b@example.com", "B", "hash", true, 5)
        .await
        .unwrap();
    let (first, second) = tokio::join!(
        host.reserve_space(Id::new(), "capacity-a", "A", first_account.id, 5, Some(1)),
        host.reserve_space(Id::new(), "capacity-b", "B", second_account.id, 5, Some(1))
    );
    assert_eq!(first.is_ok() as u8 + second.is_ok() as u8, 1);
    assert!(
        matches!(first, Err(neha_host::HostError::Capacity))
            || matches!(second, Err(neha_host::HostError::Capacity))
    );
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[tokio::test]
async fn hosting_maintenance_has_one_cross_process_owner() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL maintenance test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = test_pool(&url).await.unwrap();
    let host = neha_host::HostStore::open_postgres((*pool).clone())
        .await
        .unwrap();
    let first = host.try_maintenance_lock().await.unwrap().unwrap();
    assert!(host.try_maintenance_lock().await.unwrap().is_none());
    drop(first);
    // Dropping the lease rolls its transaction back on the connection
    // that held it. Another pooled connection can reach Postgres before
    // that rollback lands, so the lock may still be visible for a
    // moment: reacquiring eventually proves the lease ended.
    let mut reacquired = None;
    for _ in 0..200 {
        if let Some(lock) = host.try_maintenance_lock().await.unwrap() {
            reacquired = Some(lock);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        reacquired.is_some(),
        "the maintenance lease is reacquirable after its owner ends"
    );
    drop(host);
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[tokio::test]
async fn push_relay_maintenance_lock_is_singleton_and_independent_of_host_maintenance() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL Push Relay lock test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = test_pool(&url).await.unwrap();
    let host = neha_host::HostStore::open_postgres((*pool).clone())
        .await
        .unwrap();
    let push_lock = host
        .try_push_relay_maintenance_lock()
        .await
        .unwrap()
        .expect("Push Relay maintenance lock acquires");
    assert!(
        host.try_push_relay_maintenance_lock()
            .await
            .unwrap()
            .is_none(),
        "Push Relay maintenance lock is mutually exclusive"
    );
    let host_lock = host
        .try_maintenance_lock()
        .await
        .unwrap()
        .expect("Push Relay maintenance must not block Host maintenance");
    drop(host_lock);

    // Holding the outer Push Relay maintenance lease must not self-contend
    // with the inner Push Relay GC lock on a separate pooled connection.
    let now = neha::time::Timestamp::now().as_microseconds();
    let account = host
        .create_local_account("push-gc-user", "Push GC", "hash", false, 1)
        .await
        .unwrap();
    let session = host
        .create_session(account.id, "browser", "Phone", &[7_u8; 32])
        .await
        .unwrap();
    let neha_host::control_plane::push_relay::CreatePushRelayChannel::Created {
        channel_id, ..
    } = host
        .create_push_relay_channel(account.id, Some(session.id), None, now)
        .await
        .unwrap()
    else {
        panic!("expected Push Relay channel creation");
    };
    host.enqueue_push_relay_message(&channel_id, b"expired-ciphertext", "aes128gcm", 1, now)
        .await
        .unwrap();
    host.expire_push_relay_channel_for_test(&channel_id, 1)
        .await
        .unwrap();
    let (removed_channels, removed_messages) =
        host.maintain_push_relay(now + 2_000_000).await.unwrap();
    assert_eq!(
        (removed_channels, removed_messages),
        (1, 1),
        "maintain_push_relay must actually collect stale channels and expired messages while holding PushRelayMaintenance"
    );

    drop(push_lock);
    let mut reacquired = None;
    for _ in 0..200 {
        if let Some(lock) = host.try_push_relay_maintenance_lock().await.unwrap() {
            reacquired = Some(lock);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        reacquired.is_some(),
        "Push Relay maintenance lease is reacquirable after release"
    );
    drop(reacquired);
    drop(host);
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[tokio::test]
async fn postgres_login_rechecks_the_password_under_the_account_lock() {
    use sqlx::Connection as _;

    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = test_pool_shared_host(&url).await.unwrap();
    let store = HostStore::open_postgres((*pool).clone()).await.unwrap();
    // Open the store without the short lock timeout: initialization runs
    // schema probes and control-pool setup that must not race concurrent
    // PostgreSQL tests. Only the login attempt below gets the tight timeout.
    let options = url.parse::<PgConnectOptions>().unwrap().options([
        ("search_path", format!("{schema},public")),
        ("lock_timeout", "100ms".to_owned()),
        ("statement_timeout", "2s".to_owned()),
    ]);
    let plain_options = url
        .parse::<PgConnectOptions>()
        .unwrap()
        .options([("search_path", format!("{schema},public"))]);
    let init_pool = build_pool(&url, Some(plain_options)).await.unwrap();
    let mut blocked_store = HostStore::open_postgres(init_pool.clone()).await.unwrap();
    let blocked_pool = build_pool(&url, Some(options)).await.unwrap();
    blocked_store.set_pool_for_test(blocked_pool.clone());
    let email = format!("race-{}@example.com", unique_suffix());
    let login_token = unique_token();
    let account = store
        .create_account(&email, "Race", "old-hash", false, 1)
        .await
        .unwrap();
    let mut locker = (*pool).clone().acquire().await.unwrap();
    let mut transaction = locker.begin().await.unwrap();
    sqlx::query("SELECT password_hash FROM host_accounts WHERE id = $1 FOR UPDATE")
        .bind(account.id.to_string())
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
    let blocked = blocked_store
        .create_session_checked(account.id, "old-hash", None, "browser", "", &login_token)
        .await
        .unwrap_err();
    match blocked {
        neha_host::HostError::Database(sqlx::Error::Database(error)) => {
            assert_eq!(error.code().as_deref(), Some("55P03"), "{error}");
        }
        other => panic!("the checked login must block on the Account lock: {other:?}"),
    }
    sqlx::query("UPDATE host_accounts SET password_hash = 'new-hash' WHERE id = $1")
        .bind(account.id.to_string())
        .execute(&mut *transaction)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let result = store
        .create_session_checked(account.id, "old-hash", None, "browser", "", &login_token)
        .await;
    assert!(matches!(result, Err(neha_host::HostError::AccountDisabled)));
    assert!(store.authenticate(&login_token).await.unwrap().is_none());
    blocked_pool.close().await;
    init_pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_logout_all_serializes_login_and_reports_only_deleted_roots() {
    use sqlx::Connection as _;

    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = test_pool_shared_host(&url).await.unwrap();
    let store = HostStore::open_postgres((*pool).clone()).await.unwrap();
    let suffix = unique_suffix();
    let email = format!("logout-race-{suffix}@example.com");
    let address = format!("logout-race-{suffix}");
    let caller_token = unique_token();
    let other_token = unique_token();
    let login_token = unique_token();
    let account = store
        .create_account(&email, "Race", "hash", false, 1)
        .await
        .unwrap();
    let caller = store
        .create_session(account.id, "browser", "", &caller_token)
        .await
        .unwrap();
    let other = store
        .create_session(account.id, "cli", "Other", &other_token)
        .await
        .unwrap();
    let space = Id::new();
    store
        .reserve_space(space, &address, "Race", account.id, 1, None)
        .await
        .unwrap();
    store.activate_space(space).await.unwrap();
    store
        .ensure_space_member(space, account.id, "owner")
        .await
        .unwrap();
    store
        .issue_space_session(space, account.id, caller.id)
        .await
        .unwrap();
    store
        .issue_space_session(space, account.id, other.id)
        .await
        .unwrap();
    // Opening a HostStore probes schemas and builds control pools. Do that
    // before the Account lock is held, so the observation window below sees
    // the actual logout-all lock wait rather than concurrent test setup.
    let revoke_store = HostStore::open_postgres((*pool).clone()).await.unwrap();
    let login_store = HostStore::open_postgres((*pool).clone()).await.unwrap();

    let mut locker = (*pool).clone().acquire().await.unwrap();
    let mut transaction = locker.begin().await.unwrap();
    sqlx::query("SELECT id FROM host_accounts WHERE id = $1 FOR UPDATE")
        .bind(account.id.to_string())
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
    let revoke = tokio::spawn(async move {
        revoke_store
            .revoke_all_for_caller(account.id, caller.id)
            .await
    });
    let observation = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity \
                     WHERE wait_event_type = 'Lock' AND pid <> pg_backend_pid() \
                     AND pg_backend_pid() = ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
            if blocked {
                assert!(
                    !revoke.is_finished(),
                    "logout-all finished without waiting for the Account lock"
                );
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;
    if observation.is_err() {
        let waiting: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT query, wait_event_type, wait_event FROM pg_stat_activity \
                 WHERE wait_event_type IS NOT NULL AND pid <> pg_backend_pid()",
        )
        .fetch_all(&mut *transaction)
        .await
        .unwrap();
        panic!(
            "logout-all must wait for the Account lock; finished={}, waiting={waiting:?}",
            revoke.is_finished()
        );
    }

    enum LoginOutcome {
        Issued { session: Id, token: String },
        Revoked { session: Id },
    }
    let login = tokio::spawn(async move {
        let session = login_store
            .create_session_checked(account.id, "hash", None, "browser", "", &login_token)
            .await?;
        match login_store
            .issue_space_session(space, account.id, session.id)
            .await
        {
            Ok(token) => Ok::<_, neha_host::HostError>(LoginOutcome::Issued {
                session: session.id,
                token,
            }),
            // A login that won the Account lock but lost the race to commit
            // its Space credential is a legitimate logout-all outcome: the
            // new root Session must then be reported in `revoked.sessions`.
            Err(neha_host::HostError::SpaceNotFound) => Ok(LoginOutcome::Revoked {
                session: session.id,
            }),
            Err(error) => Err(error),
        }
    });
    transaction.commit().await.unwrap();
    let revoked = tokio::time::timeout(std::time::Duration::from_secs(20), revoke)
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .unwrap();
    let login = tokio::time::timeout(std::time::Duration::from_secs(20), login)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    for (_, session_id) in &revoked.credentials {
        assert!(
            revoked.sessions.contains(session_id),
            "a notification named a root Session that survived"
        );
    }
    match login {
        LoginOutcome::Issued { session, token } => {
            let resolved = store.resolve_space_session(space, &token).await.unwrap();
            if revoked.sessions.contains(&session) {
                assert!(resolved.is_none());
            } else {
                assert_eq!(
                    resolved.map(|session| session.host_session_id),
                    Some(session)
                );
            }
        }
        LoginOutcome::Revoked { session } => {
            assert!(
                revoked.sessions.contains(&session),
                "a failed Space session issuance must name the revoked new root Session"
            );
        }
    }
}

#[tokio::test]
async fn control_pool_survives_a_full_business_pool() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL control-pool test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let max = neha_record_sql::postgres::pool_max_connections() as usize;
    let (pool, schema) = test_pool(&url).await.unwrap();
    let control_pool = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let first = Id::new();
    let second = Id::new();
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        control_pool.clone(),
        "test".to_owned(),
        "default",
    )
    .await
    .unwrap();
    let first_lease = neha_record_sql::postgres::lease::SpaceLease::acquire(
        control_pool.clone(),
        first,
        node.clone(),
    )
    .await
    .unwrap();
    let second_lease =
        neha_record_sql::postgres::lease::SpaceLease::acquire(control_pool.clone(), second, node)
            .await
            .unwrap();
    let host =
        neha_host::HostStore::open_postgres_with_control((*pool).clone(), control_pool.clone())
            .await
            .unwrap();
    let first_permit = neha_record_sql::postgres::space_semaphore(first)
        .clone()
        .acquire_owned()
        .await
        .unwrap();
    let second_permit = neha_record_sql::postgres::space_semaphore(second)
        .clone()
        .acquire_owned()
        .await
        .unwrap();
    let mut connections = vec![pool.acquire().await.unwrap(), pool.acquire().await.unwrap()];
    while connections.len() < max {
        connections.push(pool.acquire().await.unwrap());
    }
    let maintenance = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some(lock) = host.try_maintenance_lock().await.unwrap() {
                break lock;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("maintenance must not wait for the full business pool");
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            neha_record_sql::postgres::lease::renew_for_test(&first_lease)
                .await
                .unwrap()
                && neha_record_sql::postgres::lease::renew_for_test(&second_lease)
                    .await
                    .unwrap()
        })
        .await
        .expect("heartbeats must not wait for the full business pool")
    );
    drop(maintenance);
    drop(connections);
    drop((first_permit, second_permit));
    first_lease.release().await.unwrap();
    second_lease.release().await.unwrap();
    drop(host);
    control_pool.close().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[tokio::test]
async fn postgres_host_supported_baselines_expand_without_advancing_and_preserve_rows() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = test_pool(&url).await.unwrap();
    let admin = test_admin_pool(&url, &schema).await.unwrap();
    let account_id = neha::id::Id::new().to_string();
    let session_id = neha::id::Id::new().to_string();
    let invitation_id = neha::id::Id::new().to_string();
    let space_id = neha::id::Id::new().to_string();
    let token_hash = [7_u8; 32];
    let invitation_token = "a".repeat(43);
    let invitation_hash = neha_host::store::hash_token(&invitation_token);
    let now = neha::time::Timestamp::now().as_microseconds();
    sqlx::query(
        "INSERT INTO host_accounts \
             (id, email, display_name, password_hash, is_operator, space_quota, status, \
              email_verified, created_at) \
             VALUES ($1, 'owner@example.com', 'Owner', 'hash', 1, 3, 'active', 1, $2)",
    )
    .bind(&account_id)
    .bind(now)
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO host_sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen) \
             VALUES ($1, $2, $3, 'cli', 'Workstation', $4, $4)",
    )
    .bind(&session_id)
    .bind(token_hash.as_slice())
    .bind(&account_id)
    .bind(now)
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO space_invitations \
             (id, token_hash, space_id, created_by, created_at, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(&invitation_id)
    .bind(invitation_hash.as_slice())
    .bind(&space_id)
    .bind(&account_id)
    .bind(now - 1)
    .bind(now + 60_000_000)
    .execute(&admin)
    .await
    .unwrap();

    // 1. N-1 baseline (missing v17/v18/v19 objects) requires expand and keeps H-1.
    drop_v17_host_columns(&admin).await;
    drop_v18_host_columns(&admin).await;
    drop_v19_host_columns(&admin).await;
    drop_v20_host_objects(&admin).await;
    drop_v21_host_objects(&admin).await;
    drop_v22_host_objects(&admin).await;
    drop_v23_host_objects(&admin).await;
    drop_v24_host_objects(&admin).await;
    sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
        .bind(HOST_SCHEMA_VERSION - 1)
        .execute(&admin)
        .await
        .unwrap();
    let mut connection = admin.acquire().await.unwrap();
    assert!(host_v16_schema_present(&mut connection).await.unwrap());
    assert!(!host_v17_schema_present(&mut connection).await.unwrap());
    assert!(!host_v18_schema_present(&mut connection).await.unwrap());
    assert!(!host_v19_schema_present(&mut connection).await.unwrap());
    assert!(!host_v20_schema_present(&mut connection).await.unwrap());
    assert!(!host_v21_schema_present(&mut connection).await.unwrap());
    assert!(!host_v22_schema_present(&mut connection).await.unwrap());
    assert!(!host_v23_schema_present(&mut connection).await.unwrap());
    assert!(!host_v24_schema_present(&mut connection).await.unwrap());
    drop(connection);
    let error = initialize(&admin).await.unwrap_err();
    assert!(
        error.to_string().contains("run migrate-schema --expand"),
        "{error}"
    );
    let error = verify_schema_versions(&pool).await.unwrap_err();
    assert!(
        error.to_string().contains("run migrate-schema --expand"),
        "{error}"
    );
    let mut connection = admin.acquire().await.unwrap();
    crate::postgres::migrate_schema::expand(&mut connection)
        .await
        .unwrap();
    assert!(host_v17_schema_present(&mut connection).await.unwrap());
    assert!(host_v18_schema_present(&mut connection).await.unwrap());
    assert!(host_v19_schema_present(&mut connection).await.unwrap());
    assert!(host_v20_schema_present(&mut connection).await.unwrap());
    assert!(host_v21_schema_present(&mut connection).await.unwrap());
    assert!(host_v22_schema_present(&mut connection).await.unwrap());
    assert!(host_v23_schema_present(&mut connection).await.unwrap());
    assert!(host_v24_schema_present(&mut connection).await.unwrap());
    let expanded: (i64, i64) =
        sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
            .fetch_one(&mut *connection)
            .await
            .unwrap();
    assert_eq!(expanded, (HOST_SCHEMA_VERSION - 1, HOST_SCHEMA_VERSION - 1));
    drop(connection);
    grant_v16_host_tables_to_runtime(&admin, &schema).await;
    verify_schema_versions(&pool).await.unwrap();
    initialize(&admin).await.unwrap();
    let retained: (i64, i64) =
        sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(retained, (HOST_SCHEMA_VERSION - 1, HOST_SCHEMA_VERSION - 1));

    // 2. Oldest-supported baseline (H-2 with v15 present, missing v16..v20).
    drop_v16_host_tables(&admin).await;
    drop_v17_host_columns(&admin).await;
    drop_v18_host_columns(&admin).await;
    drop_v19_host_columns(&admin).await;
    drop_v20_host_objects(&admin).await;
    drop_v21_host_objects(&admin).await;
    drop_v22_host_objects(&admin).await;
    drop_v23_host_objects(&admin).await;
    drop_v24_host_objects(&admin).await;
    sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
        .bind(HOST_SCHEMA_VERSION - 2)
        .execute(&admin)
        .await
        .unwrap();
    let mut connection = admin.acquire().await.unwrap();
    assert!(host_v15_schema_present(&mut connection).await.unwrap());
    assert!(!host_v16_schema_present(&mut connection).await.unwrap());
    assert!(!host_v17_schema_present(&mut connection).await.unwrap());
    assert!(!host_v18_schema_present(&mut connection).await.unwrap());
    assert!(!host_v19_schema_present(&mut connection).await.unwrap());
    assert!(!host_v20_schema_present(&mut connection).await.unwrap());
    assert!(!host_v21_schema_present(&mut connection).await.unwrap());
    assert!(!host_v22_schema_present(&mut connection).await.unwrap());
    assert!(!host_v23_schema_present(&mut connection).await.unwrap());
    assert!(!host_v24_schema_present(&mut connection).await.unwrap());
    drop(connection);
    assert!(initialize(&admin).await.is_err());
    assert!(verify_schema_versions(&pool).await.is_err());

    let mut connection = admin.acquire().await.unwrap();
    crate::postgres::migrate_schema::expand(&mut connection)
        .await
        .unwrap();
    assert!(host_v16_schema_present(&mut connection).await.unwrap());
    assert!(host_v17_schema_present(&mut connection).await.unwrap());
    assert!(host_v18_schema_present(&mut connection).await.unwrap());
    assert!(host_v19_schema_present(&mut connection).await.unwrap());
    assert!(host_v20_schema_present(&mut connection).await.unwrap());
    assert!(host_v21_schema_present(&mut connection).await.unwrap());
    assert!(host_v22_schema_present(&mut connection).await.unwrap());
    assert!(host_v23_schema_present(&mut connection).await.unwrap());
    assert!(host_v24_schema_present(&mut connection).await.unwrap());
    drop(connection);
    grant_v16_host_tables_to_runtime(&admin, &schema).await;
    verify_schema_versions(&pool).await.unwrap();
    initialize(&admin).await.unwrap();
    let retained: (i64, i64) =
        sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(retained, (HOST_SCHEMA_VERSION - 2, HOST_SCHEMA_VERSION - 2));

    // 3. Full v14-shape baseline (missing v15..v20) expands idempotently and
    //    preserves seeded accounts, sessions, and invitations across restarts.
    sqlx::query("ALTER TABLE host_spaces DROP COLUMN IF EXISTS compute_pool")
        .execute(&admin)
        .await
        .unwrap();
    drop_v16_host_tables(&admin).await;
    drop_v17_host_columns(&admin).await;
    drop_v18_host_columns(&admin).await;
    drop_v19_host_columns(&admin).await;
    drop_v20_host_objects(&admin).await;
    drop_v21_host_objects(&admin).await;
    drop_v22_host_objects(&admin).await;
    drop_v23_host_objects(&admin).await;
    drop_v24_host_objects(&admin).await;
    sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
        .bind(HOST_SCHEMA_VERSION - 2)
        .execute(&admin)
        .await
        .unwrap();

    let mut connection = admin.acquire().await.unwrap();
    assert!(!host_v15_schema_present(&mut connection).await.unwrap());
    assert!(!host_v16_schema_present(&mut connection).await.unwrap());
    assert!(!host_v17_schema_present(&mut connection).await.unwrap());
    assert!(!host_v18_schema_present(&mut connection).await.unwrap());
    assert!(!host_v19_schema_present(&mut connection).await.unwrap());
    assert!(!host_v20_schema_present(&mut connection).await.unwrap());
    assert!(!host_v21_schema_present(&mut connection).await.unwrap());
    assert!(!host_v22_schema_present(&mut connection).await.unwrap());
    assert!(!host_v23_schema_present(&mut connection).await.unwrap());
    assert!(!host_v24_schema_present(&mut connection).await.unwrap());
    drop(connection);
    let error = initialize(&admin).await.unwrap_err();
    assert!(
        error.to_string().contains("run migrate-schema --expand"),
        "{error}"
    );
    let error = verify_schema_versions(&pool).await.unwrap_err();
    assert!(
        error.to_string().contains("run migrate-schema --expand"),
        "{error}"
    );

    let mut connection = admin.acquire().await.unwrap();
    crate::postgres::migrate_schema::expand(&mut connection)
        .await
        .unwrap();
    let expanded: (i64, i64) =
        sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
            .fetch_one(&mut *connection)
            .await
            .unwrap();
    assert_eq!(expanded, (HOST_SCHEMA_VERSION - 2, HOST_SCHEMA_VERSION - 2));
    assert!(host_v15_schema_present(&mut connection).await.unwrap());
    assert!(host_v16_schema_present(&mut connection).await.unwrap());
    assert!(host_v17_schema_present(&mut connection).await.unwrap());
    assert!(host_v18_schema_present(&mut connection).await.unwrap());
    assert!(host_v19_schema_present(&mut connection).await.unwrap());
    assert!(host_v20_schema_present(&mut connection).await.unwrap());
    assert!(host_v21_schema_present(&mut connection).await.unwrap());
    assert!(host_v22_schema_present(&mut connection).await.unwrap());
    assert!(host_v23_schema_present(&mut connection).await.unwrap());
    assert!(host_v24_schema_present(&mut connection).await.unwrap());
    drop(connection);
    grant_v16_host_tables_to_runtime(&admin, &schema).await;
    verify_schema_versions(&pool).await.unwrap();
    initialize(&admin).await.unwrap();
    let host_after_start: (i64, i64) =
        sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
            .fetch_one(&admin)
            .await
            .unwrap();
    let space_after_start: (i64, i64) =
        sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(
        host_after_start,
        (HOST_SCHEMA_VERSION - 2, HOST_SCHEMA_VERSION - 2)
    );
    assert_eq!(
        space_after_start,
        (
            neha_record_sql::schema::SCHEMA_VERSION,
            neha_record_sql::schema::SCHEMA_VERSION
        )
    );
    initialize(&admin).await.unwrap();
    let host_after_restart: (i64, i64) =
        sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
            .fetch_one(&admin)
            .await
            .unwrap();
    let space_after_restart: (i64, i64) =
        sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(host_after_restart, host_after_start);
    assert_eq!(space_after_restart, space_after_start);

    let host = neha_host::HostStore::open_postgres((*pool).clone())
        .await
        .unwrap();
    assert_eq!(host.schema_version(), HOST_SCHEMA_VERSION - 2);
    let account = host
        .account(account_id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(account.email.as_deref(), Some("owner@example.com"));
    assert_eq!(account.username, None);
    let (_, session) = host.authenticate(&token_hash).await.unwrap().unwrap();
    assert_eq!(session.id.to_string(), session_id);
    assert_eq!(session.kind, "cli");
    assert_eq!(session.name, "Workstation");
    assert_eq!(session.passkey_id, None);
    let invitation = host
        .space_invitation(&invitation_token)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(invitation.id.to_string(), invitation_id);
    assert_eq!(invitation.label, None);
    host.create_local_account("local", "Local", "hash", false, 1)
        .await
        .unwrap();
    drop(host);
    admin.close().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[tokio::test]
async fn postgres_claim_operator_serializes_concurrent_tokens_and_reserve_space_commits_cleanly() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = test_pool(&url).await.unwrap();
    let store = HostStore::open_postgres((*pool).clone()).await.unwrap();
    let expires = Timestamp::now().as_microseconds() + 60_000_000;
    let first_hash = neha_host::store::hash_token("first-operator-token");
    let second_hash = neha_host::store::hash_token("second-operator-token");
    for token_hash in [&first_hash, &second_hash] {
        sqlx::query("INSERT INTO operator_tokens (token_hash, expires_at) VALUES ($1, $2)")
            .bind(token_hash.as_slice())
            .bind(expires)
            .execute(&*pool)
            .await
            .unwrap();
    }

    let (first, second) = tokio::join!(
        store.claim_operator(&first_hash, "first@example.com", "First", "hash-1", 2),
        store.claim_operator(&second_hash, "second@example.com", "Second", "hash-2", 2),
    );
    let (winner, loser) = match (first, second) {
        (Ok(winner), Err(loser)) | (Err(loser), Ok(winner)) => (winner, loser),
        other => panic!("expected exactly one winner and one refusal, got {other:?}"),
    };
    assert!(matches!(
        loser,
        neha_host::store::HostError::AlreadyInitialized
    ));
    assert_eq!(store.all_accounts().await.unwrap().len(), 1);

    let space_id = Id::new();
    let reserved = store
        .reserve_space(space_id, "alpha", "Alpha", winner.id, 2, Some(2))
        .await
        .unwrap();
    assert_eq!(reserved.id, space_id);
    // Repeated address must roll back cleanly without corrupting the pooled connection,
    // including when a valid custom_host is supplied alongside the taken address.
    assert!(matches!(
        store
            .reserve_space(Id::new(), "alpha", "Duplicate", winner.id, 2, Some(2))
            .await,
        Err(neha_host::store::HostError::AddressTaken)
    ));
    let pools = vec!["default".to_owned()];
    assert!(matches!(
        store
            .reserve_space_in_least_loaded_pool_with_host(
                Id::new(),
                "alpha",
                Some("alpha-custom.example.org"),
                "Duplicate With Custom Host",
                winner.id,
                3,
                Some(3),
                &pools,
            )
            .await,
        Err(neha_host::store::HostError::AddressTaken)
    ));
    let second_space = store
        .reserve_space_in_least_loaded_pool_with_host(
            Id::new(),
            "beta",
            Some("beta-custom.example.org"),
            "Beta",
            winner.id,
            3,
            Some(3),
            &pools,
        )
        .await
        .unwrap();
    assert_eq!(second_space.address, "beta");
    assert_eq!(
        second_space.custom_host.as_deref(),
        Some("beta-custom.example.org")
    );
    // Duplicate custom_host must cleanly return CustomHostTaken without aborting the pool.
    assert!(matches!(
        store
            .reserve_space_in_least_loaded_pool_with_host(
                Id::new(),
                "gamma",
                Some("beta-custom.example.org"),
                "Duplicate Custom Host",
                winner.id,
                3,
                Some(3),
                &pools,
            )
            .await,
        Err(neha_host::store::HostError::CustomHostTaken)
    ));

    drop(store);
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

/// Proves the schema 69 contract backfill is transactional, clamps at exact
/// `u64::MAX`, preserves zero-token started Runs, and locks each source/totals
/// pair in the live writer's order while held in the transaction.
#[tokio::test]
async fn postgres_usage_totals_backfill_is_transactional_and_lock_ordered() {
    use neha_record_sql::postgres::schema::{
        BOT_USAGE_COST_TOTALS_BACKFILL_LOCKS, BOT_USAGE_TOTALS_BACKFILL_LOCKS,
    };
    use sqlx::Connection as _;

    // Structural guard: the lock text must name the source SHARE lock before
    // the totals EXCLUSIVE lock for both table pairs.
    let totals_locks = BOT_USAGE_TOTALS_BACKFILL_LOCKS;
    assert!(
        totals_locks.find("LOCK TABLE runs IN SHARE MODE").unwrap()
            < totals_locks
                .find("LOCK TABLE bot_usage_totals IN EXCLUSIVE MODE")
                .unwrap(),
        "{totals_locks}"
    );
    let cost_locks = BOT_USAGE_COST_TOTALS_BACKFILL_LOCKS;
    assert!(
        cost_locks
            .find("LOCK TABLE usage_records IN SHARE MODE")
            .unwrap()
            < cost_locks
                .find("LOCK TABLE bot_usage_cost_totals IN EXCLUSIVE MODE")
                .unwrap(),
        "{cost_locks}"
    );

    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL backfill test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (runtime, schema) = test_pool(&url).await.unwrap();
    let admin = test_admin_pool(&url, &schema).await.unwrap();
    let space = Id::new();
    sqlx::query(
        "INSERT INTO host_spaces \
         (id, address, name, owner_account_id, status, created_at) \
         VALUES ($1, 'backfill-test', 'Backfill Test', 'owner', 'active', 0)",
    )
    .bind(space.to_string())
    .execute(&admin)
    .await
    .unwrap();
    for (run, bot, started_at, usage) in [
        (
            "run-carry-1",
            "bot-carry",
            Some(100_i64),
            [600_000_000_i64, 0, 0, 0, 0, 0],
        ),
        (
            "run-carry-2",
            "bot-carry",
            Some(50),
            [600_000_000, 0, 0, 0, 0, 0],
        ),
        ("run-zero", "bot-zero", Some(10), [0, 0, 0, 0, 0, 0]),
        ("run-unstarted", "bot-unstarted", None, [7, 7, 7, 7, 7, 7]),
        ("run-sat-1", "bot-sat", Some(20), [i64::MAX, 0, 0, 0, 0, 0]),
        ("run-sat-2", "bot-sat", Some(20), [i64::MAX, 0, 0, 0, 0, 0]),
        ("run-sat-3", "bot-sat", Some(20), [i64::MAX, 0, 0, 0, 0, 0]),
    ] {
        sqlx::query(
            "INSERT INTO runs (\
             space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
             quiet, status, started_at, seq, usage_seq, cwd_writable, \
             usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
             usage_reasoning, usage_web_search_requests, steps_json, plan_json) \
             VALUES ($1, $2, 'chat-1', $3, 'user-1', 'command-1', 'message-1', 'chat', \
             0, 'succeeded', $4, 1, 1, 0, $5, $6, $7, $8, $9, $10, '[]', '[]')",
        )
        .bind(*space.as_uuid())
        .bind(run)
        .bind(bot)
        .bind(started_at)
        .bind(usage[0])
        .bind(usage[1])
        .bind(usage[2])
        .bind(usage[3])
        .bind(usage[4])
        .bind(usage[5])
        .execute(&admin)
        .await
        .unwrap();
    }
    for (id, bot, cost, savings) in [
        ("usage-carry-1", Some("bot-carry"), 600_000_000_i64, 5_i64),
        ("usage-carry-2", Some("bot-carry"), 600_000_000, 7),
        ("usage-neg", Some("bot-carry"), -5, -7),
        ("usage-no-bot", None, 9, 9),
    ] {
        sqlx::query(
            "INSERT INTO usage_records (\
             space_id, id, idempotency_key, created_at, month_key, day_key, \
             acting_user_id, bot_id, call_kind, provider_scope, provider_id, \
             provider_name, model_name, uncached_input, cache_read, cache_write, output, \
             reasoning, cost_micro_usd, cache_savings_micro_usd, pricing_status) \
             VALUES ($1, $2, $2, 1, '2026-12', '2026-12-01', 'user-1', $3, 'chat', \
             'deployment', 'provider', 'Provider', 'model', 0, 0, 0, 0, 0, $4, $5, 'priced')",
        )
        .bind(*space.as_uuid())
        .bind(id)
        .bind(bot)
        .bind(cost)
        .bind(savings)
        .execute(&admin)
        .await
        .unwrap();
    }

    // A rolled-back backfill leaves no totals rows (cancellation safety).
    let mut conn = admin.acquire().await.unwrap();
    let mut tx = conn.begin().await.unwrap();
    crate::postgres::migrate_schema::backfill_usage_totals(&mut tx)
        .await
        .unwrap();
    let inside: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM bot_usage_totals WHERE space_id = $1::uuid")
            .bind(*space.as_uuid())
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(
        inside, 3,
        "carry, zero, and saturated Bots; no unstarted totals"
    );
    let lock_modes: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.relname::text, l.mode \
         FROM pg_catalog.pg_locks l \
         JOIN pg_catalog.pg_class c ON c.oid = l.relation \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND l.pid = pg_catalog.pg_backend_pid() \
           AND l.granted \
           AND c.relname IN ('runs', 'bot_usage_totals', 'usage_records', 'bot_usage_cost_totals')",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    let has_lock = |table: &str, mode: &str| {
        lock_modes
            .iter()
            .any(|(name, found)| name == table && found == mode)
    };
    assert!(has_lock("runs", "ShareLock"), "{lock_modes:?}");
    assert!(
        has_lock("bot_usage_totals", "ExclusiveLock"),
        "{lock_modes:?}"
    );
    assert!(has_lock("usage_records", "ShareLock"), "{lock_modes:?}");
    assert!(
        has_lock("bot_usage_cost_totals", "ExclusiveLock"),
        "{lock_modes:?}"
    );
    tx.rollback().await.unwrap();
    let after_rollback: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM bot_usage_totals WHERE space_id = $1::uuid")
            .bind(*space.as_uuid())
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(
        after_rollback, 0,
        "a cancelled/failed backfill must roll back its rewrite"
    );

    // The committed backfill carries the exact carry/saturation/clamp results.
    let mut tx = conn.begin().await.unwrap();
    crate::postgres::migrate_schema::backfill_usage_totals(&mut tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let carry: (i64, i64, i64) = sqlx::query_as(
        "SELECT since_started_at, uncached_input_hi, uncached_input_lo \
         FROM bot_usage_totals WHERE space_id = $1::uuid AND bot_id = 'bot-carry'",
    )
    .bind(*space.as_uuid())
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(carry, (50, 1, 200_000_000));
    let zero: (i64, i64, i64) = sqlx::query_as(
        "SELECT since_started_at, uncached_input_hi, uncached_input_lo \
         FROM bot_usage_totals WHERE space_id = $1::uuid AND bot_id = 'bot-zero'",
    )
    .bind(*space.as_uuid())
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(zero, (10, 0, 0));
    let saturated: (i64, i64) = sqlx::query_as(
        "SELECT uncached_input_hi, uncached_input_lo FROM bot_usage_totals \
         WHERE space_id = $1::uuid AND bot_id = 'bot-sat'",
    )
    .bind(*space.as_uuid())
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(saturated, (18_446_744_074, 0));
    let costs: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT total_cost_hi, total_cost_lo, cache_savings_hi, cache_savings_lo \
         FROM bot_usage_cost_totals \
         WHERE space_id = $1::uuid AND acting_user_id = 'user-1' AND bot_id = 'bot-carry'",
    )
    .bind(*space.as_uuid())
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(costs, (1, 200_000_000, 0, 12));

    drop(conn);
    admin.close().await;
    runtime.close().await;
    neha_record_sql::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}
