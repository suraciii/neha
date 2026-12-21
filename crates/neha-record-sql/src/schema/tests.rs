use super::{
    RETIRED_V39_TABLES, SCHEMA_VERSION, SchemaError, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES,
    V40_TABLES, V42_TABLES, V44_TABLES, V45_TABLES, VERSION_EIGHT_STATEMENTS,
    VERSION_FIVE_STATEMENTS, VERSION_FOUR_STATEMENTS, VERSION_NINE_STATEMENTS,
    VERSION_ONE_STATEMENTS, VERSION_SEVEN_STATEMENTS, VERSION_SEVENTEEN_STATEMENTS,
    VERSION_SIX_STATEMENTS, VERSION_SIXTEEN_STATEMENTS, VERSION_THREE_STATEMENTS,
    VERSION_TWO_STATEMENTS, build_schema_version, migrate, parse_schema_build_label,
    schema_build_label,
};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, Row, SqliteConnection};

const TABLES: [&str; 10] = [
    "meta",
    "events",
    "commands",
    "accounts",
    "computer_codes",
    "computer_tokens",
    "computer_tickets",
    "run_continuations",
    "vault_values",
    "space_master_keys",
];

type SubagentRunFields = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    Option<String>,
    Option<i64>,
    Option<i64>,
    i64,
);

async fn connection() -> SqliteConnection {
    SqliteConnection::connect_with(&SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap()
}

async fn user_version(connection: &mut SqliteConnection) -> i64 {
    sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *connection)
        .await
        .unwrap()
}

async fn min_reader_version(connection: &mut SqliteConnection) -> i64 {
    let value: String =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'min_reader_version'")
            .fetch_one(&mut *connection)
            .await
            .unwrap();
    value.parse().unwrap()
}

async fn table_exists(connection: &mut SqliteConnection, table: &str) -> bool {
    let found: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?")
            .bind(table)
            .fetch_optional(&mut *connection)
            .await
            .unwrap();

    found.is_some()
}

async fn message_columns(connection: &mut SqliteConnection) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM pragma_table_info('messages')")
        .fetch_all(&mut *connection)
        .await
        .unwrap()
}

async fn drop_v37_tables(connection: &mut SqliteConnection) {
    sqlx::query("DROP TABLE IF EXISTS messages_fts")
        .execute(&mut *connection)
        .await
        .unwrap();
    for table in V37_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
            .execute(&mut *connection)
            .await
            .unwrap();
    }
}

async fn assert_search_indexes(connection: &mut SqliteConnection) {
    let event_indexes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'index' AND name = 'events_kind_seq'",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert_eq!(event_indexes, 1);
    let carrier: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master \
         WHERE type = 'index' AND name = 'messages_chat_file_seq'",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert!(
        carrier
            .to_ascii_uppercase()
            .contains("WHERE FILE_ID IS NOT NULL"),
        "{carrier}"
    );
}

#[tokio::test]
async fn a_current_legacy_restore_without_event_kind_skips_the_kind_index() {
    let mut connection = connection().await;
    for statement in [
        "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
        "CREATE TABLE events (seq INTEGER PRIMARY KEY, data TEXT NOT NULL)",
        "INSERT INTO events VALUES (1, 'keep')",
        "PRAGMA user_version = 37",
    ] {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }

    migrate(&mut connection).await.unwrap();
    migrate(&mut connection).await.unwrap();

    let indexes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'index' AND name = 'events_kind_seq'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(indexes, 0, "legacy restore has no events.kind to index");
}

#[tokio::test]
async fn the_event_kind_index_is_created_idempotently() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    migrate(&mut connection).await.unwrap();

    let indexes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'index' AND name = 'events_kind_seq'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(indexes, 1);
    assert_search_indexes(&mut connection).await;
}

#[tokio::test]
async fn the_task_ready_index_is_fresh_expanded_and_legacy_guarded() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'index' AND name = 'tasks_group_ready'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(count, 1, "a fresh schema has the ready Task index");

    sqlx::query("DROP INDEX tasks_group_ready")
        .execute(&mut connection)
        .await
        .unwrap();
    migrate(&mut connection).await.unwrap();
    migrate(&mut connection).await.unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'index' AND name = 'tasks_group_ready'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        count, 1,
        "an expanded current schema is repaired idempotently"
    );

    sqlx::query("DROP INDEX tasks_group_ready")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DROP INDEX tasks_active_run")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE tasks DROP COLUMN active_run_id")
        .execute(&mut connection)
        .await
        .unwrap();
    migrate(&mut connection).await.unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'index' AND name = 'tasks_group_ready'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        count, 0,
        "a legacy projection has no active_run_id to index"
    );

    sqlx::query("ALTER TABLE tasks ADD COLUMN active_run_id TEXT")
        .execute(&mut connection)
        .await
        .unwrap();
    migrate(&mut connection).await.unwrap();
    migrate(&mut connection).await.unwrap();
    let definition: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master \
         WHERE type = 'index' AND name = 'tasks_group_ready'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    let predicate = definition.to_ascii_uppercase();
    assert!(predicate.contains("STATE = 'READY'"), "{definition}");
    assert!(predicate.contains("ACTIVE_RUN_ID IS NULL"), "{definition}");
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_index_info('tasks_group_ready') ORDER BY seqno",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(columns, ["group_id", "task_id"]);
}

#[tokio::test]
async fn the_unsynced_deployment_usage_index_is_fresh_upgraded_and_used_by_planner() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'index' AND name = 'usage_records_unsynced_deployment'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        count, 1,
        "a fresh v38 schema has usage_records_unsynced_deployment"
    );

    // Simulate an existing v38 database predating the partial index and verify
    // re-running migrate repairs it idempotently without bumping SCHEMA_VERSION.
    sqlx::query("DROP INDEX usage_records_unsynced_deployment")
        .execute(&mut connection)
        .await
        .unwrap();
    migrate(&mut connection).await.unwrap();
    migrate(&mut connection).await.unwrap();
    let definition: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master \
         WHERE type = 'index' AND name = 'usage_records_unsynced_deployment'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    let predicate = definition.to_ascii_uppercase();
    assert!(
        predicate.contains("PROVIDER_SCOPE = 'DEPLOYMENT'"),
        "{definition}"
    );
    assert!(predicate.contains("DEPLOYMENT_SYNCED = 0"), "{definition}");
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_index_info('usage_records_unsynced_deployment') ORDER BY seqno",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(columns, ["created_at"]);

    // Seed synced deployment rows and one unsynced row + ANALYZE so SQLite's
    // planner validates the partial-index predicate and avoids a temp sort.
    for index in 0..32_i64 {
        let synced = i64::from(index > 0);
        sqlx::query(
            "INSERT INTO usage_records \
             (id, idempotency_key, created_at, month_key, day_key, acting_user_id, \
              call_kind, provider_scope, provider_id, provider_name, model_name, \
              uncached_input, cache_read, cache_write, output, reasoning, \
              cost_micro_usd, cache_savings_micro_usd, pricing_status, deployment_synced) \
             VALUES (?, ?, ?, '2026-12', '2026-12-09', 'u1', 'run', 'deployment', \
                     'p1', 'Provider', 'm1', 1, 0, 0, 1, 0, 100, 0, 'priced', ?)",
        )
        .bind(format!("rec-{index}"))
        .bind(format!("key-{index}"))
        .bind(1_000 + index)
        .bind(synced)
        .execute(&mut connection)
        .await
        .unwrap();
    }
    sqlx::query("ANALYZE usage_records")
        .execute(&mut connection)
        .await
        .unwrap();

    let list_plan: Vec<String> = sqlx::query(
        "EXPLAIN QUERY PLAN \
         SELECT id FROM usage_records INDEXED BY usage_records_unsynced_deployment \
         WHERE provider_scope = 'deployment' AND deployment_synced = 0 \
         ORDER BY created_at ASC",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap()
    .into_iter()
    .map(|row| row.try_get::<String, _>("detail").unwrap())
    .collect();
    let list_plan_text = list_plan.join("\n");
    assert!(
        list_plan_text.contains("usage_records_unsynced_deployment"),
        "list query must use usage_records_unsynced_deployment: {list_plan_text}"
    );
    assert!(
        !list_plan_text.contains("USE TEMP B-TREE FOR ORDER BY"),
        "list query must avoid temp sort: {list_plan_text}"
    );

    let sum_plan: Vec<String> = sqlx::query(
        "EXPLAIN QUERY PLAN \
         SELECT COALESCE(SUM(cost_micro_usd), 0) \
         FROM usage_records INDEXED BY usage_records_unsynced_deployment \
         WHERE provider_scope = 'deployment' AND deployment_synced = 0",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap()
    .into_iter()
    .map(|row| row.try_get::<String, _>("detail").unwrap())
    .collect();
    let sum_plan_text = sum_plan.join("\n");
    assert!(
        sum_plan_text.contains("usage_records_unsynced_deployment"),
        "sum query must use usage_records_unsynced_deployment: {sum_plan_text}"
    );
}

#[tokio::test]
async fn upgrades_a_version_thirty_nine_database_with_the_compute_usage_ledger() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query(
        "INSERT INTO usage_records \
         (id, idempotency_key, created_at, month_key, day_key, acting_user_id, \
          call_kind, provider_scope, provider_id, provider_name, model_name, \
          uncached_input, cache_read, cache_write, output, reasoning, \
          cost_micro_usd, cache_savings_micro_usd, pricing_status) \
         VALUES ('model-1', 'model-key', 1_000, '2026-12', '2026-12-09', 'u1', 'run', \
                 'deployment', 'p1', 'Provider', 'm1', 1, 0, 0, 1, 0, 250, 0, 'priced')",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    // Return the database to the pre-compute schema 39 shape.
    for statement in [
        "DROP INDEX compute_usage_unsynced_deployment",
        "DROP INDEX compute_usage_created",
        "DROP INDEX compute_usage_owner_created",
        "DROP INDEX compute_usage_month_owner",
        "DROP INDEX compute_usage_idempotency",
        "DROP TABLE compute_usage_records",
        "PRAGMA user_version = 39",
        "UPDATE meta SET value = '39' WHERE key = 'min_reader_version'",
    ] {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    for table in V40_TABLES {
        assert!(
            !table_exists(&mut connection, table).await,
            "the schema 39 fixture still has {table}"
        );
    }

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        39,
        "a v39 database is now N-3: it upgrades, but keeps its older reader gate"
    );
    for table in V40_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
        let unsupported: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info(?) \
             WHERE upper(type) NOT IN ('TEXT', 'BIGINT', 'INTEGER')",
        )
        .bind(table)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(unsupported, 0, "{table} has a non-portable column type");
    }
    let indexes: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master \
         WHERE type = 'index' AND tbl_name = 'compute_usage_records' AND sql IS NOT NULL \
         ORDER BY name",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        indexes,
        [
            "compute_usage_created",
            "compute_usage_idempotency",
            "compute_usage_month_owner",
            "compute_usage_owner_created",
            "compute_usage_unsynced_deployment",
        ]
    );
    let definition: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master \
         WHERE type = 'index' AND name = 'compute_usage_unsynced_deployment'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert!(
        definition
            .to_ascii_uppercase()
            .contains("WHERE BILLING_SCOPE = 'DEPLOYMENT' AND DEPLOYMENT_SYNCED = 0"),
        "{definition}"
    );
    let model_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM usage_records")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(
        model_rows, 1,
        "the additive upgrade keeps Model billing rows"
    );

    // New ledger rows keep their documented defaults, and one idempotency key
    // can only ever name one slice.
    sqlx::query(
        "INSERT INTO compute_usage_records \
         (id, idempotency_key, created_at, month_key, day_key, owner_user_id, \
          computer_id, computer_name, session_id, slice_index, duration_seconds, \
          billing_scope, rate_micro_usd_per_hour, cost_micro_usd) \
         VALUES ('compute-manual', 'compute:space:session:0', 2_000, '2026-12', '2026-12-09', \
                 'u1', 'pc1', 'PC', 'session', 0, 60, 'deployment', 60_000, 1_000)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    let defaults: (i64, i64) = sqlx::query_as(
        "SELECT is_default, deployment_synced FROM compute_usage_records \
         WHERE id = 'compute-manual'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(defaults, (0, 1));
    let duplicate = sqlx::query(
        "INSERT INTO compute_usage_records \
         (id, idempotency_key, created_at, month_key, day_key, owner_user_id, \
          computer_id, computer_name, session_id, slice_index, duration_seconds, \
          billing_scope, rate_micro_usd_per_hour, cost_micro_usd) \
         VALUES ('compute-2', 'compute:space:session:0', 2_001, '2026-12', '2026-12-09', \
                 'u1', 'pc1', 'PC', 'session', 0, 60, 'deployment', 60_000, 1_000)",
    )
    .execute(&mut connection)
    .await;
    assert!(duplicate.is_err(), "idempotency keys are unique");

    // The partial index serves the reconciliation scan without a temp sort.
    for index in 0..32_i64 {
        sqlx::query(
            "INSERT INTO compute_usage_records \
             (id, idempotency_key, created_at, month_key, day_key, owner_user_id, \
              computer_id, computer_name, session_id, slice_index, duration_seconds, \
              billing_scope, rate_micro_usd_per_hour, cost_micro_usd, deployment_synced) \
             VALUES (?, ?, ?, '2026-12', '2026-12-09', 'u1', 'pc1', 'PC', 'session', \
                     1, 60, 'deployment', 60_000, 1_000, ?)",
        )
        .bind(format!("compute-{index}"))
        .bind(format!("compute:space:session:{}", index + 1))
        .bind(3_000 + index)
        .bind(i64::from(index > 0))
        .execute(&mut connection)
        .await
        .unwrap();
    }
    sqlx::query("ANALYZE compute_usage_records")
        .execute(&mut connection)
        .await
        .unwrap();
    let plan: Vec<String> = sqlx::query(
        "EXPLAIN QUERY PLAN \
         SELECT id FROM compute_usage_records \
         INDEXED BY compute_usage_unsynced_deployment \
         WHERE billing_scope = 'deployment' AND deployment_synced = 0 \
         ORDER BY created_at ASC",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap()
    .into_iter()
    .map(|row| row.try_get::<String, _>("detail").unwrap())
    .collect();
    let plan = plan.join("\n");
    assert!(
        plan.contains("compute_usage_unsynced_deployment"),
        "unsynced scan must use the partial index: {plan}"
    );
    assert!(
        !plan.contains("USE TEMP B-TREE FOR ORDER BY"),
        "unsynced scan must avoid a temp sort: {plan}"
    );
}

#[tokio::test]
async fn upgrades_a_version_forty_two_database_with_the_channel_and_background_tables() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query(
        "INSERT INTO usage_records \
         (id, idempotency_key, created_at, month_key, day_key, acting_user_id, \
          call_kind, provider_scope, provider_id, provider_name, model_name, \
          uncached_input, cache_read, cache_write, output, reasoning, \
          cost_micro_usd, cache_savings_micro_usd, pricing_status) \
         VALUES ('model-1', 'model-key', 1_000, '2026-12', '2026-12-09', 'u1', 'run', \
                 'deployment', 'p1', 'Provider', 'm1', 1, 0, 0, 1, 0, 250, 0, 'priced')",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    // Return the database to the schema 42 shape, before the channel and
    // background tables.
    for statement in [
        "DROP TABLE computer_workspace_archives",
        "DROP INDEX background_processes_chat",
        "DROP INDEX background_processes_owner",
        "DROP TABLE background_processes",
        "DROP INDEX idx_channel_run_origins_connection",
        "DROP INDEX channel_approval_tags_tag",
        "DROP INDEX idx_channel_inbound_messages_created",
        "DROP INDEX idx_channel_connections_poll",
        "DROP TABLE channel_run_origins",
        "DROP TABLE channel_inbound_messages",
        "DROP TABLE channel_approval_tags",
        "DROP TABLE channel_connections",
        "PRAGMA user_version = 42",
        "UPDATE meta SET value = '42' WHERE key = 'min_reader_version'",
    ] {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    for table in V42_TABLES {
        assert!(
            !table_exists(&mut connection, table).await,
            "the schema 42 fixture still has {table}"
        );
    }
    for table in V44_TABLES {
        assert!(
            !table_exists(&mut connection, table).await,
            "the schema 42 fixture still has {table}"
        );
    }
    for table in V45_TABLES {
        assert!(
            !table_exists(&mut connection, table).await,
            "the schema 42 fixture still has {table}"
        );
    }

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        42,
        "a schema older than N-2 keeps its existing reader gate"
    );
    for table in V42_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
        let unsupported: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info(?) \
             WHERE upper(type) NOT IN ('TEXT', 'BIGINT', 'INTEGER')",
        )
        .bind(table)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(unsupported, 0, "{table} has a non-portable column type");
    }
    for table in V44_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
        let unsupported: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info(?) \
             WHERE upper(type) NOT IN ('TEXT', 'BIGINT', 'INTEGER')",
        )
        .bind(table)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(unsupported, 0, "{table} has a non-portable column type");
    }
    for table in V45_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
        let unsupported: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info(?) \
             WHERE upper(type) NOT IN ('TEXT', 'BIGINT', 'INTEGER')",
        )
        .bind(table)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(unsupported, 0, "{table} has a non-portable column type");
    }
    for (table, expected) in [
        (
            "channel_connections",
            &[
                "channel_connections_user_kind",
                "idx_channel_connections_poll",
            ][..],
        ),
        (
            "channel_run_origins",
            &["idx_channel_run_origins_connection"][..],
        ),
    ] {
        let indexes: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master \
             WHERE type = 'index' AND tbl_name = ? AND sql IS NOT NULL ORDER BY name",
        )
        .bind(table)
        .fetch_all(&mut connection)
        .await
        .unwrap();
        assert_eq!(indexes, expected, "{table} index list");
    }
    let connection_index: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_index_info('idx_channel_connections_poll') ORDER BY seqno",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        connection_index,
        ["status", "poller_lease_until"],
        "the poll index serves the status and lease scan"
    );
    let unique_index: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_index_info('channel_connections_user_kind') ORDER BY seqno",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        unique_index,
        ["user_id", "channel_kind"],
        "one User holds one connection per channel kind"
    );
    let origin_index: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_index_info('idx_channel_run_origins_connection') ORDER BY seqno",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(origin_index, ["connection_id"]);

    // New channel rows keep their documented defaults, and one User has at most
    // one connection per channel kind.
    sqlx::query(
        "INSERT INTO channel_connections \
         (id, user_id, channel_kind, external_bot_id, external_user_id, base_url, \
          created_at, updated_at) \
         VALUES ('conn-1', 'user-1', 'weixin', 'bot-1', 'wx-user-1', 'https://api', 1, 2)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    let defaults: (String, String, String, String, i64) = sqlx::query_as(
        "SELECT sync_cursor, last_context_token, sync_mode, status, token_generation \
         FROM channel_connections WHERE id = 'conn-1'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        defaults,
        (
            String::new(),
            String::new(),
            "smart".to_owned(),
            "active".to_owned(),
            1
        )
    );
    let duplicate = sqlx::query(
        "INSERT INTO channel_connections \
         (id, user_id, channel_kind, external_bot_id, external_user_id, base_url, \
          created_at, updated_at) \
         VALUES ('conn-2', 'user-1', 'weixin', 'bot-2', 'wx-user-2', 'https://api', 1, 2)",
    )
    .execute(&mut connection)
    .await;
    assert!(
        duplicate.is_err(),
        "one User may hold one connection per channel kind"
    );
    sqlx::query(
        "INSERT INTO channel_run_origins (run_id, connection_id, created_at) VALUES ('run-1', 'conn-1', 3)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    let duplicate_origin = sqlx::query(
        "INSERT INTO channel_run_origins (run_id, connection_id, created_at) VALUES ('run-1', 'conn-1', 4)",
    )
    .execute(&mut connection)
    .await;
    assert!(duplicate_origin.is_err(), "one Run has one origin");

    // A v40 upgrade preserves the schema 40 billing rows.
    let model_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM usage_records")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(
        model_rows, 1,
        "the additive upgrade keeps Model billing rows"
    );

    // Re-running the migration on the upgraded database changes nothing.
    migrate(&mut connection).await.unwrap();
    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    let channel_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM channel_connections")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(channel_rows, 1, "a repeated migration keeps channel rows");
}

#[tokio::test]
async fn the_runtime_run_indexes_are_fresh_expanded_and_legacy_guarded() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    for (index, expected_columns, predicate) in [
        (
            "runs_active_bot",
            &["bot_id", "seq"][..],
            "SUBAGENT IS NULL",
        ),
        (
            "runs_pending_delivery",
            &["bot_id", "seq"][..],
            "DELIVERED = 0",
        ),
        (
            "runs_active_subagent",
            &["bot_id", "subagent", "seq"][..],
            "SUBAGENT IS NOT NULL",
        ),
        (
            "runs_standing_active",
            &["standing_work_id", "seq"][..],
            "ORIGIN = 'STANDING_WORK'",
        ),
        (
            "runs_standing_quiet",
            &["standing_work_id", "standing_scheduled_at", "seq"][..],
            "QUIET = 1",
        ),
    ] {
        let definition: String =
            sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE type = 'index' AND name = ?")
                .bind(index)
                .fetch_one(&mut connection)
                .await
                .unwrap();
        let columns: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT name FROM pragma_index_info('{index}') ORDER BY seqno"
        )))
        .fetch_all(&mut connection)
        .await
        .unwrap();
        assert_eq!(columns, expected_columns, "a fresh schema has {index}");
        assert!(
            definition.to_ascii_uppercase().contains(predicate),
            "{index} keeps its partial predicate: {definition}"
        );
    }

    // An expanded current schema repairs a dropped index idempotently.
    for index in [
        "runs_active_bot",
        "runs_pending_delivery",
        "runs_active_subagent",
        "runs_standing_active",
        "runs_standing_quiet",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX {index}")))
            .execute(&mut connection)
            .await
            .unwrap();
    }
    migrate(&mut connection).await.unwrap();
    migrate(&mut connection).await.unwrap();
    for index in [
        "runs_active_bot",
        "runs_pending_delivery",
        "runs_active_subagent",
        "runs_standing_active",
        "runs_standing_quiet",
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?",
        )
        .bind(index)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(count, 1, "an expanded schema repairs {index}");
    }

    // A legacy restore without the projection table has no Runs to index.
    sqlx::query("DROP TABLE runs")
        .execute(&mut connection)
        .await
        .unwrap();
    migrate(&mut connection).await.unwrap();
    migrate(&mut connection).await.unwrap();
    for index in [
        "runs_active_bot",
        "runs_pending_delivery",
        "runs_active_subagent",
        "runs_standing_active",
        "runs_standing_quiet",
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?",
        )
        .bind(index)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(count, 0, "a legacy restore has no runs to index");
    }
}

#[tokio::test]
async fn the_file_scope_projection_is_fresh_expanded_and_marker_resetting() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    assert!(table_exists(&mut connection, "file_scopes").await);
    let columns: Vec<(String, i64)> =
        sqlx::query_as("SELECT name, pk FROM pragma_table_info('file_scopes') ORDER BY cid")
            .fetch_all(&mut connection)
            .await
            .unwrap();
    assert_eq!(
        columns
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        [
            "chat_id",
            "file_id",
            "name",
            "name_folded",
            "media_type",
            "sha256",
            "size",
            "author",
            "acting_id",
            "at",
            "seq"
        ]
    );
    assert_eq!(
        columns
            .iter()
            .filter(|(_, pk)| *pk > 0)
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["chat_id", "file_id"]
    );

    // A schema 38 database written before this table existed carries a marker
    // that cannot certify it. The expansion creates the table and drops the
    // marker in one transaction so the next open rebuilds from seq0.
    sqlx::query(
        "INSERT INTO meta (key, value) VALUES \
         ('projection_seq', '1'), ('hot_state_manifest_version', '3'), \
         ('max_authority_kind_version', '36') \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query("DROP TABLE file_scopes")
        .execute(&mut connection)
        .await
        .unwrap();
    migrate(&mut connection).await.unwrap();
    assert!(table_exists(&mut connection, "file_scopes").await);
    let markers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM meta WHERE key IN \
         ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(markers, 0, "the missing table must invalidate trust");

    // An existing table is left alone; a later open must not reset trust.
    sqlx::query(
        "INSERT INTO meta (key, value) VALUES ('projection_seq', '1') \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    migrate(&mut connection).await.unwrap();
    let marker: Option<String> =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'projection_seq'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(marker.as_deref(), Some("1"));

    // A version 2 marker belongs to an older writer that may still be serving.
    // Creating the table must leave that triple intact so its append gate
    // keeps accepting writes; the new writer rebuilds on its own.
    sqlx::query(
        "INSERT INTO meta (key, value) VALUES \
         ('projection_seq', '1'), ('hot_state_manifest_version', '2'), \
         ('max_authority_kind_version', '36') \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query("DROP TABLE file_scopes")
        .execute(&mut connection)
        .await
        .unwrap();
    migrate(&mut connection).await.unwrap();
    assert!(table_exists(&mut connection, "file_scopes").await);
    let markers: Vec<(String, String)> = sqlx::query_as(
        "SELECT key, value FROM meta WHERE key IN \
         ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version') \
         ORDER BY key",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        markers,
        [
            ("hot_state_manifest_version".to_owned(), "2".to_owned()),
            ("max_authority_kind_version".to_owned(), "36".to_owned()),
            ("projection_seq".to_owned(), "1".to_owned()),
        ]
    );
    let one = neha::seq::Seq::from_i64(1).unwrap();
    assert!(
        crate::projection::validate_legacy_append_marker(Some("1"), one).is_ok(),
        "the older writer's append gate must still pass"
    );
    assert!(
        crate::projection::validate_append_marker(Some("1"), Some("2"), one).is_err(),
        "the new writer must rebuild instead of re-signing"
    );
}

/// A database whose marker claims the current manifest still cannot certify a
/// File-scope table this build has to create: the new manifest promises the
/// table, so the expansion drops the marker and the next open rebuilds.
#[tokio::test]
async fn the_current_manifest_marker_cannot_certify_a_missing_file_scope_table() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query(
        "INSERT INTO meta (key, value) VALUES \
         ('projection_seq', '1'), ('hot_state_manifest_version', '16'), \
         ('max_authority_kind_version', '36') \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query("DROP TABLE file_scopes")
        .execute(&mut connection)
        .await
        .unwrap();
    migrate(&mut connection).await.unwrap();
    assert!(table_exists(&mut connection, "file_scopes").await);
    let markers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM meta WHERE key IN \
         ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        markers, 0,
        "a manifest that promised the table cannot sign its absence"
    );
}

#[tokio::test]
async fn the_retired_message_cursor_table_is_absent_fresh_and_dropped_on_upgrade() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    assert!(!table_exists(&mut connection, "proj_message_cursors").await);

    // Simulate a schema 50 database that still carries `proj_message_cursors`.
    sqlx::query(
        "CREATE TABLE proj_message_cursors (\
             chat_id TEXT NOT NULL, message_id TEXT NOT NULL, seq BIGINT NOT NULL, \
             at BIGINT NOT NULL, thread_id TEXT, bot_id TEXT, author TEXT NOT NULL, \
             reply_to_id TEXT, handoff_json TEXT, text TEXT NOT NULL, \
             file_id TEXT, card_json TEXT, \
             PRIMARY KEY (chat_id, message_id, seq))",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query("PRAGMA user_version = 50")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '50' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    assert!(table_exists(&mut connection, "proj_message_cursors").await);

    migrate(&mut connection).await.unwrap();
    assert!(!table_exists(&mut connection, "proj_message_cursors").await);
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        50,
        "a v50 database is now N-3: it upgrades, but keeps its older reader gate"
    );
}

#[tokio::test]
async fn the_message_carrier_index_waits_for_legacy_columns_and_is_idempotent() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query("DROP INDEX messages_chat_file_seq")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE messages DROP COLUMN file_id")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();
    let indexes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'index' AND name = 'messages_chat_file_seq'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(indexes, 0, "legacy messages have no file_id to index");

    sqlx::query("ALTER TABLE messages ADD COLUMN file_id TEXT")
        .execute(&mut connection)
        .await
        .unwrap();
    migrate(&mut connection).await.unwrap();
    migrate(&mut connection).await.unwrap();
    let indexes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'index' AND name = 'messages_chat_file_seq'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(indexes, 1);
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_index_info('messages_chat_file_seq') ORDER BY seqno",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(columns, ["chat_id", "file_id", "seq"]);
    let definition: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master \
         WHERE type = 'index' AND name = 'messages_chat_file_seq'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert!(
        definition
            .to_ascii_uppercase()
            .contains("WHERE FILE_ID IS NOT NULL"),
        "{definition}"
    );

    sqlx::query("DROP INDEX messages_chat_file_seq")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query(
        "CREATE INDEX messages_chat_file_seq \
         ON messages(chat_id, file_id, seq)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    migrate(&mut connection).await.unwrap();
    let definition: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master \
         WHERE type = 'index' AND name = 'messages_chat_file_seq'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert!(
        definition
            .to_ascii_uppercase()
            .contains("WHERE FILE_ID IS NOT NULL"),
        "the old full index was not replaced: {definition}"
    );
}

#[tokio::test]
async fn upgrades_a_version_thirty_six_database_with_v37_v38_tables_and_fts() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at, role) \
         VALUES ('account', 'Ada', 'hash', 1, 0, 'owner')",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    drop_v37_tables(&mut connection).await;
    for table in V38_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
            .execute(&mut connection)
            .await
            .unwrap();
    }
    for table in V38_PROJECTION_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("PRAGMA user_version = 36")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '36' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    assert!(!table_exists(&mut connection, "space_entities").await);

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        36,
        "a direct upgrade from an older baseline keeps its existing reader gate"
    );
    let accounts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(accounts, 1, "the additive upgrade keeps existing rows");
    for table in V37_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
        let definition: String =
            sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?")
                .bind(table)
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert!(
            !definition.to_ascii_uppercase().contains("WITHOUT ROWID"),
            "{table} must keep the standard rowid"
        );
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT _rowid_ FROM {table} LIMIT 1"
        )))
        .fetch_all(&mut connection)
        .await
        .unwrap();
        let unsupported: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info(?) \
             WHERE upper(type) NOT IN ('TEXT', 'BIGINT', 'INTEGER', 'BYTEA')",
        )
        .bind(table)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(unsupported, 0, "{table} has a non-portable column type");
    }
    for table in V38_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
        let definition: String =
            sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?")
                .bind(table)
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert!(
            !definition.to_ascii_uppercase().contains("WITHOUT ROWID"),
            "{table} must keep the standard rowid"
        );
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT _rowid_ FROM {table} LIMIT 1"
        )))
        .fetch_all(&mut connection)
        .await
        .unwrap();
        let unsupported: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info(?) \
             WHERE upper(type) NOT IN ('TEXT', 'BIGINT', 'INTEGER', 'BYTEA')",
        )
        .bind(table)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(unsupported, 0, "{table} has a non-portable column type");
    }
    for table in V38_PROJECTION_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
    }
    assert!(table_exists(&mut connection, "messages_fts").await);
    let fts: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'messages_fts'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert!(fts.contains("trigram case_sensitive 1"), "{fts}");
    let shadows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' \
         AND name GLOB 'messages_fts_*'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(shadows, 5);

    assert!(!table_exists(&mut connection, "space_entities").await);
    let message_index: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_index_info('messages_chat_thread_seq') ORDER BY seqno",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(message_index, ["chat_id", "thread_id", "seq"]);
    let pending: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = 'approvals_pending'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert!(
        pending.contains("decided IS NULL AND expired = 0"),
        "{pending}"
    );

    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, 36);
    assert!(table_exists(&mut connection, "messages_fts").await);
    assert_search_indexes(&mut connection).await;
}

#[tokio::test]
async fn opening_a_version_thirty_seven_database_adds_expanded_run_columns() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    for table in V38_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO runs (\
         run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
         status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
         usage_cache_write, usage_output, usage_reasoning, steps_json, plan_json\
         ) VALUES ('run', 'chat', 'bot', 'acting', 'command', 'message', 'user', 0, \
         'succeeded', 1, 1, 0, 0, 0, 0, 0, 0, '[]', '[]')",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    // Simulating the pre-expansion table removes the additive index first;
    // SQLite cannot drop its indexed Subagent column while that index exists.
    sqlx::query("DROP INDEX IF EXISTS runs_subagent_history")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DROP INDEX IF EXISTS runs_history")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DROP INDEX IF EXISTS runs_subagent_thread")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DROP INDEX IF EXISTS runs_active_bot")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DROP INDEX IF EXISTS runs_active_bot_chat")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DROP INDEX IF EXISTS runs_pending_delivery")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DROP INDEX IF EXISTS runs_active_subagent")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DROP INDEX IF EXISTS runs_standing_active")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DROP INDEX IF EXISTS runs_standing_quiet")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DROP INDEX IF EXISTS runs_chat_thread_seq")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DROP INDEX IF EXISTS runs_subagent_parent")
        .execute(&mut connection)
        .await
        .unwrap();
    for column in [
        "standing_manual",
        "standing_generation",
        "standing_interval",
        "standing_command",
        "delivered",
        "result",
        "input",
        "subagent_parent",
        "subagent_title",
        "subagent",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE runs DROP COLUMN {column}"
        )))
        .execute(&mut connection)
        .await
        .unwrap();
    }
    sqlx::query("PRAGMA user_version = 37")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '37' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, 37);
    assert_search_indexes(&mut connection).await;
    let history_index: Option<String> = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master \
         WHERE type = 'index' AND name = 'runs_subagent_history'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert!(history_index.is_some());
    for index in [
        "runs_history",
        "runs_subagent_thread",
        "runs_active_bot",
        "runs_pending_delivery",
        "runs_active_subagent",
        "runs_standing_active",
        "runs_standing_quiet",
    ] {
        let definition: Option<String> =
            sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE type = 'index' AND name = ?")
                .bind(index)
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert!(definition.is_some(), "missing N-1 repair for {index}");
    }
    for column in [
        "standing_command",
        "standing_interval",
        "standing_generation",
        "standing_manual",
        "subagent",
        "subagent_title",
        "subagent_parent",
        "input",
        "result",
        "delivered",
    ] {
        let present: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM pragma_table_info('runs') WHERE name = ?")
                .bind(column)
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert_eq!(present, 1, "missing {column}");
    }
    let delivered: (String, i64, Option<String>) = sqlx::query_as(
        "SELECT type, \"notnull\", dflt_value FROM pragma_table_info('runs') \
         WHERE name = 'delivered'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(delivered, ("INTEGER".to_owned(), 1, Some("0".to_owned())));
    for (column, data_type, nullable, default) in [
        ("standing_command", "TEXT", 0, None),
        ("standing_interval", "BIGINT", 0, None),
        ("standing_generation", "BIGINT", 0, None),
        ("standing_manual", "INTEGER", 1, Some("0")),
    ] {
        let shape: (String, i64, Option<String>) = sqlx::query_as(
            "SELECT type, \"notnull\", dflt_value FROM pragma_table_info('runs') \
             WHERE name = ?",
        )
        .bind(column)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(
            shape,
            (data_type.to_owned(), nullable, default.map(str::to_owned))
        );
    }
    let row: SubagentRunFields = sqlx::query_as(
        "SELECT subagent, subagent_title, subagent_parent, input, result, delivered, \
         standing_command, standing_interval, standing_generation, standing_manual \
             FROM runs WHERE run_id = 'run'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(row, (None, None, None, None, None, 0, None, None, None, 0));
    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    let baseline_indexes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'index' AND name = 'runs_standing_baseline'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(baseline_indexes, 1);
    for table in V38_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
    }
}

#[tokio::test]
async fn upgrading_a_version_forty_two_database_adds_a_nullable_run_taint() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    // Rewind the additive column and the baseline to the previous release.
    sqlx::query("ALTER TABLE runs DROP COLUMN tainted")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO runs (\
         run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
         status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
         usage_cache_write, usage_output, usage_reasoning, steps_json, plan_json\
         ) VALUES ('run', 'chat', 'bot', 'acting', 'command', 'message', 'user', 0, \
         'succeeded', 1, 1, 0, 0, 0, 0, 0, 0, '[]', '[]')",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query("PRAGMA user_version = 42")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '42' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    let shape: (String, i64, Option<String>) = sqlx::query_as(
        "SELECT type, \"notnull\", dflt_value FROM pragma_table_info('runs') \
         WHERE name = 'tainted'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(shape, ("INTEGER".to_owned(), 0, None));
    // The Run that ended before the column existed keeps NULL, which a reader
    // treats as tainted.
    let tainted: Option<i64> = sqlx::query_scalar("SELECT tainted FROM runs WHERE run_id = 'run'")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(tainted, None);
    // A recorded end written before the field existed decodes the same way.
    let legacy: neha::record::RunFinished = serde_json::from_value(serde_json::json!({
        "run": neha::id::Id::new().to_string(),
        "status": "succeeded",
    }))
    .unwrap();
    assert_eq!(legacy.tainted, None);
}

#[tokio::test]
async fn upgrades_a_version_forty_three_database_with_the_background_processes_table() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    // Return the database to the schema 43 shape, before the background table.
    for statement in [
        "DROP TABLE computer_workspace_archives",
        "DROP INDEX background_processes_chat",
        "DROP INDEX background_processes_owner",
        "DROP TABLE background_processes",
        "PRAGMA user_version = 43",
        "UPDATE meta SET value = '43' WHERE key = 'min_reader_version'",
    ] {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    for table in V44_TABLES {
        assert!(
            !table_exists(&mut connection, table).await,
            "the schema 43 fixture still has {table}"
        );
    }
    for table in V45_TABLES {
        assert!(
            !table_exists(&mut connection, table).await,
            "the schema 43 fixture still has {table}"
        );
    }

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        43,
        "a v43 database is now N-3: it upgrades, but keeps its older reader gate"
    );
    for table in V44_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
        let unsupported: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info(?) \
             WHERE upper(type) NOT IN ('TEXT', 'BIGINT', 'INTEGER')",
        )
        .bind(table)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(unsupported, 0, "{table} has a non-portable column type");
    }
    for table in V45_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
        let unsupported: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info(?) \
             WHERE upper(type) NOT IN ('TEXT', 'BIGINT', 'INTEGER')",
        )
        .bind(table)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(unsupported, 0, "{table} has a non-portable column type");
    }
    // The runtime hydrates and updates every column by name, so the portable
    // shape is itself a contract the two dialects must keep in lockstep.
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_table_info('background_processes') ORDER BY cid",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        columns,
        [
            "computer_id",
            "session_id",
            "bot_id",
            "chat_id",
            "thread_id",
            "origin_message_id",
            "acting_user_id",
            "owner_key",
            "label",
            "command_summary",
            "cwd",
            "pty",
            "notify_on_exit",
            "watch_id",
            "watch_idle_secs",
            "watch_max_secs",
            "consecutive_auto_wakes",
            "status",
            "exit_code",
            "created_at",
            "updated_at",
            "exited_at",
            "expires_at",
        ]
    );
    // One session identifier is meaningful only on the Computer that issued
    // it, so the pair is the key instead of the session alone.
    let key: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_table_info('background_processes') \
         WHERE pk > 0 ORDER BY pk",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(key, ["computer_id", "session_id"]);
    for (index, expected) in [
        ("background_processes_owner", &["bot_id", "owner_key"][..]),
        ("background_processes_chat", &["chat_id", "thread_id"][..]),
    ] {
        let indexed: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_index_info(?) ORDER BY seqno")
                .bind(index)
                .fetch_all(&mut connection)
                .await
                .unwrap();
        assert_eq!(indexed, expected, "{index} columns");
    }
    let indexes: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master \
         WHERE type = 'index' AND tbl_name = 'background_processes' \
           AND sql IS NOT NULL ORDER BY name",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        indexes,
        ["background_processes_chat", "background_processes_owner"]
    );
    let defaults: (String, i64, Option<String>) = sqlx::query_as(
        "SELECT type, \"notnull\", dflt_value FROM pragma_table_info('background_processes') \
         WHERE name = 'consecutive_auto_wakes'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        defaults,
        ("INTEGER".to_owned(), 1, Some("0".to_owned())),
        "a fresh row starts with no automatic wakes"
    );

    sqlx::query(
        "INSERT INTO background_processes \
         (computer_id, session_id, bot_id, chat_id, origin_message_id, acting_user_id, \
          owner_key, command_summary, cwd, pty, notify_on_exit, status, created_at, updated_at) \
         VALUES ('computer', 'session', 'bot', 'chat', 'message', 'user', 'owner', \
                 'cargo test', '/tmp', 1, 1, 'running', 1, 2)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    let row: (String, i64, Option<String>, Option<i64>) = sqlx::query_as(
        "SELECT label, consecutive_auto_wakes, thread_id, watch_id \
         FROM background_processes WHERE computer_id = 'computer' AND session_id = 'session'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(row, (String::new(), 0, None, None));

    // Re-running the migration on the upgraded database changes nothing.
    migrate(&mut connection).await.unwrap();
    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM background_processes")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(rows, 1, "a repeated migration keeps background rows");
}

#[tokio::test]
async fn upgrades_a_version_forty_four_database_with_the_workspace_archive_table() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    // Return the database to the schema 44 shape, before the archive ledger.
    for statement in [
        "DROP TABLE computer_workspace_archives",
        "PRAGMA user_version = 44",
        "UPDATE meta SET value = '44' WHERE key = 'min_reader_version'",
    ] {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    for table in V45_TABLES {
        assert!(
            !table_exists(&mut connection, table).await,
            "the schema 44 fixture still has {table}"
        );
    }

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        44,
        "a v44 database is now N-3: it upgrades, but keeps its older reader gate"
    );
    for table in V45_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
        let unsupported: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info(?) \
             WHERE upper(type) NOT IN ('TEXT', 'BIGINT', 'INTEGER')",
        )
        .bind(table)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(unsupported, 0, "{table} has a non-portable column type");
    }
    // The archive ledger is one portable row per Hosted Computer; the store
    // decodes every column by name on both dialects.
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_table_info('computer_workspace_archives') ORDER BY cid",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        columns,
        [
            "computer_id",
            "state",
            "last_awake_at",
            "unassigned_since",
            "archive_generation",
            "object_key",
            "sha256",
            "bytes",
            "updated_at",
        ]
    );
    let key: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_table_info('computer_workspace_archives') \
         WHERE pk > 0 ORDER BY pk",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(key, ["computer_id"]);
    let defaults: (String, i64, Option<String>) = sqlx::query_as(
        "SELECT type, \"notnull\", dflt_value \
         FROM pragma_table_info('computer_workspace_archives') \
         WHERE name = 'archive_generation'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        defaults,
        ("INTEGER".to_owned(), 1, Some("0".to_owned())),
        "a fresh row starts at archive generation zero"
    );

    sqlx::query(
        "INSERT INTO computer_workspace_archives \
         (computer_id, state, last_awake_at, updated_at) \
         VALUES ('computer', 'active', 100, 200)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    let row: (String, i64, Option<i64>, i64) = sqlx::query_as(
        "SELECT state, last_awake_at, unassigned_since, archive_generation \
         FROM computer_workspace_archives WHERE computer_id = 'computer'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(row, ("active".to_owned(), 100, None, 0));
    let metadata: (Option<String>, Option<String>, Option<i64>, i64) = sqlx::query_as(
        "SELECT object_key, sha256, bytes, updated_at \
         FROM computer_workspace_archives WHERE computer_id = 'computer'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(metadata, (None, None, None, 200));

    // Re-running the migration on the upgraded database changes nothing.
    migrate(&mut connection).await.unwrap();
    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM computer_workspace_archives")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(rows, 1, "a repeated migration keeps archive rows");
}

#[tokio::test]
async fn upgrades_a_version_forty_five_database_to_the_current_schema() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query(
        "INSERT INTO computer_workspace_archives \
         (computer_id, state, last_awake_at, updated_at) \
         VALUES ('computer', 'archived', 100, 200)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    for statement in [
        "PRAGMA user_version = 45",
        "UPDATE meta SET value = '45' WHERE key = 'min_reader_version'",
    ] {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        45,
        "a v45 database is now N-3: it upgrades, but keeps its older reader gate"
    );
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM computer_workspace_archives")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(rows, 1, "the schema 46 upgrade keeps archive rows");
    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
}

#[tokio::test]
async fn fresh_schema_has_reasoning_and_metadata_tables_with_their_keys() {
    let mut connection = connection().await;

    migrate(&mut connection).await.unwrap();

    let reasoning_key: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_table_info('run_reasoning') WHERE pk > 0 ORDER BY pk",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(reasoning_key, ["run", "step"]);
    let metadata_key: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_table_info('run_metadata') WHERE pk > 0 ORDER BY pk",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(metadata_key, ["run"]);
    sqlx::query(
        "INSERT INTO run_reasoning \
         (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
         VALUES ('run', 1, 'thinking', 'thinking', 8, 0, 0)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO run_metadata (run, model_name, thinking_level) \
         VALUES ('run', 'model', 'high')",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    let rowid: i64 = sqlx::query_scalar("SELECT _rowid_ FROM run_reasoning")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(rowid, 1);
    migrate(&mut connection).await.unwrap();
    let text: String = sqlx::query_scalar("SELECT text FROM run_reasoning")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(text, "thinking");
}

#[tokio::test]
async fn a_version_twenty_seven_database_gains_delegated_identities() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query("PRAGMA user_version = 27")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert!(
        table_exists(&mut connection, "account_identities").await,
        "no account_identities"
    );
    let events: i64 = sqlx::query_scalar("SELECT count(*) FROM events")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(events, 0);
}

async fn connection_at_version_two() -> SqliteConnection {
    let mut connection = connection_at_version_one().await;
    for statement in VERSION_TWO_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("PRAGMA user_version = 2")
        .execute(&mut connection)
        .await
        .unwrap();

    connection
}

async fn connection_at_version_three() -> SqliteConnection {
    let mut connection = connection_at_version_two().await;
    for statement in VERSION_THREE_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("PRAGMA user_version = 3")
        .execute(&mut connection)
        .await
        .unwrap();

    connection
}

async fn connection_at_version_fifteen() -> SqliteConnection {
    let mut connection = connection_at_version_nine().await;
    sqlx::query("PRAGMA user_version = 15")
        .execute(&mut connection)
        .await
        .unwrap();

    connection
}
async fn connection_at_version_seventeen() -> SqliteConnection {
    let mut connection = connection_at_version_fifteen().await;
    for statement in VERSION_SIXTEEN_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    for statement in VERSION_SEVENTEEN_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("PRAGMA user_version = 17")
        .execute(&mut connection)
        .await
        .unwrap();

    connection
}

/// Adds an account with the name, answering whether the record allowed it.
async fn insert_named_account(
    connection: &mut SqliteConnection,
    name: &str,
) -> Result<sqlx::sqlite::SqliteQueryResult, sqlx::Error> {
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at, role) \
         VALUES (lower(hex(randomblob(16))), ?, 'hash', 0, 1, 'member')",
    )
    .bind(name)
    .execute(&mut *connection)
    .await
}

#[tokio::test]
async fn upgrades_a_version_seventeen_database_and_keeps_one_name_per_case() {
    let mut connection = connection_at_version_seventeen().await;
    insert_named_account(&mut connection, "Grace")
        .await
        .unwrap();
    insert_named_account(&mut connection, "Ada").await.unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    // A name taken in one case is taken in every ASCII case from now on.
    let twin = insert_named_account(&mut connection, "GRACE").await;
    assert!(twin.is_err(), "the index refused the case twin");
    // The comparison folds ASCII letters only, and it folds the whole
    // value: a NUL inside a name does not divide it.
    insert_named_account(&mut connection, "Éva").await.unwrap();
    insert_named_account(&mut connection, "éva").await.unwrap();
    insert_named_account(&mut connection, "Gr\u{0}axe")
        .await
        .unwrap();
    assert!(
        insert_named_account(&mut connection, "gr\u{0}axe")
            .await
            .is_err(),
        "a NUL inside a name does not divide it"
    );
    assert!(
        insert_named_account(&mut connection, "gr\u{0}AYE")
            .await
            .is_ok(),
        "the text after a NUL still counts"
    );
}

#[tokio::test]
async fn refuses_a_version_seventeen_database_whose_names_differ_only_in_case() {
    let mut connection = connection_at_version_seventeen().await;
    insert_named_account(&mut connection, "Grace")
        .await
        .unwrap();
    insert_named_account(&mut connection, "grace")
        .await
        .unwrap();

    let refused = migrate(&mut connection).await.unwrap_err();

    assert_eq!(
        refused.to_string(),
        "these accounts share a name in different ASCII cases: Grace, grace; the database is left as it was and this build will not open it",
    );
    assert!(matches!(refused, SchemaError::CaseTwins(_)), "{refused}");
    assert_eq!(
        user_version(&mut connection).await,
        17,
        "nothing was upgraded"
    );
}
async fn connection_at_version_nine() -> SqliteConnection {
    let mut connection = connection_at_version_eight().await;
    for statement in VERSION_NINE_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("PRAGMA user_version = 9")
        .execute(&mut connection)
        .await
        .unwrap();

    connection
}

async fn connection_at_version_eight() -> SqliteConnection {
    let mut connection = connection_at_version_seven().await;
    for statement in VERSION_EIGHT_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("PRAGMA user_version = 8")
        .execute(&mut connection)
        .await
        .unwrap();

    connection
}

async fn connection_at_version_seven() -> SqliteConnection {
    let mut connection = connection_at_version_six().await;
    for statement in VERSION_SEVEN_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("PRAGMA user_version = 7")
        .execute(&mut connection)
        .await
        .unwrap();

    connection
}

async fn connection_at_version_six() -> SqliteConnection {
    let mut connection = connection_at_version_five().await;
    for statement in VERSION_SIX_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("PRAGMA user_version = 6")
        .execute(&mut connection)
        .await
        .unwrap();

    connection
}

async fn connection_at_version_five() -> SqliteConnection {
    let mut connection = connection_at_version_three().await;
    for statement in VERSION_FOUR_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    for statement in VERSION_FIVE_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("PRAGMA user_version = 5")
        .execute(&mut connection)
        .await
        .unwrap();

    connection
}

async fn connection_at_version_one() -> SqliteConnection {
    let mut connection = connection().await;
    for statement in VERSION_ONE_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("PRAGMA user_version = 1")
        .execute(&mut connection)
        .await
        .unwrap();

    connection
}

#[tokio::test]
async fn creates_every_table_from_an_empty_database() {
    let mut connection = connection().await;

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    for table in TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
    }
    for table in V37_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
    }
    for table in V38_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
    }
    for table in V40_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
    }
    for table in V42_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
    }
    for table in V44_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
    }
    for table in V45_TABLES {
        assert!(table_exists(&mut connection, table).await, "no {table}");
    }
    for table in RETIRED_V39_TABLES {
        assert!(
            !table_exists(&mut connection, table).await,
            "fresh v39 schema must not create retired table {table}"
        );
    }
    assert!(table_exists(&mut connection, "messages_fts").await);
    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    // Any token row written without the column is final: that keeps a
    // version 2 database's paired Machines working after the upgrade.
    sqlx::query(
        "INSERT INTO computer_tokens (token_hash, computer_id, created_at) \
         VALUES (x'00', 'legacy', 0)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    let finalized: i64 =
        sqlx::query_scalar("SELECT finalized FROM computer_tokens WHERE computer_id = 'legacy'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(finalized, 1);
}

#[tokio::test]
async fn upgrades_a_version_two_database_and_keeps_its_tokens_final() {
    let mut connection = connection_at_version_two().await;
    sqlx::query(
        "INSERT INTO computer_tokens (token_hash, computer_id, created_at) \
         VALUES (x'00', 'computer', 0)",
    )
    .execute(&mut connection)
    .await
    .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    let finalized: i64 =
        sqlx::query_scalar("SELECT finalized FROM computer_tokens WHERE computer_id = 'computer'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(
        finalized, 1,
        "a token written before the column existed was already final"
    );
}

#[tokio::test]
async fn upgrades_a_version_three_database_and_keeps_its_pairings() {
    let mut connection = connection_at_version_three().await;
    sqlx::query(
        "INSERT INTO computer_tokens (token_hash, computer_id, created_at, finalized) \
         VALUES (x'00', 'computer', 0, 1)",
    )
    .execute(&mut connection)
    .await
    .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert!(table_exists(&mut connection, "computer_tickets").await);
    assert!(table_exists(&mut connection, "computer_codes").await);
    let owner_type: String = sqlx::query_scalar(
        "SELECT type FROM pragma_table_info('computer_tickets') WHERE name = 'owner'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(owner_type.to_uppercase(), "BLOB");
    assert!(VERSION_FOUR_STATEMENTS.len() == 1);
    let token: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM computer_tokens WHERE computer_id = 'computer' AND finalized = 1",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(token, 1, "pairing data survives the upgrade");
    let tickets: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM computer_tickets")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(tickets, 0);
}

#[tokio::test]
async fn upgrades_a_version_one_database_without_touching_its_rows() {
    let mut connection = connection_at_version_one().await;
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
         VALUES ('account', 'Ada', 'unused', 1, 0)",
    )
    .execute(&mut connection)
    .await
    .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert!(table_exists(&mut connection, "computer_codes").await);
    assert!(table_exists(&mut connection, "computer_tokens").await);
    let accounts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(accounts, 1);
    let role: String = sqlx::query_scalar("SELECT role FROM accounts")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(
        role, "owner",
        "the account without a role becomes the Owner"
    );
}

#[tokio::test]
async fn upgrades_a_version_six_database_with_roles() {
    let mut connection = connection_at_version_six().await;
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
         VALUES ('first', 'Ada', 'unused', 1, 1), \
         ('second', 'Eve', 'unused', 0, 2), \
         ('third', 'Linus', 'unused', 1, 3)",
    )
    .execute(&mut connection)
    .await
    .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert!(!table_exists(&mut connection, "invitations").await);
    assert_eq!(VERSION_NINE_STATEMENTS.len(), 3);
    let first: String = sqlx::query_scalar("SELECT role FROM accounts WHERE id = 'first'")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    let second: String = sqlx::query_scalar("SELECT role FROM accounts WHERE id = 'second'")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(first, "owner", "the first account is the Space Owner");
    assert_eq!(second, "member", "every later account starts as a Member");

    // A row that predates roles keeps its Admin flag and gains the role
    // that matches it. A stale Admin flag on a Member is healed: the role
    // is what authorizes.
    let flags: Vec<(String, i64)> =
        sqlx::query_as("SELECT role, is_admin FROM accounts ORDER BY id")
            .fetch_all(&mut connection)
            .await
            .unwrap();
    assert_eq!(
        flags,
        vec![
            ("owner".to_owned(), 1),
            ("member".to_owned(), 0),
            ("member".to_owned(), 0),
        ]
    );
}

#[tokio::test]
async fn upgrades_a_version_seven_database_with_roles() {
    let mut connection = connection_at_version_seven().await;
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
         VALUES ('first', 'Ada', 'unused', 1, 1), \
         ('second', 'Eve', 'unused', 0, 2)",
    )
    .execute(&mut connection)
    .await
    .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert!(!table_exists(&mut connection, "invitations").await);
    let roles: Vec<(String, i64)> =
        sqlx::query_as("SELECT role, is_admin FROM accounts ORDER BY id")
            .fetch_all(&mut connection)
            .await
            .unwrap();
    assert_eq!(
        roles,
        vec![("owner".to_owned(), 1), ("member".to_owned(), 0)],
        "a pairing home upgrades to the roles the record will hold"
    );
}

#[tokio::test]
async fn refuses_a_database_from_a_newer_build() {
    let mut connection = connection().await;
    let newer = SCHEMA_VERSION + 1;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "PRAGMA user_version = {newer}"
    )))
    .execute(&mut connection)
    .await
    .unwrap();

    let error = migrate(&mut connection).await;

    assert!(matches!(
        error,
        Err(SchemaError::TooNew { found, supported })
            if found == newer && supported == SCHEMA_VERSION
    ));
}

#[tokio::test]
async fn upgrades_a_version_four_database_with_the_continuation_cache() {
    let mut connection = connection_at_version_three().await;
    for statement in VERSION_FOUR_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("PRAGMA user_version = 4")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert!(table_exists(&mut connection, "run_continuations").await);
    assert!(VERSION_FIVE_STATEMENTS.len() == 1);
}

#[tokio::test]
async fn upgrades_a_version_six_database_with_pairing_bookkeeping() {
    let mut connection = connection_at_version_six().await;
    sqlx::query(
        "INSERT INTO computer_codes (\
         device_id, code_hash, poll_hash, token_hash, machine, workspace, \
         owner, computer, created_at, expires_at, tries) \
         VALUES ('device', x'01', x'02', x'03', 'laptop', '/ws', NULL, NULL, 0, 1000, 0)",
    )
    .execute(&mut connection)
    .await
    .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    let source: String =
        sqlx::query_scalar("SELECT source FROM computer_codes WHERE device_id = 'device'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(source, "", "an old waiting row never recorded a source");
    // Two waiting rows cannot share one code hash, so a collision cannot
    // make one code approve two machines.
    let duplicate = sqlx::query(
        "INSERT INTO computer_codes (\
         device_id, code_hash, poll_hash, token_hash, machine, workspace, \
         owner, computer, created_at, expires_at, tries, source) \
         VALUES ('other', x'01', x'04', x'05', 'desktop', '/ws', NULL, NULL, 0, 1000, 0, '')",
    )
    .execute(&mut connection)
    .await;
    assert!(duplicate.is_err(), "a waiting code hash must be unique");
    assert!(!VERSION_SEVEN_STATEMENTS.is_empty());
}

#[tokio::test]
async fn upgrades_a_version_nine_database_and_drops_legacy_tokens_and_sessions() {
    let mut connection = connection_at_version_nine().await;
    sqlx::query(
        "CREATE TABLE tokens (token_hash BLOB PRIMARY KEY, account_id TEXT NOT NULL, created_at INTEGER NOT NULL)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE sessions (\
            id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
            account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
            created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
         VALUES ('first', 'Ada', 'unused', 1, 1)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tokens (token_hash, account_id, created_at) VALUES (x'0102', 'first', 7)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (id, token_hash, account_id, kind, name, created_at, last_seen) \
         VALUES ('session-1', x'0304', 'first', 'browser', '', 7, 7)",
    )
    .execute(&mut connection)
    .await
    .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert!(!table_exists(&mut connection, "tokens").await);
    assert!(!table_exists(&mut connection, "sessions").await);
    let account: String =
        sqlx::query_scalar("SELECT display_name FROM accounts WHERE id = 'first'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(
        account, "Ada",
        "live accounts survive schema 39 contraction"
    );
}

#[tokio::test]
async fn upgrades_a_version_thirty_eight_database_and_drops_retired_identity_tables() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();

    // Seed live data across Space tables that must survive the v38 -> v39 contraction.
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at, role) \
         VALUES ('acc-1', 'Ada', 'hash', 1, 10, 'owner')",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO account_identities (account_id, issuer, subject, created_at) \
         VALUES ('acc-1', 'neha-host', 'sub-1', 10)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO events \
         (seq, kind, class, version, at, author, acting, command, data) \
         VALUES (1, 'neha.user.joined', 'authority', 1, 10, '{}', NULL, NULL, '{}')",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO computer_tokens (token_hash, computer_id, created_at, finalized) \
         VALUES (x'aabb', 'comp-1', 10, 1)",
    )
    .execute(&mut connection)
    .await
    .unwrap();

    // Re-create all 7 retired v38 tables, their indexes, and rows.
    for statement in [
        "CREATE TABLE tokens (token_hash BLOB PRIMARY KEY, account_id TEXT NOT NULL, created_at INTEGER NOT NULL)",
        "INSERT INTO tokens (token_hash, account_id, created_at) VALUES (x'01', 'acc-1', 10)",
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL, passkey_id BLOB)",
        "CREATE INDEX sessions_account ON sessions(account_id)",
        "INSERT INTO sessions (id, token_hash, account_id, kind, name, created_at, last_seen, passkey_id) VALUES ('s-1', x'02', 'acc-1', 'browser', 'Chrome', 10, 10, NULL)",
        "CREATE TABLE device_logins (device_id TEXT PRIMARY KEY, code_hash BLOB NOT NULL, poll_hash BLOB NOT NULL, token_hash BLOB NOT NULL, client TEXT NOT NULL, source TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, tries INTEGER NOT NULL, owner TEXT, command TEXT, denied_at INTEGER)",
        "CREATE UNIQUE INDEX device_logins_unclaimed_code ON device_logins(code_hash) WHERE owner IS NULL AND denied_at IS NULL",
        "CREATE UNIQUE INDEX device_logins_command ON device_logins(command) WHERE command IS NOT NULL",
        "INSERT INTO device_logins (device_id, code_hash, poll_hash, token_hash, client, source, created_at, expires_at, tries) VALUES ('d-1', x'03', x'04', x'05', 'cli', '', 10, 20, 0)",
        "CREATE TABLE invitations (id TEXT PRIMARY KEY, secret_hash BLOB NOT NULL UNIQUE, created_by TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, claimed_by TEXT, label TEXT NOT NULL DEFAULT '')",
        "CREATE INDEX invitations_expires_at ON invitations(expires_at)",
        "INSERT INTO invitations (id, secret_hash, created_by, created_at, expires_at, label) VALUES ('inv-1', x'06', 'acc-1', 10, 20, 'friend')",
        "CREATE TABLE invitation_notices (command_id TEXT PRIMARY KEY, event_command TEXT NOT NULL, author TEXT NOT NULL, created_at INTEGER NOT NULL)",
        "INSERT INTO invitation_notices (command_id, event_command, author, created_at) VALUES ('cmd-1', 'evt-1', 'acc-1', 10)",
        "CREATE TABLE authenticators (account_id TEXT PRIMARY KEY, sealed BLOB NOT NULL, confirmed INTEGER NOT NULL, last_step INTEGER NOT NULL DEFAULT -1, created_at INTEGER NOT NULL)",
        "INSERT INTO authenticators (account_id, sealed, confirmed, last_step, created_at) VALUES ('acc-1', x'07', 1, 5, 10)",
        "CREATE TABLE passkeys (credential_id BLOB PRIMARY KEY, account_id TEXT NOT NULL, passkey TEXT NOT NULL, created_at INTEGER NOT NULL, name TEXT)",
        "CREATE INDEX passkeys_account ON passkeys(account_id)",
        "INSERT INTO passkeys (credential_id, account_id, passkey, created_at, name) VALUES (x'08', 'acc-1', '{}', 10, 'Key')",
        "PRAGMA user_version = 38",
        "UPDATE meta SET value = '38' WHERE key = 'min_reader_version'",
    ] {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        38,
        "a v38 database is now N-3: it upgrades, but keeps its older reader gate"
    );
    for table in RETIRED_V39_TABLES {
        assert!(
            !table_exists(&mut connection, table).await,
            "v38 -> v39 migration left retired table {table}"
        );
    }
    for index in [
        "sessions_account",
        "device_logins_unclaimed_code",
        "device_logins_command",
        "invitations_expires_at",
        "passkeys_account",
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?",
        )
        .bind(index)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(count, 0, "v38 -> v39 migration left retired index {index}");
    }
    let account: String =
        sqlx::query_scalar("SELECT display_name FROM accounts WHERE id = 'acc-1'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(account, "Ada");
    let subject: String =
        sqlx::query_scalar("SELECT subject FROM account_identities WHERE account_id = 'acc-1'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(subject, "sub-1");
    let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE seq = 1")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(events, 1);
    let computer: String =
        sqlx::query_scalar("SELECT computer_id FROM computer_tokens WHERE token_hash = x'aabb'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(computer, "comp-1");

    // Re-running migration on the upgraded database is idempotent.
    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        38,
        "an N-3 upgrade keeps its older reader gate on every later open"
    );
}

#[tokio::test]
async fn upgrades_a_version_fifteen_database_with_writable_vault_values() {
    let mut connection = connection_at_version_fifteen().await;
    assert!(!table_exists(&mut connection, "vault_values").await);

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert!(table_exists(&mut connection, "vault_values").await);
    sqlx::query(
        "INSERT INTO vault_values (entry, owner, sealed, ciphertext) \
         VALUES ('entry', 'owner', 'sealed', x'0001')",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    let (owner, sealed, ciphertext): (String, String, Vec<u8>) =
        sqlx::query_as("SELECT owner, sealed, ciphertext FROM vault_values WHERE entry = 'entry'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(owner, "owner");
    assert_eq!(sealed, "sealed");
    assert_eq!(ciphertext, vec![0, 1]);
}

#[tokio::test]
async fn a_new_database_records_the_current_min_reader_version() {
    let mut connection = connection().await;

    migrate(&mut connection).await.unwrap();

    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
}

#[tokio::test]
async fn an_old_database_without_the_key_falls_back_to_user_version() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query("DELETE FROM meta WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 32")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
}

#[tokio::test]
async fn an_existing_min_reader_version_survives_migration() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query("UPDATE meta SET value = '32' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 32")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, 32);
}

async fn connection_with_versions(user_version: i64, min_reader_version: i64) -> SqliteConnection {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "PRAGMA user_version = {user_version}"
    )))
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query("UPDATE meta SET value = ? WHERE key = 'min_reader_version'")
        .bind(min_reader_version.to_string())
        .execute(&mut connection)
        .await
        .unwrap();
    connection
}

#[tokio::test]
async fn current_schema_and_reader_versions_allow_a_start() {
    let mut connection = connection_with_versions(SCHEMA_VERSION, SCHEMA_VERSION).await;

    migrate(&mut connection).await.unwrap();
}

#[tokio::test]
async fn a_newer_min_reader_version_refuses_a_current_schema() {
    let mut connection = connection_with_versions(SCHEMA_VERSION, SCHEMA_VERSION + 1).await;

    let refused = migrate(&mut connection).await.unwrap_err();

    assert!(matches!(
        refused,
        SchemaError::ReaderTooNew {
            found,
            supported,
        } if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION
    ));
}

#[tokio::test]
async fn a_newer_schema_refuses_even_an_older_reader_version() {
    let mut connection = connection_with_versions(SCHEMA_VERSION + 1, SCHEMA_VERSION - 1).await;

    let refused = migrate(&mut connection).await.unwrap_err();

    assert!(matches!(
        refused,
        SchemaError::TooNew {
            found,
            supported,
        } if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION
    ));
}

#[tokio::test]
async fn a_newer_schema_is_refused_before_the_reader_policy() {
    let mut connection = connection_with_versions(SCHEMA_VERSION + 1, SCHEMA_VERSION + 1).await;

    let refused = migrate(&mut connection).await.unwrap_err();

    assert!(matches!(
        refused,
        SchemaError::TooNew {
            found,
            supported,
        } if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION
    ));
}
#[tokio::test]
async fn an_existing_projection_gains_the_automation_column() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query("ALTER TABLE messages DROP COLUMN automation_json")
        .execute(&mut connection)
        .await
        .unwrap();
    assert!(
        !message_columns(&mut connection)
            .await
            .iter()
            .any(|column| column == "automation_json"),
        "the fixture must start without the additive column"
    );

    migrate(&mut connection).await.unwrap();

    assert!(
        message_columns(&mut connection)
            .await
            .iter()
            .any(|column| column == "automation_json"),
        "opening an older projection adds the Automation attribution column"
    );
}

#[test]
fn schema_build_labels_parse_only_positive_schema_suffixes() {
    for (label, expected) in [
        ("2026.12.1-schema46", Some(46)),
        ("0.1.0-rc.1-schema47", Some(47)),
    ] {
        assert_eq!(parse_schema_build_label(label), expected, "{label}");
    }
    for label in [
        "",
        "-schema46",
        "2026.12.1-schema",
        "2026.12.1-schema0",
        "x-schema-1",
        "x-schema9223372036854775808",
        "garbage",
        "x-schema46x",
    ] {
        assert_eq!(parse_schema_build_label(label), None, "{label}");
    }
}

#[test]
fn the_current_build_label_parses_within_the_supported_schema_range() {
    let label = schema_build_label();
    let parsed = parse_schema_build_label(&label).expect("the build label carries its schema");
    assert_eq!(parsed, build_schema_version(), "{label}");
    assert!(
        (1..=SCHEMA_VERSION).contains(&parsed),
        "{label} parsed to {parsed}, outside 1..={SCHEMA_VERSION}"
    );
}

#[tokio::test]
async fn upgrades_a_version_forty_seven_database_with_commands_created_at() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query("DROP INDEX IF EXISTS commands_created_at")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE commands DROP COLUMN created_at")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 47")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '47' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();

    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        47,
        "a v47 database is now N-3: it upgrades, but keeps its older reader gate"
    );
    let cols: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('commands')")
        .fetch_all(&mut connection)
        .await
        .unwrap();
    assert!(cols.iter().any(|c| c == "created_at"), "{cols:?}");
    let idx: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'commands_created_at'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(idx, 1);
}

#[tokio::test]
async fn upgrades_a_version_forty_eight_database_to_schema_forty_nine() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    // Roll the fresh database back to a schema 48 shape: drop v49 columns and
    // index, recreate retired `proj_runs_standing_seq`, and seed historical Bot
    // and User Messages before running the upgrade.
    sqlx::query("DROP INDEX IF EXISTS standing_firings_admitted")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DROP INDEX IF EXISTS messages_bot_chat")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE run_actions DROP COLUMN screenshot_generation")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE messages DROP COLUMN bot_id")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS proj_runs_standing_seq \
         ON runs(standing_work_id, seq DESC)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO messages \
         (message_id, chat_id, author, text, text_folded, at, seq, runs_json, \
          mentions_json, all_bots, compacted) \
         VALUES ('m-bot', 'chat-1', '{\"kind\":\"bot\",\"id\":\"bot-1\"}', 'hi', 'hi', 1, 1, '[]', '[]', 0, 0), \
                ('m-user', 'chat-1', '{\"kind\":\"user\",\"id\":\"user-1\"}', 'yo', 'yo', 2, 2, '[]', '[]', 0, 0), \
                ('m-bad', 'chat-1', '{not-json', 'bad', 'bad', 3, 3, '[]', '[]', 0, 0)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query("PRAGMA user_version = 48")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '48' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        if 48 >= SCHEMA_VERSION - 2 {
            SCHEMA_VERSION
        } else {
            48
        }
    );
    let action_cols: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('run_actions')")
            .fetch_all(&mut connection)
            .await
            .unwrap();
    assert!(
        action_cols.iter().any(|c| c == "screenshot_generation"),
        "{action_cols:?}"
    );
    let bot_ids: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT message_id, bot_id FROM messages ORDER BY seq")
            .fetch_all(&mut connection)
            .await
            .unwrap();
    assert_eq!(
        bot_ids,
        vec![
            ("m-bot".to_owned(), Some("bot-1".to_owned())),
            ("m-user".to_owned(), None),
            ("m-bad".to_owned(), None),
        ]
    );
    let admitted_idx: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'standing_firings_admitted'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(admitted_idx, 1);
    let retired_idx: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'proj_runs_standing_seq'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        retired_idx, 0,
        "retired proj_runs_standing_seq must be dropped"
    );

    // Repeated migrate is idempotent.
    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
}

#[tokio::test]
async fn upgrades_a_version_forty_nine_database_to_schema_fifty_and_backfills_v50_tables() {
    use neha::id::Id;
    use neha::memory::{MemoryKind, MemoryScope, MemorySourceKind};
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use neha::vault::VaultKind;
    use neha_record::entities::dto::{EntityPayload, MemoryDto, VaultRequestDto, VaultUseDto};

    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();

    // Roll back to a schema 49 shape: drop v50 tables and the 3 new tasks
    // indexes, then seed retired `memory`, `vault_request`, and `vault_use`
    // rows in `space_entities`.
    for index in ["tasks_group_thread", "tasks_bound", "tasks_assignee"] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX IF EXISTS {index}")))
            .execute(&mut connection)
            .await
            .unwrap();
    }
    for table in crate::schema::V50_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query(
        "CREATE TABLE space_entities (\
             kind TEXT NOT NULL, entity_id TEXT NOT NULL, dto_version INTEGER NOT NULL, \
             data_json TEXT NOT NULL, updated_seq BIGINT NOT NULL, \
             PRIMARY KEY (kind, entity_id))",
    )
    .execute(&mut connection)
    .await
    .unwrap();

    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let memory_id = Id::new();
    let request_id = Id::new();
    let entry_id = Id::new();

    let memory_view = neha_record::state::MemoryView {
        memory: memory_id,
        bot,
        kind: MemoryKind::Note,
        scope: MemoryScope::Owner,
        scope_id: None,
        author: bot,
        author_bot: true,
        acting: owner,
        source: run,
        source_kind: MemorySourceKind::Run,
        text: "remembered in v49".to_owned(),
        at: Timestamp::from_microseconds(1_000_000).unwrap(),
        seq: Seq::from_i64(5).unwrap(),
        superseded: false,
        superseded_by: None,
    };
    let memory_json =
        serde_json::to_string(&EntityPayload::Memory(MemoryDto::from(&memory_view))).unwrap();
    let vault_request_view = neha_record::state::VaultRequestView {
        request: request_id,
        run,
        chat,
        bot,
        acting: owner,
        step: 1,
        index: 0,
        call: "call-1".to_owned(),
        kind: VaultKind::Secret,
        name: "api-key".to_owned(),
        label: "API Key".to_owned(),
        purpose: "Deploy".to_owned(),
        replace: None,
        template: None,
        schema: None,
        defaults: None,
        ephemeral_only: false,
        granted_entry: None,
        granted_persistent: false,
        saved: false,
        declined: false,
        expired: false,
        answered: false,
        expires_at: Some(Timestamp::from_microseconds(2_000_000).unwrap()),
        seq: Seq::from_i64(6).unwrap(),
    };
    let vault_request_json = serde_json::to_string(&EntityPayload::VaultRequest(
        VaultRequestDto::from(&vault_request_view),
    ))
    .unwrap();
    let vault_use_json = serde_json::to_string(&EntityPayload::VaultUse(VaultUseDto {
        entry: entry_id,
        computer,
    }))
    .unwrap();

    for (kind, entity_id, data_json, seq) in [
        ("memory", memory_id.to_string(), memory_json, 5_i64),
        (
            "vault_request",
            request_id.to_string(),
            vault_request_json,
            6_i64,
        ),
        (
            "vault_use",
            format!("{entry_id}:{computer}"),
            vault_use_json,
            7_i64,
        ),
    ] {
        sqlx::query(
            "INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
             VALUES (?, ?, 1, ?, ?)",
        )
        .bind(kind)
        .bind(entity_id)
        .bind(data_json)
        .bind(seq)
        .execute(&mut connection)
        .await
        .unwrap();
    }
    sqlx::query("PRAGMA user_version = 49")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '49' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        49,
        "a v49 database is now N-3: it upgrades, but keeps its older reader gate"
    );

    // Retired entity rows are migrated and `space_entities` is dropped at v53.
    assert!(
        !table_exists(&mut connection, "space_entities").await,
        "schema 53 must drop space_entities after backfilling v50 tables"
    );

    let mem_text: String = sqlx::query_scalar("SELECT text FROM memories WHERE memory_id = ?")
        .bind(memory_id.to_string())
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(mem_text, "remembered in v49");
    let req_name: String =
        sqlx::query_scalar("SELECT name FROM vault_requests WHERE request_id = ?")
            .bind(request_id.to_string())
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(req_name, "api-key");
    let use_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM vault_uses WHERE entry_id = ? AND computer_id = ?",
    )
    .bind(entry_id.to_string())
    .bind(computer.to_string())
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(use_count, 1);

    // Verify all 3 new `tasks` indexes and v50 table indexes are used by
    // SQLite's query planner.
    for (label, query, expected_index) in [
        (
            "tasks_group_thread",
            "EXPLAIN QUERY PLAN SELECT task_id FROM tasks INDEXED BY tasks_group_thread \
             WHERE group_id = 'g' AND thread_id = 't'",
            "tasks_group_thread",
        ),
        (
            "tasks_bound",
            "EXPLAIN QUERY PLAN SELECT task_id FROM tasks INDEXED BY tasks_bound \
             WHERE state IN ('claimed', 'blocked') AND claimed_by_id = 'b'",
            "tasks_bound",
        ),
        (
            "tasks_assignee",
            "EXPLAIN QUERY PLAN SELECT task_id FROM tasks INDEXED BY tasks_assignee \
             WHERE assignee_id = 'b'",
            "tasks_assignee",
        ),
        (
            "memories_bot_active_seq",
            "EXPLAIN QUERY PLAN SELECT memory_id FROM memories INDEXED BY memories_bot_active_seq \
             WHERE bot_id = 'b' AND superseded = 0 ORDER BY seq ASC",
            "memories_bot_active_seq",
        ),
        (
            "vault_requests_pending",
            "EXPLAIN QUERY PLAN SELECT request_id FROM vault_requests INDEXED BY vault_requests_pending \
             WHERE saved = 0 AND declined = 0 AND expired = 0 AND answered = 0 AND granted_entry_id IS NULL \
             ORDER BY seq ASC",
            "vault_requests_pending",
        ),
        (
            "vault_uses_computer",
            "EXPLAIN QUERY PLAN SELECT entry_id FROM vault_uses INDEXED BY vault_uses_computer \
             WHERE computer_id = 'c'",
            "vault_uses_computer",
        ),
    ] {
        let rows: Vec<(i64, i64, i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .fetch_all(&mut connection)
            .await
            .unwrap();
        let combined = rows
            .into_iter()
            .map(|(_, _, _, detail)| detail)
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(
            combined.contains(expected_index),
            "{label} plan must use {expected_index}: {combined}"
        );
    }

    // Repeated migrate is idempotent.
    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
}

#[tokio::test]
async fn upgrades_a_version_fifty_database_to_schema_fifty_one_and_backfills_v51_tables() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();

    // Roll back to a schema 50 state: drop all 9 v51 tables, recreate
    // `proj_message_cursors`, and populate all 7 Batch 1 kinds in `space_entities`
    // alongside an unrelated `user` row that must be preserved.
    for table in [
        "board_grants",
        "group_members",
        "boards",
        "groups",
        "chats",
        "computer_grants",
        "computers",
        "bots",
        "standing_works",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query(
        "CREATE TABLE proj_message_cursors (\
             chat_id TEXT NOT NULL, message_id TEXT NOT NULL, seq BIGINT NOT NULL, \
             at BIGINT NOT NULL, thread_id TEXT, bot_id TEXT, author TEXT NOT NULL, \
             reply_to_id TEXT, handoff_json TEXT, text TEXT NOT NULL, \
             file_id TEXT, card_json TEXT, PRIMARY KEY (chat_id, message_id, seq))",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE space_entities (\
             kind TEXT NOT NULL, entity_id TEXT NOT NULL, dto_version INTEGER NOT NULL, \
             data_json TEXT NOT NULL, updated_seq BIGINT NOT NULL, \
             PRIMARY KEY (kind, entity_id))",
    )
    .execute(&mut connection)
    .await
    .unwrap();

    let (owner, member, bot, computer, chat, group, board, work) = (
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
    );
    let rows: Vec<(&str, String, serde_json::Value)> = vec![
        (
            "user",
            owner.to_string(),
            serde_json::json!({
                "entity": "user",
                "id": owner,
                "display_name": "Ada",
                "role": "owner",
                "authenticator": false,
            }),
        ),
        (
            "bot",
            bot.to_string(),
            serde_json::json!({
                "entity": "bot",
                "id": bot,
                "owner": owner,
                "access": {"kind": "everyone"},
                "manage_bots": true,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
                "created": neha::time::Timestamp::from_microseconds(1_000_000).unwrap(),
                "full_access": false,
                "grants": ["/work"],
                "read_grants": ["/docs"],
                "computer_access": {},
                "skills": [],
                "mcps": [],
                "response_mode": "mentions",
            }),
        ),
        (
            "computer",
            computer.to_string(),
            serde_json::json!({
                "entity": "computer",
                "id": computer,
                "owner": owner,
                "kind": "local",
                "workspace": "/home/ada/Neha",
                "name": "Laptop",
                "sharing": "shared",
                "space": false,
                "execution_policy": "ask_every",
            }),
        ),
        (
            "computer_grant",
            serde_json::json!([computer, bot]).to_string(),
            serde_json::json!({
                "entity": "computer_grant",
                "computer": computer,
                "bot": bot,
            }),
        ),
        (
            "chat",
            chat.to_string(),
            serde_json::json!({
                "entity": "chat",
                "id": chat,
                "owner": owner,
                "bot": bot,
                "status": "idle",
                "failed": true,
            }),
        ),
        (
            "group",
            group.to_string(),
            serde_json::json!({
                "entity": "group",
                "id": group,
                "owner": owner,
                "name": "Core",
                "created": neha::time::Timestamp::from_microseconds(2_000_000).unwrap(),
                "members": [
                    {"member": {"kind": "user", "id": owner}, "role": "manage"},
                    {"member": {"kind": "bot", "id": bot}, "role": "post", "added_by": owner},
                ],
                "everyone": "read",
                "status": "idle",
                "active_runs": [],
                "deleted_bots": [],
                "failed": true,
            }),
        ),
        (
            "board",
            board.to_string(),
            serde_json::json!({
                "entity": "board",
                "board": board,
                "owner": owner,
                "name": "Launch",
                "claimants": [bot],
                "tags": ["p0"],
                "created": neha::time::Timestamp::from_microseconds(3_000_000).unwrap(),
                "standalone": true,
                "members": [
                    {"member": {"kind": "user", "id": owner}, "role": "manage"},
                    {"member": {"kind": "user", "id": member}, "role": "post", "added_by": owner},
                ],
                "everyone": null,
                "archived": false,
                "deleted_bots": [],
                "failed": true,
            }),
        ),
        (
            "standing_work",
            work.to_string(),
            serde_json::json!({
                "entity": "standing_work",
                "work": work,
                "bot": bot,
                "conversation": chat,
                "creator": owner,
                "name": "Hourly check",
                "trigger": {"kind": "schedule", "every_seconds": 3600},
                "prompt": "Check status",
                "time_zone": "UTC",
                "paused": false,
                "done": false,
                "next_due": neha::time::Timestamp::from_microseconds(4_000_000).unwrap(),
                "failures": 2,
                "seq": neha::seq::Seq::from_i64(9).unwrap(),
                "trigger_generation": 3,
            }),
        ),
    ];
    for (index, (kind, entity_id, data)) in rows.iter().enumerate() {
        sqlx::query(
            "INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
             VALUES (?, ?, 1, ?, ?)",
        )
        .bind(*kind)
        .bind(entity_id)
        .bind(data.to_string())
        .bind((index + 1) as i64)
        .execute(&mut connection)
        .await
        .unwrap();
    }
    sqlx::query("PRAGMA user_version = 50")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '50' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        50,
        "a v50 database is now N-3: it upgrades, but keeps its older reader gate"
    );
    assert!(!table_exists(&mut connection, "proj_message_cursors").await);
    assert!(
        !table_exists(&mut connection, "space_entities").await,
        "schema 53 must drop space_entities after backfilling v51/v52 tables"
    );
    for table in super::V51_TABLES {
        assert!(
            table_exists(&mut connection, table).await,
            "missing {table}"
        );
    }
    let user_name: String =
        sqlx::query_scalar("SELECT display_name FROM space_users WHERE user_id = ?")
            .bind(owner.to_string())
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(user_name, "Ada");

    let bot_name: String = sqlx::query_scalar("SELECT name FROM bots WHERE bot_id = ?")
        .bind(bot.to_string())
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(bot_name, "Scout");
    let chat_failed: i64 = sqlx::query_scalar("SELECT failed FROM chats WHERE chat_id = ?")
        .bind(chat.to_string())
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(chat_failed, 1);
    let board_failed: i64 = sqlx::query_scalar("SELECT failed FROM boards WHERE board_id = ?")
        .bind(board.to_string())
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(board_failed, 1);
    let group_members: Vec<(String, String, Option<String>, i64)> = sqlx::query_as(
        "SELECT member_kind, member_id, added_by, ordinal FROM group_members \
         WHERE group_id = ? ORDER BY ordinal ASC",
    )
    .bind(group.to_string())
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        group_members,
        vec![
            ("user".to_owned(), owner.to_string(), None, 0),
            (
                "bot".to_owned(),
                bot.to_string(),
                Some(owner.to_string()),
                1
            ),
        ]
    );
    let board_grants: Vec<(String, String, Option<String>, i64)> = sqlx::query_as(
        "SELECT principal_kind, principal_id, added_by, ordinal FROM board_grants \
         WHERE board_id = ? ORDER BY ordinal ASC",
    )
    .bind(board.to_string())
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        board_grants,
        vec![
            ("user".to_owned(), owner.to_string(), None, 0),
            (
                "user".to_owned(),
                member.to_string(),
                Some(owner.to_string()),
                1
            ),
        ]
    );
    let work_next_due: Option<i64> =
        sqlx::query_scalar("SELECT next_due FROM standing_works WHERE work_id = ?")
            .bind(work.to_string())
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(work_next_due, Some(4_000_000));

    // Repeated migrate is idempotent and preserves every canonical row.
    migrate(&mut connection).await.unwrap();
    let bot_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bots")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(bot_count, 1);
}

#[tokio::test]
async fn upgrades_a_version_fifty_one_database_to_schema_fifty_two_and_backfills_v52_tables() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();

    // Roll back to a schema 51 state: drop all 18 v52 tables, recreate
    // `questions` without the 3 new columns, and populate representative
    // rows across all 31 Batch 2 kinds in `space_entities`.
    for table in super::V52_TABLES.iter().rev() {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("DROP TABLE questions")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE questions (\
             question_id TEXT NOT NULL, message_id TEXT, run_id TEXT NOT NULL, \
             chat_id TEXT NOT NULL, bot_id TEXT NOT NULL, acting_id TEXT NOT NULL, \
             step INTEGER NOT NULL, call TEXT NOT NULL, input_json TEXT NOT NULL, \
             decision_json TEXT, answer_id TEXT, expired INTEGER NOT NULL, \
             closed INTEGER NOT NULL, expires_at BIGINT, seq BIGINT NOT NULL, \
             PRIMARY KEY (question_id))",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE space_entities (\
             kind TEXT NOT NULL, entity_id TEXT NOT NULL, dto_version INTEGER NOT NULL, \
             data_json TEXT NOT NULL, updated_seq BIGINT NOT NULL, \
             PRIMARY KEY (kind, entity_id))",
    )
    .execute(&mut connection)
    .await
    .unwrap();

    let (
        owner,
        bot,
        computer,
        chat,
        provider,
        model,
        rule,
        skill,
        mcp,
        plugin,
        vault,
        run,
        question,
    ) = (
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
    );
    let rows: Vec<(&str, String, serde_json::Value, i64)> = vec![
        (
            "space_settings",
            "singleton".to_owned(),
            serde_json::json!({
                "entity": "space_settings",
                "standing_work_paused": true,
                "user_order": [owner],
                "computer_order": [computer],
                "group_order": [],
            }),
            5,
        ),
        (
            "user",
            owner.to_string(),
            serde_json::json!({
                "entity": "user",
                "id": owner,
                "display_name": "Ada",
                "role": "owner",
                "authenticator": true,
            }),
            4,
        ),
        (
            "provider",
            provider.to_string(),
            serde_json::json!({
                "entity": "provider",
                "id": provider,
                "protocol": "openai",
                "base_url": "https://api.example.com/v1",
                "scope": "space",
                "name": "Example",
            }),
            6,
        ),
        (
            "model",
            model.to_string(),
            serde_json::json!({
                "entity": "model",
                "id": model,
                "provider": provider,
                "name": "gpt-test",
                "context_limit": 128000,
                "max_output": 4096,
                "reads_images": true,
                "thinks": false,
                "tools": true,
                "thinking_levels": [],
                "scope": "space",
                "is_default": true,
            }),
            7,
        ),
        (
            "rule",
            rule.to_string(),
            serde_json::json!({
                "entity": "rule",
                "rule": rule,
                "bot": bot,
                "user": owner,
                "effect": "allow",
                "tool": "shell",
                "command_prefix": "ls",
                "screen": false,
                "seq": neha::seq::Seq::from_i64(8).unwrap(),
                "ordinal": 0,
            }),
            8,
        ),
        (
            "skill",
            skill.to_string(),
            serde_json::json!({
                "entity": "skill",
                "id": skill,
                "library": "space",
                "name": "deploy",
                "description": "Deploy helper",
                "body": "Run checks",
                "scripts": [],
                "references": [],
                "assets": [],
                "by": owner,
                "seq": neha::seq::Seq::from_i64(9).unwrap(),
                "ordinal": 0,
            }),
            9,
        ),
        (
            "mcp_server",
            mcp.to_string(),
            serde_json::json!({
                "entity": "mcp_server",
                "server": mcp,
                "name": "files",
                "url": "https://mcp.example.com",
                "args": [],
                "env": {},
                "data_cwd": false,
                "scope": "space",
                "by": owner,
                "headers": {},
                "auth_required": false,
                "seq": neha::seq::Seq::from_i64(10).unwrap(),
                "ordinal": 0,
            }),
            10,
        ),
        (
            "plugin",
            plugin.to_string(),
            serde_json::json!({
                "entity": "plugin",
                "plugin": plugin,
                "name": "ops",
                "digest": "sha256:abc",
                "source": "https://git.example.com/ops",
                "enabled": true,
                "servers": [],
                "skills": [],
                "skipped": [],
                "seq": neha::seq::Seq::from_i64(11).unwrap(),
                "ordinal": 0,
            }),
            11,
        ),
        (
            "vault_entry",
            vault.to_string(),
            serde_json::json!({
                "entity": "vault_entry",
                "entry": vault,
                "owner": owner,
                "kind": "secret",
                "name": "token",
                "label": "API token",
                "hint": "secret",
                "bots": "all",
                "seq": neha::seq::Seq::from_i64(12).unwrap(),
                "ordinal": 0,
            }),
            12,
        ),
        (
            "vault_last_use",
            vault.to_string(),
            serde_json::json!({
                "entity": "vault_last_use",
                "entry": vault,
                "at": neha::time::Timestamp::from_microseconds(9_000_000).unwrap(),
                "bot": bot,
            }),
            13,
        ),
        (
            "in_flight_mode",
            owner.to_string(),
            serde_json::json!({"entity": "in_flight_mode", "user": owner, "mode": "queue"}),
            14,
        ),
        (
            "user_approval_mode",
            owner.to_string(),
            serde_json::json!({"entity": "user_approval_mode", "user": owner, "mode": "standard"}),
            14,
        ),
        (
            "primary_bot",
            owner.to_string(),
            serde_json::json!({"entity": "primary_bot", "user": owner, "bot": bot}),
            14,
        ),
        (
            "primary_bot_initialized",
            owner.to_string(),
            serde_json::json!({"entity": "primary_bot_initialized", "user": owner}),
            14,
        ),
        (
            "notification_mute",
            serde_json::json!([owner, {"kind": "space"}]).to_string(),
            serde_json::json!({
                "entity": "notification_mute",
                "user": owner,
                "scope": {"kind": "space"},
                "muted": true,
            }),
            15,
        ),
        (
            "notification_mute",
            serde_json::json!([owner, {"kind": "bot", "bot": bot}]).to_string(),
            serde_json::json!({
                "entity": "notification_mute",
                "user": owner,
                "scope": {"kind": "bot", "bot": bot},
                "muted": false,
            }),
            15,
        ),
        (
            "first_use",
            serde_json::json!([bot, owner, computer]).to_string(),
            serde_json::json!({"entity": "first_use", "bot": bot, "user": owner, "computer": computer}),
            16,
        ),
        (
            "script_run",
            serde_json::json!([bot, owner, skill, "check.sh"]).to_string(),
            serde_json::json!({"entity": "script_run", "bot": bot, "user": owner, "skill": skill, "script": "check.sh"}),
            17,
        ),
        (
            "owner_computer",
            serde_json::json!([owner, computer]).to_string(),
            serde_json::json!({"entity": "owner_computer", "owner": owner, "computer": computer}),
            18,
        ),
        (
            "screen_generation",
            serde_json::json!([computer, bot]).to_string(),
            serde_json::json!({"entity": "screen_generation", "computer": computer, "bot": bot, "generation": 42}),
            19,
        ),
        (
            "screen_move",
            bot.to_string(),
            serde_json::json!({"entity": "screen_move", "bot": bot, "from_computer": computer}),
            20,
        ),
        (
            "active_run",
            run.to_string(),
            serde_json::json!({
                "entity": "active_run",
                "id": run,
                "chat": chat,
                "bot": bot,
                "acting": owner,
                "command": neha::id::Id::new(),
                "settles_command": true,
                "allow_silent": false,
                "origin": "user",
                "quiet": false,
                "standing_manual": false,
                "message": neha::id::Id::new(),
                "delivered": false,
                "seq": neha::seq::Seq::from_i64(21).unwrap(),
                "usage_seq": neha::seq::Seq::from_i64(21).unwrap(),
                "status": "waiting",
                "cwd_writable": false,
                "cwd_configured": false,
                "question": question,
                "plan": [],
                "observation_required": false,
            }),
            21,
        ),
        (
            "run_answer",
            serde_json::json!([run, 1, "call-1"]).to_string(),
            serde_json::json!({
                "entity": "run_answer",
                "run": run,
                "step": 1,
                "call": "call-1",
                "kind": "vault",
                "value": "ok",
            }),
            22,
        ),
        (
            "local_run",
            run.to_string(),
            serde_json::json!({"entity": "local_run", "run": run}),
            22,
        ),
        (
            "screen_run",
            run.to_string(),
            serde_json::json!({"entity": "screen_run", "run": run}),
            22,
        ),
        (
            "app_control_run",
            serde_json::json!([run, computer]).to_string(),
            serde_json::json!({"entity": "app_control_run", "run": run, "computer": computer}),
            22,
        ),
        (
            "question",
            question.to_string(),
            serde_json::json!({
                "entity": "question",
                "question": question,
                "message": neha::id::Id::new(),
                "run": run,
                "chat": chat,
                "bot": bot,
                "acting": owner,
                "step": 1,
                "index": 3,
                "call": "call-q",
                "input": {"text": "Proceed?"},
                "expired": false,
                "closed": false,
                "seq": neha::seq::Seq::from_i64(23).unwrap(),
                "answer_app_context_seq": neha::seq::Seq::from_i64(24).unwrap(),
                "answer_app_context": [{
                    "message": neha::id::Id::new(),
                    "text": "Terminal: bash",
                }],
            }),
            24,
        ),
    ];
    for (kind, entity_id, data, updated_seq) in &rows {
        sqlx::query(
            "INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
             VALUES (?, ?, 1, ?, ?)",
        )
        .bind(*kind)
        .bind(entity_id)
        .bind(data.to_string())
        .bind(*updated_seq)
        .execute(&mut connection)
        .await
        .unwrap();
    }
    sqlx::query("PRAGMA user_version = 51")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '51' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        if 51 >= SCHEMA_VERSION - 2 {
            SCHEMA_VERSION
        } else {
            51
        }
    );
    for table in super::V52_TABLES {
        assert!(
            table_exists(&mut connection, table).await,
            "missing {table}"
        );
        let row_count: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert!(
            row_count >= 1,
            "{table} must be backfilled from space_entities"
        );
    }
    let mutes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM notification_mutes")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(
        mutes, 1,
        "the v52 backfill must skip muted=false tombstones"
    );
    assert!(
        !table_exists(&mut connection, "space_entities").await,
        "schema 53 must drop space_entities after backfilling all 31 Batch 2 kinds"
    );

    let (last_used_at, last_used_bot): (Option<i64>, Option<String>) = sqlx::query_as(
        "SELECT last_used_at, last_used_by_bot_id FROM vault_entries WHERE entry_id = ?",
    )
    .bind(vault.to_string())
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(last_used_at, Some(9_000_000));
    assert_eq!(last_used_bot.as_deref(), Some(bot.to_string().as_str()));

    let prefs: (Option<String>, Option<String>, Option<String>, i64) = sqlx::query_as(
        "SELECT in_flight_mode, approval_mode, primary_bot_id, primary_bot_initialized \
         FROM user_preferences WHERE user_id = ?",
    )
    .bind(owner.to_string())
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        prefs,
        (
            Some("queue".to_owned()),
            Some("standard".to_owned()),
            Some(bot.to_string()),
            1,
        )
    );

    let (call_index, ctx_seq, ctx_json): (i64, Option<i64>, Option<String>) = sqlx::query_as(
        "SELECT call_index, answer_app_context_seq, answer_app_context_json \
         FROM questions WHERE question_id = ?",
    )
    .bind(question.to_string())
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(call_index, 3);
    assert_eq!(ctx_seq, Some(24));
    assert!(
        ctx_json
            .as_deref()
            .is_some_and(|json| json.contains("Terminal"))
    );

    let is_default: i64 = sqlx::query_scalar("SELECT is_default FROM models WHERE model_id = ?")
        .bind(model.to_string())
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(is_default, 1);

    let answer_json: String = sqlx::query_scalar(
        "SELECT data_json FROM active_run_entries \
         WHERE run_id = ? AND entry_kind = 'answer'",
    )
    .bind(run.to_string())
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert!(answer_json.contains("\"value\":\"ok\""), "{answer_json}");

    let has_questions_run_index: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'index' AND name = 'questions_run'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(has_questions_run_index, 1);

    // Repeated migrate is idempotent and preserves every canonical row.
    migrate(&mut connection).await.unwrap();
    let user_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_users")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(user_count, 1);
}

#[test]
fn v52_backfill_accumulator_routes_through_authoritative_entity_decoder() {
    let vault = neha::id::Id::new();
    let owner = neha::id::Id::new();

    // Missing `bots` on `vault_entry` must fail closed instead of coercing to Chosen([]).
    let mut acc = super::V52BackfillAccumulator::default();
    let missing_bots = serde_json::json!({
        "entity": "vault_entry",
        "entry": vault,
        "owner": owner,
        "kind": "secret",
        "name": "token",
        "label": "API token",
        "hint": "secret",
        "seq": neha::seq::Seq::from_i64(1).unwrap(),
        "ordinal": 0,
    })
    .to_string();
    assert!(
        acc.push_row("vault_entry", &vault.to_string(), 1, &missing_bots, 1)
            .is_err(),
        "vault_entry missing bots must fail closed"
    );

    // Unsupported dto_version must be rejected.
    let valid_user = serde_json::json!({
        "entity": "user",
        "id": owner,
        "display_name": "Ada",
        "role": "owner",
        "authenticator": true,
    })
    .to_string();
    assert!(
        acc.push_row("user", &owner.to_string(), 2, &valid_user, 1)
            .is_err(),
        "unsupported dto_version must fail closed"
    );

    // Mismatched entity_id must be rejected.
    assert!(
        acc.push_row("user", &vault.to_string(), 1, &valid_user, 1)
            .is_err(),
        "mismatched entity_id must fail closed"
    );
}

#[tokio::test]
async fn upgrades_a_version_fifty_two_database_to_schema_fifty_three_and_drops_space_entities() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();

    // Fresh v53 database must have all v50/v51/v52 canonical tables and no `space_entities`.
    assert!(!table_exists(&mut connection, "space_entities").await);
    for table in super::V50_TABLES
        .iter()
        .chain(super::V51_TABLES.iter())
        .chain(super::V52_TABLES.iter())
    {
        assert!(
            table_exists(&mut connection, table).await,
            "fresh v53 database must include canonical table {table}"
        );
    }

    // Simulate a schema 52 database carrying the empty retired `space_entities` table.
    sqlx::query(
        "CREATE TABLE space_entities (\
             kind TEXT NOT NULL, entity_id TEXT NOT NULL, dto_version INTEGER NOT NULL, \
             data_json TEXT NOT NULL, updated_seq BIGINT NOT NULL, \
             PRIMARY KEY (kind, entity_id))",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query("PRAGMA user_version = 52")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '52' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        52,
        "a v52 database is now N-3: it upgrades, but keeps its older reader gate"
    );
    assert!(
        !table_exists(&mut connection, "space_entities").await,
        "upgrading from v52 to v53 must drop space_entities"
    );
    // Re-running migrate on v53 is idempotent.
    migrate(&mut connection).await.unwrap();
    assert!(!table_exists(&mut connection, "space_entities").await);
}

#[tokio::test]
async fn upgrades_a_version_fifty_three_database_to_schema_fifty_four_matching_fresh_shape() {
    use std::collections::BTreeSet;

    // 1. Capture the exact fresh schema 54 shape (tables, columns, indexes).
    let mut fresh = connection().await;
    migrate(&mut fresh).await.unwrap();
    let fresh_tables: BTreeSet<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
    )
    .fetch_all(&mut fresh)
    .await
    .unwrap()
    .into_iter()
    .collect();
    let fresh_indexes: BTreeSet<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'index' AND sql IS NOT NULL",
    )
    .fetch_all(&mut fresh)
    .await
    .unwrap()
    .into_iter()
    .collect();
    assert!(
        fresh_tables.iter().all(|name| !name.starts_with("proj_")),
        "fresh schema 54 must have zero proj_* tables: {fresh_tables:?}"
    );
    assert!(
        fresh_indexes.iter().all(|name| !name.starts_with("proj_")),
        "fresh schema 54 must have zero proj_* indexes: {fresh_indexes:?}"
    );

    // 2. Construct a realistic schema 53 SQLite database (all 14 `proj_*`
    //    tables, `proj_messages_fts`, `proj_runs.actions_json`, `proj_*` indexes)
    //    carrying live message + run rows.
    let mut legacy = connection().await;
    migrate(&mut legacy).await.unwrap();
    sqlx::query(
        r#"INSERT INTO messages
           (message_id, chat_id, author, text, text_folded, at, seq, runs_json, mentions_json, all_bots, compacted)
           VALUES ('m-1', 'c-1', '{"kind":"user","id":"u-1"}', 'Hello Nebula', 'hello nebula', 100, 1, '[]', '[]', 0, 0)"#,
    )
    .execute(&mut legacy)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO runs (         run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet,          status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read,          usage_cache_write, usage_output, usage_reasoning, steps_json, plan_json         ) VALUES ('r-1', 'c-1', 'b-1', 'u-1', 'cmd-1', 'm-1', 'user', 0,          'succeeded', 2, 2, 0, 0, 0, 0, 0, 0, '[]', '[]')",
    )
    .execute(&mut legacy)
    .await
    .unwrap();

    // Drop clean indexes, rename clean tables back to `proj_*`, add
    // `actions_json` back to `proj_runs`, recreate a legacy `proj_*` index and
    // `proj_messages_fts`, and rewind `user_version` to 53.
    let clean_indexes: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'index' AND sql IS NOT NULL",
    )
    .fetch_all(&mut legacy)
    .await
    .unwrap();
    for idx in clean_indexes {
        if super::V54_TABLE_RENAMES
            .iter()
            .any(|(_, clean)| idx.starts_with(&format!("{clean}_")))
        {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX \"{idx}\"")))
                .execute(&mut legacy)
                .await
                .unwrap();
        }
    }
    sqlx::query("DROP TABLE messages_fts")
        .execute(&mut legacy)
        .await
        .unwrap();
    for (legacy_name, clean_name) in super::V54_TABLE_RENAMES {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {clean_name} RENAME TO {legacy_name}"
        )))
        .execute(&mut legacy)
        .await
        .unwrap();
    }
    sqlx::query("ALTER TABLE proj_runs ADD COLUMN actions_json TEXT NOT NULL DEFAULT '[]'")
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::query("CREATE INDEX proj_messages_chat_seq ON proj_messages(chat_id, seq DESC)")
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::query("CREATE INDEX proj_runs_standing_seq ON proj_runs(standing_work_id, seq)")
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::query(
        "CREATE VIRTUAL TABLE proj_messages_fts USING fts5(             message_id UNINDEXED, chat_id UNINDEXED, text_folded,              tokenize = 'trigram case_sensitive 1')",
    )
    .execute(&mut legacy)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO proj_messages_fts(rowid, message_id, chat_id, text_folded)          SELECT rowid, message_id, chat_id, text_folded FROM proj_messages",
    )
    .execute(&mut legacy)
    .await
    .unwrap();
    sqlx::query("PRAGMA user_version = 53")
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '53' WHERE key = 'min_reader_version'")
        .execute(&mut legacy)
        .await
        .unwrap();

    // 3. Upgrade v53 -> v54 and re-run idempotently.
    migrate(&mut legacy).await.unwrap();
    migrate(&mut legacy).await.unwrap();
    assert_eq!(user_version(&mut legacy).await, SCHEMA_VERSION);
    // The direct upgrade window is N-2: a source older than that keeps its
    // reader gate so an old build cannot silently read the newer schema.
    assert_eq!(
        min_reader_version(&mut legacy).await,
        if 53 >= SCHEMA_VERSION - 2 {
            SCHEMA_VERSION
        } else {
            53
        }
    );

    // 4. Assert 100% table, column, and index parity with fresh v54!
    let upgraded_tables: BTreeSet<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
    )
    .fetch_all(&mut legacy)
    .await
    .unwrap()
    .into_iter()
    .collect();
    assert_eq!(
        upgraded_tables, fresh_tables,
        "v53->v54 upgraded SQLite tables must match fresh v54 identically"
    );
    let upgraded_indexes: BTreeSet<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'index' AND sql IS NOT NULL",
    )
    .fetch_all(&mut legacy)
    .await
    .unwrap()
    .into_iter()
    .collect();
    assert_eq!(
        upgraded_indexes, fresh_indexes,
        "v53->v54 upgraded SQLite indexes must match fresh v54 identically"
    );
    for (_, clean_name) in super::V54_TABLE_RENAMES {
        let fresh_cols: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT name FROM pragma_table_info('{clean_name}') ORDER BY name"
        )))
        .fetch_all(&mut fresh)
        .await
        .unwrap();
        let upgraded_cols: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT name FROM pragma_table_info('{clean_name}') ORDER BY name"
        )))
        .fetch_all(&mut legacy)
        .await
        .unwrap();
        assert_eq!(
            upgraded_cols, fresh_cols,
            "v53->v54 columns on {clean_name} must match fresh v54"
        );
    }

    // 5. Verify live rows + FTS5 trigram search + rowid parity survived.
    let fts_match: (i64, String) = sqlx::query_as(
        r#"SELECT f.rowid, f.message_id FROM messages_fts f
           JOIN messages m ON m.rowid = f.rowid
           WHERE messages_fts MATCH '"nebula"'"#,
    )
    .fetch_one(&mut legacy)
    .await
    .unwrap();
    assert_eq!(fts_match.1, "m-1");
    let run_status: String = sqlx::query_scalar("SELECT status FROM runs WHERE run_id = 'r-1'")
        .fetch_one(&mut legacy)
        .await
        .unwrap();
    assert_eq!(run_status, "succeeded");
}

#[tokio::test]
async fn upgrades_a_version_fifty_four_database_to_schema_fifty_five_and_adds_message_files() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    async fn message_columns(connection: &mut sqlx::SqliteConnection) -> Vec<String> {
        sqlx::query_scalar::<_, String>("SELECT name FROM pragma_table_info('messages')")
            .fetch_all(connection)
            .await
            .unwrap()
    }
    assert!(
        message_columns(&mut connection)
            .await
            .iter()
            .any(|name| name == "files_json"),
        "a fresh schema must carry messages.files_json"
    );

    // Simulate a schema 54 database that predates the ordered File list.
    sqlx::query("ALTER TABLE messages DROP COLUMN files_json")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 54")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '54' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    // The direct upgrade window is N-2: a source older than that keeps its
    // reader gate so an old build cannot silently read the newer schema.
    assert_eq!(
        min_reader_version(&mut connection).await,
        if 54 >= SCHEMA_VERSION - 2 {
            SCHEMA_VERSION
        } else {
            54
        }
    );
    assert!(
        message_columns(&mut connection)
            .await
            .iter()
            .any(|name| name == "files_json"),
        "upgrading from v54 must add messages.files_json"
    );
    migrate(&mut connection).await.unwrap();
}

#[tokio::test]
async fn upgrades_a_version_fifty_five_database_to_schema_fifty_six_and_adds_page_public_links() {
    async fn link_shape(
        connection: &mut SqliteConnection,
    ) -> (Vec<(String, String, i64, i64)>, Vec<String>) {
        let columns: Vec<(String, String, i64, i64)> = sqlx::query_as(
            "SELECT name, type, \"notnull\", pk FROM pragma_table_info('page_public_links') ORDER BY cid",
        )
        .fetch_all(&mut *connection)
        .await
        .unwrap();
        let indexes: Vec<String> = sqlx::query_scalar(
            "SELECT sql FROM sqlite_master WHERE type = 'index' AND tbl_name = 'page_public_links' \
             AND sql IS NOT NULL ORDER BY name",
        )
        .fetch_all(&mut *connection)
        .await
        .unwrap();
        (columns, indexes)
    }

    let mut fresh = connection().await;
    migrate(&mut fresh).await.unwrap();
    let (fresh_columns, fresh_indexes) = link_shape(&mut fresh).await;
    assert_eq!(
        fresh_columns,
        vec![
            ("page_id".to_owned(), "TEXT".to_owned(), 0, 1),
            ("token_hash".to_owned(), "TEXT".to_owned(), 1, 0),
            ("enabled_at".to_owned(), "BIGINT".to_owned(), 1, 0),
            ("seq".to_owned(), "BIGINT".to_owned(), 1, 0),
        ],
        "a fresh schema carries the page_public_links projection"
    );
    assert_eq!(fresh_indexes.len(), 1, "{fresh_indexes:?}");
    assert!(
        fresh_indexes[0]
            .to_ascii_uppercase()
            .contains("CREATE UNIQUE INDEX"),
        "the token digest is unique per Space: {:?}",
        fresh_indexes
    );

    // Simulate a schema 55 database that predates the public-link projection.
    let mut legacy = connection().await;
    migrate(&mut legacy).await.unwrap();
    sqlx::query(
        "INSERT INTO pages (page_id, chat_id, owner_id, bot_id, title, access, \
                 read_only, current_version, media_type, size, sha256, created, updated, seq) \
                 VALUES ('p-1', 'c-1', 'u-1', 'b-1', 'Report', '\"owner_only\"', 0, 1, \
                 'text/html', 1, 'aa', 1, 1, 1)",
    )
    .execute(&mut legacy)
    .await
    .unwrap();
    sqlx::query("DROP TABLE page_public_links")
        .execute(&mut legacy)
        .await
        .unwrap();
    assert!(
        !table_exists(&mut legacy, "page_public_links").await,
        "a schema 55 database has no public-link table"
    );
    sqlx::query("PRAGMA user_version = 55")
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '55' WHERE key = 'min_reader_version'")
        .execute(&mut legacy)
        .await
        .unwrap();

    migrate(&mut legacy).await.unwrap();
    assert_eq!(user_version(&mut legacy).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut legacy).await,
        if 55 >= SCHEMA_VERSION - 2 {
            SCHEMA_VERSION
        } else {
            55
        }
    );
    assert_eq!(
        link_shape(&mut legacy).await,
        (fresh_columns.clone(), fresh_indexes.clone()),
        "the v55 -> v56+ upgrade must produce the fresh table and index shape"
    );
    let pages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pages")
        .fetch_one(&mut legacy)
        .await
        .unwrap();
    assert_eq!(pages, 1, "the upgrade keeps the Pages it had");
    let links: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM page_public_links")
        .fetch_one(&mut legacy)
        .await
        .unwrap();
    assert_eq!(
        links, 0,
        "no record written before schema 56 holds a public-link event"
    );

    // Re-running is idempotent, and a current-version database that lost the
    // table is repaired in place without touching its version.
    migrate(&mut legacy).await.unwrap();
    sqlx::query("DROP TABLE page_public_links")
        .execute(&mut legacy)
        .await
        .unwrap();
    migrate(&mut legacy).await.unwrap();
    assert_eq!(user_version(&mut legacy).await, SCHEMA_VERSION);
    assert_eq!(
        link_shape(&mut legacy).await,
        (fresh_columns, fresh_indexes)
    );
}

#[tokio::test]
async fn upgrades_a_version_fifty_six_database_to_schema_fifty_seven_backfilling_finished_at_and_indexes()
 {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();

    // Seed an unpruned terminal Run, a pruned terminal Run (whose finish event
    // is absent), and an active Run, then rewind to schema 56.
    sqlx::query(
        "INSERT INTO events (seq, kind, class, version, at, author, command, data) \
         VALUES (10, 'run_finished', 'record', 1, 1700000000123456, '{}', NULL, '{}')",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    for (run_id, status, usage_seq) in [
        ("run-unpruned", "succeeded", 10_i64),
        ("run-pruned", "failed", 3_i64),
        ("run-running", "running", 10_i64),
    ] {
        sqlx::query(
            "INSERT INTO runs ( \
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, steps_json, plan_json, \
                 delivered \
             ) VALUES (?, 'chat-1', 'bot-1', 'user-1', 'cmd-1', 'msg-1', 'user', 0, \
                       ?, ?, ?, 0, 0, 0, 0, 0, 0, '[]', '[]', 0)",
        )
        .bind(run_id)
        .bind(status)
        .bind(usage_seq)
        .bind(usage_seq)
        .execute(&mut connection)
        .await
        .unwrap();
    }

    for statement in [
        "DROP INDEX IF EXISTS messages_bot_chat",
        "DROP INDEX IF EXISTS messages_handoff_chat",
        "DROP INDEX IF EXISTS file_scopes_author_chat",
        "ALTER TABLE runs DROP COLUMN finished_at",
        "PRAGMA user_version = 56",
        "UPDATE meta SET value = '56' WHERE key = 'min_reader_version'",
    ] {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }

    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut connection).await,
        56,
        "a database older than N-2 upgrades but keeps its existing reader gate"
    );

    let unpruned_finished: Option<i64> =
        sqlx::query_scalar("SELECT finished_at FROM runs WHERE run_id = 'run-unpruned'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(
        unpruned_finished,
        Some(1_700_000_000_123_456),
        "v56->v57 upgrade must backfill runs.finished_at from unpruned events"
    );
    let pruned_finished: Option<i64> =
        sqlx::query_scalar("SELECT finished_at FROM runs WHERE run_id = 'run-pruned'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(
        pruned_finished, None,
        "pruned terminal Runs without a matching event must stay NULL without looping"
    );
    let running_finished: Option<i64> =
        sqlx::query_scalar("SELECT finished_at FROM runs WHERE run_id = 'run-running'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(
        running_finished, None,
        "non-terminal Runs must not receive a finished_at timestamp"
    );

    for index in [
        "messages_bot_chat",
        "messages_handoff_chat",
        "file_scopes_author_chat",
    ] {
        let present: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?",
        )
        .bind(index)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(present, 1, "upgrading from v56 must install index {index}");
    }

    // Re-running migrate is a clean idempotent no-op.
    migrate(&mut connection).await.unwrap();
}

#[tokio::test]
async fn upgrades_a_version_fifty_seven_database_to_schema_fifty_eight_and_adds_library_pins() {
    async fn pin_shape(
        connection: &mut SqliteConnection,
    ) -> (Vec<(String, String, i64, i64)>, String) {
        let columns: Vec<(String, String, i64, i64)> = sqlx::query_as(
            "SELECT name, type, \"notnull\", pk FROM pragma_table_info('library_pins') ORDER BY cid",
        )
        .fetch_all(&mut *connection)
        .await
        .unwrap();
        let ddl: String = sqlx::query_scalar(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'library_pins'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        (
            columns,
            ddl.split_whitespace().collect::<Vec<_>>().join(" "),
        )
    }

    let mut fresh = connection().await;
    migrate(&mut fresh).await.unwrap();
    let (fresh_columns, fresh_ddl) = pin_shape(&mut fresh).await;
    assert_eq!(
        fresh_columns,
        vec![
            ("user_id".to_owned(), "TEXT".to_owned(), 1, 1),
            ("scope_id".to_owned(), "TEXT".to_owned(), 1, 2),
            ("item_kind".to_owned(), "TEXT".to_owned(), 1, 3),
            ("item_id".to_owned(), "TEXT".to_owned(), 1, 4),
            ("pinned_at".to_owned(), "INTEGER".to_owned(), 1, 0),
        ],
        "a fresh schema carries the library_pins preference table"
    );
    assert!(
        !fresh_ddl.to_ascii_uppercase().contains("WITHOUT ROWID"),
        "library_pins keeps the standard rowid so the offline migrator can page it: {fresh_ddl}"
    );
    let rowid: i64 = sqlx::query_scalar(
        "INSERT INTO library_pins (user_id, scope_id, item_kind, item_id, pinned_at) \
         VALUES ('u', 's', 'file', 'f', 1) RETURNING rowid",
    )
    .fetch_one(&mut fresh)
    .await
    .unwrap();
    assert_eq!(rowid, 1);

    // Simulate a schema 57 database that predates the pin table, keeping the
    // pins a User already holds once the table exists again is impossible, so
    // the upgrade starts it empty.
    let mut legacy = connection().await;
    migrate(&mut legacy).await.unwrap();
    sqlx::query("DROP TABLE library_pins")
        .execute(&mut legacy)
        .await
        .unwrap();
    assert!(
        !table_exists(&mut legacy, "library_pins").await,
        "a schema 57 database has no pin table"
    );
    sqlx::query("PRAGMA user_version = 57")
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '57' WHERE key = 'min_reader_version'")
        .execute(&mut legacy)
        .await
        .unwrap();

    migrate(&mut legacy).await.unwrap();
    assert_eq!(user_version(&mut legacy).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut legacy).await,
        57,
        "a database older than N-2 upgrades but keeps its existing reader gate"
    );
    assert_eq!(
        pin_shape(&mut legacy).await,
        (fresh_columns.clone(), fresh_ddl.clone()),
        "the v57 -> v58 upgrade must produce the fresh table shape"
    );

    // Re-running is idempotent, a pin survives it, and a current-version
    // database that lost the table is repaired in place.
    sqlx::query(
        "INSERT INTO library_pins (user_id, scope_id, item_kind, item_id, pinned_at) \
         VALUES ('u', 's', 'page', 'p', 2)",
    )
    .execute(&mut legacy)
    .await
    .unwrap();
    migrate(&mut legacy).await.unwrap();
    let pins: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM library_pins")
        .fetch_one(&mut legacy)
        .await
        .unwrap();
    assert_eq!(pins, 1, "a repeated migrate keeps the stored pins");
    sqlx::query("DROP TABLE library_pins")
        .execute(&mut legacy)
        .await
        .unwrap();
    migrate(&mut legacy).await.unwrap();
    assert_eq!(user_version(&mut legacy).await, SCHEMA_VERSION);
    assert_eq!(pin_shape(&mut legacy).await, (fresh_columns, fresh_ddl));
}

#[tokio::test]
async fn upgrades_a_version_fifty_eight_database_to_schema_fifty_nine_and_adds_approval_exceptions()
{
    async fn exception_shape(
        connection: &mut SqliteConnection,
    ) -> (Vec<(String, String, i64, i64)>, String) {
        let columns: Vec<(String, String, i64, i64)> = sqlx::query_as(
            "SELECT name, type, \"notnull\", pk FROM pragma_table_info('approval_exceptions') \
             ORDER BY cid",
        )
        .fetch_all(&mut *connection)
        .await
        .unwrap();
        let ddl: String = sqlx::query_scalar(
            "SELECT sql FROM sqlite_master \
             WHERE type = 'table' AND name = 'approval_exceptions'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        (
            columns,
            ddl.split_whitespace().collect::<Vec<_>>().join(" "),
        )
    }

    let mut fresh = connection().await;
    migrate(&mut fresh).await.unwrap();
    let (fresh_columns, fresh_ddl) = exception_shape(&mut fresh).await;
    assert_eq!(
        fresh_columns,
        vec![
            ("user_id".to_owned(), "TEXT".to_owned(), 1, 1),
            ("id".to_owned(), "TEXT".to_owned(), 1, 2),
            ("effect".to_owned(), "TEXT".to_owned(), 1, 0),
            ("text".to_owned(), "TEXT".to_owned(), 1, 0),
            ("enabled".to_owned(), "INTEGER".to_owned(), 1, 0),
            ("created_at".to_owned(), "BIGINT".to_owned(), 1, 0),
        ],
        "a fresh schema carries the approval_exceptions projection table"
    );
    assert!(
        !fresh_ddl.to_ascii_uppercase().contains("WITHOUT ROWID"),
        "approval_exceptions keeps the standard rowid so the offline migrator can page it: {fresh_ddl}"
    );
    let rowid: i64 = sqlx::query_scalar(
        "INSERT INTO approval_exceptions \
         (user_id, id, effect, text, enabled, created_at) \
         VALUES ('u', 'builtin:payments', 'ask', '', 1, 1) RETURNING rowid",
    )
    .fetch_one(&mut fresh)
    .await
    .unwrap();
    assert_eq!(rowid, 1);

    // Simulate a schema 58 database that predates the exception table. The
    // upgrade starts it empty, ahead of any schema 59 approval-exception event.
    let mut legacy = connection().await;
    migrate(&mut legacy).await.unwrap();
    sqlx::query("DROP TABLE approval_exceptions")
        .execute(&mut legacy)
        .await
        .unwrap();
    assert!(
        !table_exists(&mut legacy, "approval_exceptions").await,
        "a schema 58 database has no exception table"
    );
    sqlx::query("PRAGMA user_version = 58")
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '58' WHERE key = 'min_reader_version'")
        .execute(&mut legacy)
        .await
        .unwrap();

    migrate(&mut legacy).await.unwrap();
    assert_eq!(user_version(&mut legacy).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut legacy).await,
        58,
        "a database older than N-2 upgrades but keeps its existing reader gate"
    );
    assert_eq!(
        exception_shape(&mut legacy).await,
        (fresh_columns.clone(), fresh_ddl.clone()),
        "the v58 -> v59 upgrade must produce the fresh table shape"
    );

    // Re-running is idempotent, a stored rule survives it, and a current
    // database that lost the table is repaired in place.
    sqlx::query(
        "INSERT INTO approval_exceptions \
         (user_id, id, effect, text, enabled, created_at) \
         VALUES ('u', 'rule-1', 'allow', 'Check invoices', 1, 2)",
    )
    .execute(&mut legacy)
    .await
    .unwrap();
    migrate(&mut legacy).await.unwrap();
    let rules: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM approval_exceptions")
        .fetch_one(&mut legacy)
        .await
        .unwrap();
    assert_eq!(
        rules, 1,
        "a repeated migrate keeps the stored exception rule"
    );
    sqlx::query("DROP TABLE approval_exceptions")
        .execute(&mut legacy)
        .await
        .unwrap();
    migrate(&mut legacy).await.unwrap();
    assert_eq!(user_version(&mut legacy).await, SCHEMA_VERSION);
    assert_eq!(
        exception_shape(&mut legacy).await,
        (fresh_columns, fresh_ddl)
    );
}
#[tokio::test]
async fn upgrades_a_version_fifty_nine_database_to_schema_sixty_and_adds_labs_overrides() {
    async fn labs_shape(
        connection: &mut SqliteConnection,
    ) -> (Vec<(String, String, i64, i64)>, String) {
        let columns: Vec<(String, String, i64, i64)> = sqlx::query_as(
            "SELECT name, type, \"notnull\", pk FROM pragma_table_info('labs_overrides') \
             ORDER BY cid",
        )
        .fetch_all(&mut *connection)
        .await
        .unwrap();
        let ddl: String = sqlx::query_scalar(
            "SELECT sql FROM sqlite_master \
             WHERE type = 'table' AND name = 'labs_overrides'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        (
            columns,
            ddl.split_whitespace().collect::<Vec<_>>().join(" "),
        )
    }

    let mut fresh = connection().await;
    migrate(&mut fresh).await.unwrap();
    let (fresh_columns, fresh_ddl) = labs_shape(&mut fresh).await;
    assert_eq!(
        fresh_columns,
        vec![
            ("scope".to_owned(), "TEXT".to_owned(), 1, 1),
            ("user_id".to_owned(), "TEXT".to_owned(), 1, 2),
            ("flag_key".to_owned(), "TEXT".to_owned(), 1, 3),
            ("enabled".to_owned(), "INTEGER".to_owned(), 1, 0),
            ("updated_seq".to_owned(), "BIGINT".to_owned(), 1, 0),
        ],
        "a fresh schema carries the labs_overrides projection table"
    );
    assert!(
        !fresh_ddl.to_ascii_uppercase().contains("WITHOUT ROWID"),
        "labs_overrides keeps the standard rowid so the offline migrator can page it: {fresh_ddl}"
    );
    let rowid: i64 = sqlx::query_scalar(
        "INSERT INTO labs_overrides (scope, user_id, flag_key, enabled, updated_seq) \
         VALUES ('space', '', 'demo_lab', 1, 5) RETURNING rowid",
    )
    .fetch_one(&mut fresh)
    .await
    .unwrap();
    assert_eq!(rowid, 1);

    // CHECK constraints reject mismatched scope/user_id combinations.
    assert!(
        sqlx::query(
            "INSERT INTO labs_overrides (scope, user_id, flag_key, enabled, updated_seq) \
             VALUES ('space', 'u1', 'bad_space', 1, 6)"
        )
        .execute(&mut fresh)
        .await
        .is_err()
    );
    assert!(
        sqlx::query(
            "INSERT INTO labs_overrides (scope, user_id, flag_key, enabled, updated_seq) \
             VALUES ('user', '', 'bad_user', 1, 7)"
        )
        .execute(&mut fresh)
        .await
        .is_err()
    );

    // Simulate a schema 59 database predating labs_overrides.
    let mut legacy = connection().await;
    migrate(&mut legacy).await.unwrap();
    sqlx::query("DROP TABLE labs_overrides")
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 59")
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '59' WHERE key = 'min_reader_version'")
        .execute(&mut legacy)
        .await
        .unwrap();

    migrate(&mut legacy).await.unwrap();
    assert_eq!(user_version(&mut legacy).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut legacy).await,
        if 59 >= SCHEMA_VERSION - 2 {
            SCHEMA_VERSION
        } else {
            59
        }
    );
    assert_eq!(
        labs_shape(&mut legacy).await,
        (fresh_columns.clone(), fresh_ddl.clone())
    );

    // Re-running is idempotent and preserves stored overrides.
    sqlx::query(
        "INSERT INTO labs_overrides (scope, user_id, flag_key, enabled, updated_seq) \
         VALUES ('user', 'u1', 'demo_user_lab', 1, 9)",
    )
    .execute(&mut legacy)
    .await
    .unwrap();
    migrate(&mut legacy).await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM labs_overrides")
        .fetch_one(&mut legacy)
        .await
        .unwrap();
    assert_eq!(count, 1);
    sqlx::query("DROP TABLE labs_overrides")
        .execute(&mut legacy)
        .await
        .unwrap();
    migrate(&mut legacy).await.unwrap();
    assert_eq!(labs_shape(&mut legacy).await, (fresh_columns, fresh_ddl));
}
#[tokio::test]
async fn upgrades_a_version_sixty_database_to_schema_sixty_one_and_adds_channel_aux_and_locale_tables()
 {
    let mut fresh = connection().await;
    migrate(&mut fresh).await.unwrap();
    for table in [
        "channel_delivered_cards",
        "channel_missed_notices",
        "user_locales",
    ] {
        assert!(
            table_exists(&mut fresh, table).await,
            "a fresh schema 61 database carries {table}"
        );
        let ddl: String =
            sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?")
                .bind(table)
                .fetch_one(&mut fresh)
                .await
                .unwrap();
        assert!(
            !ddl.to_ascii_uppercase().contains("WITHOUT ROWID"),
            "{table} keeps standard rowid for offline migration: {ddl}"
        );
    }

    let mut legacy = connection().await;
    migrate(&mut legacy).await.unwrap();
    for table in [
        "channel_delivered_cards",
        "channel_missed_notices",
        "user_locales",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&mut legacy)
            .await
            .unwrap();
        assert!(!table_exists(&mut legacy, table).await);
    }
    sqlx::query("PRAGMA user_version = 60")
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '60' WHERE key = 'min_reader_version'")
        .execute(&mut legacy)
        .await
        .unwrap();

    migrate(&mut legacy).await.unwrap();
    assert_eq!(user_version(&mut legacy).await, SCHEMA_VERSION);
    assert_eq!(
        min_reader_version(&mut legacy).await,
        if 60 >= SCHEMA_VERSION - 2 {
            SCHEMA_VERSION
        } else {
            60
        }
    );
    for table in [
        "channel_delivered_cards",
        "channel_missed_notices",
        "user_locales",
    ] {
        assert!(
            table_exists(&mut legacy, table).await,
            "v60 -> v61 upgrade must create {table}"
        );
    }
}

async fn index_exists(connection: &mut SqliteConnection, name: &str) -> bool {
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?")
            .bind(name)
            .fetch_one(connection)
            .await
            .unwrap();
    count == 1
}

#[tokio::test]
async fn upgrades_a_version_sixty_one_database_to_schema_sixty_two_and_adds_active_bot_chat_index()
{
    let mut legacy = connection().await;
    migrate(&mut legacy).await.unwrap();

    sqlx::query("DROP INDEX IF EXISTS runs_active_bot_chat")
        .execute(&mut legacy)
        .await
        .unwrap();
    assert!(
        !index_exists(&mut legacy, "runs_active_bot_chat").await,
        "a schema 61 database has no runs_active_bot_chat index"
    );
    sqlx::query("PRAGMA user_version = 61")
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '61' WHERE key = 'min_reader_version'")
        .execute(&mut legacy)
        .await
        .unwrap();

    migrate(&mut legacy).await.unwrap();
    assert_eq!(user_version(&mut legacy).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut legacy).await, SCHEMA_VERSION);
    assert!(
        index_exists(&mut legacy, "runs_active_bot_chat").await,
        "the v61 -> v62 upgrade must install runs_active_bot_chat"
    );

    // Re-running is idempotent and repairs a dropped index on a current schema.
    migrate(&mut legacy).await.unwrap();
    assert!(index_exists(&mut legacy, "runs_active_bot_chat").await);
    sqlx::query("DROP INDEX runs_active_bot_chat")
        .execute(&mut legacy)
        .await
        .unwrap();
    migrate(&mut legacy).await.unwrap();
    assert_eq!(user_version(&mut legacy).await, SCHEMA_VERSION);
    assert!(index_exists(&mut legacy, "runs_active_bot_chat").await);
}

#[tokio::test]
async fn upgrades_a_version_sixty_two_database_to_schema_sixty_three_and_adds_digest_watermarks() {
    async fn watermark_shape(
        connection: &mut SqliteConnection,
    ) -> (Vec<(String, String, i64, i64)>, String) {
        let columns: Vec<(String, String, i64, i64)> = sqlx::query_as(
            "SELECT name, type, \"notnull\", pk FROM pragma_table_info('digest_watermarks') \
             ORDER BY cid",
        )
        .fetch_all(&mut *connection)
        .await
        .unwrap();
        let ddl: String = sqlx::query_scalar(
            "SELECT sql FROM sqlite_master \
             WHERE type = 'table' AND name = 'digest_watermarks'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        (
            columns,
            ddl.split_whitespace().collect::<Vec<_>>().join(" "),
        )
    }

    let mut fresh = connection().await;
    migrate(&mut fresh).await.unwrap();
    let (fresh_columns, fresh_ddl) = watermark_shape(&mut fresh).await;
    assert_eq!(
        fresh_columns,
        vec![
            ("user_id".to_owned(), "TEXT".to_owned(), 0, 1),
            ("seen_seq".to_owned(), "BIGINT".to_owned(), 1, 0),
            ("seen_at".to_owned(), "BIGINT".to_owned(), 1, 0),
        ],
        "a fresh schema carries the digest_watermarks preference table"
    );
    assert!(
        !fresh_ddl.to_ascii_uppercase().contains("WITHOUT ROWID"),
        "digest_watermarks keeps the standard rowid so the offline migrator can page it: {fresh_ddl}"
    );
    let rowid: i64 = sqlx::query_scalar(
        "INSERT INTO digest_watermarks (user_id, seen_seq, seen_at) VALUES ('u1', 5, 100) RETURNING rowid",
    )
    .fetch_one(&mut fresh)
    .await
    .unwrap();
    assert_eq!(rowid, 1);
    assert!(
        sqlx::query(
            "INSERT INTO digest_watermarks (user_id, seen_seq, seen_at) VALUES ('u1', 6, 200)"
        )
        .execute(&mut fresh)
        .await
        .is_err(),
        "one watermark row per User"
    );

    // Simulate a schema 62 database predating digest_watermarks.
    let mut legacy = connection().await;
    migrate(&mut legacy).await.unwrap();
    sqlx::query("DROP TABLE digest_watermarks")
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 62")
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '62' WHERE key = 'min_reader_version'")
        .execute(&mut legacy)
        .await
        .unwrap();

    migrate(&mut legacy).await.unwrap();
    assert_eq!(user_version(&mut legacy).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut legacy).await, SCHEMA_VERSION);
    assert_eq!(
        watermark_shape(&mut legacy).await,
        (fresh_columns.clone(), fresh_ddl.clone())
    );

    // Re-running is idempotent and preserves stored watermarks.
    sqlx::query("INSERT INTO digest_watermarks (user_id, seen_seq, seen_at) VALUES ('u2', 9, 300)")
        .execute(&mut legacy)
        .await
        .unwrap();
    migrate(&mut legacy).await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM digest_watermarks")
        .fetch_one(&mut legacy)
        .await
        .unwrap();
    assert_eq!(count, 1);
    sqlx::query("DROP TABLE digest_watermarks")
        .execute(&mut legacy)
        .await
        .unwrap();
    migrate(&mut legacy).await.unwrap();
    assert_eq!(
        watermark_shape(&mut legacy).await,
        (fresh_columns, fresh_ddl)
    );
}
