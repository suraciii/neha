use super::{
    BASELINE_V68_STATEMENTS, REQUIRED_AUXILIARY_COLUMNS, REQUIRED_AUXILIARY_INDEXES,
    REQUIRED_AUXILIARY_TABLES, RETIRED_V39_TABLES, SCHEMA_VERSION, SchemaError, V37_TABLES,
    V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES, V42_TABLES, V44_TABLES, V45_TABLES, V50_TABLES,
    V51_TABLES, V52_TABLES, V56_TABLES, V58_TABLES, V59_TABLES, V60_TABLES, V61_TABLES, V63_TABLES,
    V64_TABLES, V65_TABLES, V69_TABLES, V70_TABLES, VERSION_SIXTY_EIGHT_STATEMENTS,
    VERSION_SIXTY_NINE_STATEMENTS, build_schema_version, migrate, parse_schema_build_label,
    schema_build_label, verify_current_reader,
};
use std::collections::BTreeSet;

use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, SqliteConnection};

const OLDEST_SUPPORTED: i64 = SCHEMA_VERSION - 2;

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
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?")
            .bind(table)
            .fetch_one(&mut *connection)
            .await
            .unwrap();
    count > 0
}

async fn index_exists(connection: &mut SqliteConnection, name: &str) -> bool {
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?")
            .bind(name)
            .fetch_one(&mut *connection)
            .await
            .unwrap();
    count > 0
}

#[tokio::test]
async fn a_fresh_database_creates_the_schema_sixty_eight_baseline_and_additive_objects() {
    let mut connection = connection().await;

    migrate(&mut connection).await.unwrap();
    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    assert!(verify_current_reader(&mut connection).await.unwrap());
    let last_seq: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'last_seq'")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(last_seq, "0");
    for table in V37_TABLES
        .into_iter()
        .chain(V38_TABLES)
        .chain(V38_PROJECTION_TABLES)
        .chain(V40_TABLES)
        .chain(V42_TABLES)
        .chain(V44_TABLES)
        .chain(V45_TABLES)
        .chain(V50_TABLES)
        .chain(V51_TABLES)
        .chain(V52_TABLES)
        .chain(V56_TABLES)
        .chain(V58_TABLES)
        .chain(V59_TABLES)
        .chain(V60_TABLES)
        .chain(V61_TABLES)
        .chain(V63_TABLES)
        .chain(V64_TABLES)
        .chain(V65_TABLES)
        .chain(V69_TABLES)
        .chain(V70_TABLES)
    {
        assert!(table_exists(&mut connection, table).await, "{table}");
    }
    assert_bot_workspace_dir_reservation_shape(&mut connection).await;
    let reservations: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM bot_workspace_dir_reservations")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(reservations, 0, "a fresh Space has no reserved Bot folders");
    assert!(table_exists(&mut connection, "messages_fts").await);
    assert!(index_exists(&mut connection, "runs_active_bot_chat").await);
    assert!(index_exists(&mut connection, "accounts_name_lower").await);
    assert!(index_exists(&mut connection, "p2p_peers_session").await);
    assert!(index_exists(&mut connection, "p2p_peers_computer").await);
    assert!(index_exists(&mut connection, "bot_template_links_token").await);
    assert!(index_exists(&mut connection, "runs_started_at").await);
    for index in [
        "approvals_bot",
        "compactions_bot",
        "library_pins_item",
        "library_pins_scope",
        "background_processes_owner_key",
        "p2p_peers_owner",
        "usage_records_bot_created",
    ] {
        assert!(index_exists(&mut connection, index).await, "{index}");
    }
    assert_digest_watermark_shape(&mut connection).await;
    assert_p2p_peer_shape(&mut connection).await;
    assert_bot_template_link_shape(&mut connection).await;
    assert_bots_starter_prompts_shape(&mut connection).await;
    assert_web_search_shapes(&mut connection).await;
    assert_computer_update_policy_shape(&mut connection).await;
    assert_usage_totals_shapes(&mut connection).await;
    let totals: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bot_usage_totals")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(totals, 0, "a fresh Space has no usage totals");
    let cost_totals: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bot_usage_cost_totals")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(cost_totals, 0, "a fresh Space has no cost totals");
    for retired in RETIRED_V39_TABLES.into_iter().chain([
        "space_entities",
        "proj_message_cursors",
        "proj_messages",
    ]) {
        assert!(
            !table_exists(&mut connection, retired).await,
            "a fresh database has no retired {retired} table"
        );
    }
    // The unique token index enforces live link uniqueness while leaving
    // revoked tombstones (`token_hash IS NULL`) unconstrained.
    sqlx::query(
        "INSERT INTO bot_template_links \
         (bot_id, token_hash, published_at, updated_at, seq) \
         VALUES ('tomb-a', NULL, 1, 1, 1), ('tomb-b', NULL, 2, 2, 2)",
    )
    .execute(&mut connection)
    .await
    .expect("multiple NULL token hashes may coexist as tombstones");
    sqlx::query(
        "INSERT INTO bot_template_links \
         (bot_id, token_hash, published_at, updated_at, seq) \
         VALUES ('live-a', 'token-a', 1, 1, 1)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    assert!(
        sqlx::query(
            "INSERT INTO bot_template_links \
             (bot_id, token_hash, published_at, updated_at, seq) \
             VALUES ('live-b', 'token-a', 2, 2, 2)"
        )
        .execute(&mut connection)
        .await
        .is_err(),
        "a live token hash identifies at most one Bot template link"
    );
}

async fn assert_web_search_shapes(connection: &mut SqliteConnection) {
    for (table, column, data_type, not_null, default) in [
        ("space_settings", "web_search_json", "TEXT", 0, None),
        ("user_preferences", "web_search_json", "TEXT", 0, None),
        ("runs", "usage_web_search_requests", "BIGINT", 1, Some("0")),
        (
            "usage_records",
            "web_search_requests",
            "BIGINT",
            1,
            Some("0"),
        ),
    ] {
        let shape: Option<(String, i64, Option<String>)> = sqlx::query_as(
            "SELECT type, \"notnull\", dflt_value FROM pragma_table_info(?) WHERE name = ?",
        )
        .bind(table)
        .bind(column)
        .fetch_optional(&mut *connection)
        .await
        .unwrap();
        assert_eq!(
            shape,
            Some((data_type.to_owned(), not_null, default.map(str::to_owned))),
            "{table}.{column} shape"
        );
    }
}

async fn computer_columns(connection: &mut SqliteConnection) -> Vec<String> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(
        "SELECT name FROM pragma_table_info('computers')".to_owned(),
    ))
    .fetch_all(&mut *connection)
    .await
    .unwrap()
}

/// Schema 68 adds the column last, nullable, with no default: old rows read as
/// `Ask` without rewriting them.
async fn assert_computer_update_policy_shape(connection: &mut SqliteConnection) {
    let columns = computer_columns(connection).await;
    let position = columns
        .iter()
        .position(|name| name == "update_policy")
        .expect("computers.update_policy exists");
    assert_eq!(position, columns.len() - 1, "the column is added last");
    let shape: (i64, Option<String>) = sqlx::query_as(
        "SELECT \"notnull\", dflt_value FROM pragma_table_info('computers') WHERE name = \
         'update_policy'",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert_eq!(
        shape,
        (0, None),
        "update_policy is nullable with no default"
    );
}

async fn table_columns(
    connection: &mut SqliteConnection,
    table: &str,
) -> Vec<(String, String, i64, Option<String>, i64)> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT name, type, \"notnull\", dflt_value, pk FROM pragma_table_info('{table}') \
         ORDER BY cid"
    )))
    .fetch_all(&mut *connection)
    .await
    .unwrap()
}

/// Schema 69 adds the two exact `(hi, lo)` usage-total projection tables. A
/// `lo` word is always non-negative and below the 1_000_000_000 radix; every
/// counter column is `BIGINT NOT NULL DEFAULT 0` so a writer that omits one
/// still stores an exact zero.
async fn assert_usage_totals_shapes(connection: &mut SqliteConnection) {
    let counter = |name: &str| {
        [
            (
                format!("{name}_hi"),
                "BIGINT".to_owned(),
                1,
                Some("0".to_owned()),
                0,
            ),
            (
                format!("{name}_lo"),
                "BIGINT".to_owned(),
                1,
                Some("0".to_owned()),
                0,
            ),
        ]
    };
    let mut expected = vec![
        ("bot_id".to_owned(), "TEXT".to_owned(), 1, None, 1),
        (
            "since_started_at".to_owned(),
            "BIGINT".to_owned(),
            1,
            None,
            0,
        ),
    ];
    for name in [
        "uncached_input",
        "cache_read",
        "cache_write",
        "output",
        "reasoning",
        "web_search_requests",
    ] {
        expected.extend(counter(name));
    }
    assert_eq!(
        table_columns(connection, "bot_usage_totals").await,
        expected,
        "bot_usage_totals carries the six exact (hi, lo) usage pairs"
    );
    let mut expected = vec![
        ("acting_user_id".to_owned(), "TEXT".to_owned(), 1, None, 1),
        ("bot_id".to_owned(), "TEXT".to_owned(), 1, None, 2),
    ];
    expected.extend(counter("total_cost"));
    expected.extend(counter("cache_savings"));
    assert_eq!(
        table_columns(connection, "bot_usage_cost_totals").await,
        expected,
        "bot_usage_cost_totals carries the exact cost and savings pairs"
    );
}

/// Inserts the minimum columns of one Run, including its recorded usage.
async fn insert_run(
    connection: &mut SqliteConnection,
    run_id: &str,
    bot_id: &str,
    started_at: Option<i64>,
    usage: [i64; 6],
) {
    sqlx::query(
        "INSERT INTO runs (\
         run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, status, \
         started_at, seq, usage_seq, cwd_writable, \
         usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
         usage_reasoning, usage_web_search_requests, steps_json, plan_json) \
         VALUES (?1, 'chat-1', ?2, 'user-1', 'command-1', 'message-1', 'chat', 0, \
         'succeeded', ?3, 1, 1, 0, ?4, ?5, ?6, ?7, ?8, ?9, '[]', '[]')",
    )
    .bind(run_id)
    .bind(bot_id)
    .bind(started_at)
    .bind(usage[0])
    .bind(usage[1])
    .bind(usage[2])
    .bind(usage[3])
    .bind(usage[4])
    .bind(usage[5])
    .execute(&mut *connection)
    .await
    .unwrap();
}

/// Inserts the minimum columns of one usage ledger row.
async fn insert_usage_record(
    connection: &mut SqliteConnection,
    id: &str,
    acting_user_id: &str,
    bot_id: Option<&str>,
    cost_micro_usd: i64,
    cache_savings_micro_usd: i64,
) {
    sqlx::query(
        "INSERT INTO usage_records (\
         id, idempotency_key, created_at, month_key, day_key, acting_user_id, bot_id, \
         call_kind, provider_scope, provider_id, provider_name, model_name, \
         uncached_input, cache_read, cache_write, output, reasoning, \
         cost_micro_usd, cache_savings_micro_usd, pricing_status) \
         VALUES (?1, ?1, 1, '2026-12', '2026-12-01', ?2, ?3, 'chat', 'deployment', \
         'provider', 'Provider', 'model', 0, 0, 0, 0, 0, ?4, ?5, 'priced')",
    )
    .bind(id)
    .bind(acting_user_id)
    .bind(bot_id)
    .bind(cost_micro_usd)
    .bind(cache_savings_micro_usd)
    .execute(&mut *connection)
    .await
    .unwrap();
}

/// Schema 70 adds the normalized Bot folder reservation table.
async fn assert_bot_workspace_dir_reservation_shape(connection: &mut SqliteConnection) {
    assert_eq!(
        table_columns(connection, "bot_workspace_dir_reservations").await,
        vec![
            ("computer_id".to_owned(), "TEXT".to_owned(), 1, None, 1),
            ("folder_name".to_owned(), "TEXT".to_owned(), 1, None, 2),
            ("owner_bot_id".to_owned(), "TEXT".to_owned(), 0, None, 0),
        ],
        "bot_workspace_dir_reservations keys the normalized (Computer, folder) pair"
    );
}

async fn insert_bot_with_folder(
    connection: &mut SqliteConnection,
    bot: &str,
    computer: &str,
    workspace_dir: Option<&str>,
) {
    sqlx::query(
        "INSERT INTO bots \
         (bot_id, owner_id, access_json, manage_bots, name, workspace_dir, computer_id, \
          chat_id, created, full_access, grants_json, read_grants_json, \
          computer_access_json, skills_json, mcps_json, response_mode) \
         VALUES (?, 'owner', '{}', 0, ?, ?, ?, 'chat', 1, 0, '[]', '[]', '{}', '[]', '[]', 'auto')",
    )
    .bind(bot)
    .bind(bot)
    .bind(workspace_dir)
    .bind(computer)
    .execute(&mut *connection)
    .await
    .unwrap();
}

async fn assert_digest_watermark_shape(connection: &mut SqliteConnection) {
    let columns: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT name, type, \"notnull\", pk FROM pragma_table_info('digest_watermarks') \
         ORDER BY cid",
    )
    .fetch_all(&mut *connection)
    .await
    .unwrap();
    assert_eq!(
        columns,
        vec![
            ("user_id".to_owned(), "TEXT".to_owned(), 0, 1),
            ("seen_seq".to_owned(), "BIGINT".to_owned(), 1, 0),
            ("seen_at".to_owned(), "BIGINT".to_owned(), 1, 0),
        ],
        "a fresh schema carries the digest_watermarks preference table"
    );
    let ddl: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'digest_watermarks'",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert!(
        !ddl.to_ascii_uppercase().contains("WITHOUT ROWID"),
        "digest_watermarks keeps the standard rowid so the offline migrator can page it: {ddl}"
    );
}

async fn assert_p2p_peer_shape(connection: &mut SqliteConnection) {
    let columns: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT name, type, \"notnull\", pk FROM pragma_table_info('p2p_peers') \
         ORDER BY cid",
    )
    .fetch_all(&mut *connection)
    .await
    .unwrap();
    assert_eq!(
        columns,
        vec![
            ("peer_endpoint_id".to_owned(), "TEXT".to_owned(), 1, 1),
            ("kind".to_owned(), "TEXT".to_owned(), 1, 0),
            ("owner_user_id".to_owned(), "TEXT".to_owned(), 1, 0),
            ("session_id".to_owned(), "TEXT".to_owned(), 0, 0),
            ("computer_id".to_owned(), "TEXT".to_owned(), 0, 0),
            ("device_name".to_owned(), "TEXT".to_owned(), 1, 0),
            ("created_at".to_owned(), "BIGINT".to_owned(), 1, 0),
            ("revoked_at".to_owned(), "BIGINT".to_owned(), 0, 0),
        ],
        "a fresh schema carries the p2p_peers auxiliary table"
    );
    let ddl: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'p2p_peers'",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert!(
        !ddl.to_ascii_uppercase().contains("WITHOUT ROWID"),
        "p2p_peers keeps the standard rowid so the offline migrator can page it: {ddl}"
    );
}

async fn assert_bot_template_link_shape(connection: &mut SqliteConnection) {
    let columns: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT name, type, \"notnull\", pk FROM pragma_table_info('bot_template_links') \
         ORDER BY cid",
    )
    .fetch_all(&mut *connection)
    .await
    .unwrap();
    assert_eq!(
        columns,
        vec![
            ("bot_id".to_owned(), "TEXT".to_owned(), 0, 1),
            ("token_hash".to_owned(), "TEXT".to_owned(), 0, 0),
            ("published_at".to_owned(), "BIGINT".to_owned(), 1, 0),
            ("updated_at".to_owned(), "BIGINT".to_owned(), 1, 0),
            ("revoked_at".to_owned(), "BIGINT".to_owned(), 0, 0),
            ("seq".to_owned(), "BIGINT".to_owned(), 1, 0),
        ],
        "a fresh schema carries the bot_template_links projection table"
    );
    let ddl: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'bot_template_links'",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert!(
        !ddl.to_ascii_uppercase().contains("WITHOUT ROWID"),
        "bot_template_links keeps the standard rowid so the offline migrator can page it: {ddl}"
    );
}

async fn assert_bots_starter_prompts_shape(connection: &mut SqliteConnection) {
    let columns: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT name, type, \"notnull\", pk FROM pragma_table_info('bots') ORDER BY cid",
    )
    .fetch_all(&mut *connection)
    .await
    .unwrap();
    let column = columns
        .into_iter()
        .find(|(name, _, _, _)| name == "starter_prompts_json")
        .expect("bots carries the additive starter_prompts_json column");
    assert_eq!(
        column,
        ("starter_prompts_json".to_owned(), "TEXT".to_owned(), 0, 0),
        "starter_prompts_json is a nullable additive column"
    );
}

#[tokio::test]
async fn upgrades_a_schema_sixty_eight_database_through_sixty_nine_and_seventy() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    // Seed record rows that the schema 69 backfill must aggregate. `bot-a`
    // accumulates the 600M + 600M counter pair so the remainder carry has to
    // fold into the high word; `bot-zero` is a started Run with no tokens
    // (it must still establish `since_started_at`); `bot-sat` sums three
    // i64::MAX counters past u64::MAX and must clamp; the unstarted Run must be
    // ignored entirely.
    insert_run(
        &mut connection,
        "run-a1",
        "bot-a",
        Some(100),
        [600_000_000, 0, 0, 0, 0, 0],
    )
    .await;
    insert_run(
        &mut connection,
        "run-a2",
        "bot-a",
        Some(50),
        [600_000_000, 0, 0, 0, 0, 0],
    )
    .await;
    insert_run(&mut connection, "run-zero", "bot-zero", Some(10), [0; 6]).await;
    insert_run(
        &mut connection,
        "run-unstarted",
        "bot-unstarted",
        None,
        [9, 9, 9, 9, 9, 9],
    )
    .await;
    for run in ["run-sat1", "run-sat2", "run-sat3"] {
        insert_run(
            &mut connection,
            run,
            "bot-sat",
            Some(20),
            [i64::MAX, 0, 0, 0, 0, 0],
        )
        .await;
    }
    insert_usage_record(
        &mut connection,
        "usage-a1",
        "user-a",
        Some("bot-a"),
        600_000_000,
        5,
    )
    .await;
    insert_usage_record(
        &mut connection,
        "usage-a2",
        "user-a",
        Some("bot-a"),
        600_000_000,
        7,
    )
    .await;
    insert_usage_record(
        &mut connection,
        "usage-neg",
        "user-a",
        Some("bot-a"),
        -5,
        -7,
    )
    .await;
    insert_usage_record(&mut connection, "usage-nobot", "user-a", None, 9, 9).await;
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
         VALUES ('kept', 'Kept', 'hash', 1, 0)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO computers \
         (computer_id, owner_id, kind, workspace, name, sharing, is_space) \
         VALUES ('computer-kept', 'kept', 'local', '', 'Laptop', 'shared', 1)",
    )
    .execute(&mut connection)
    .await
    .unwrap();

    // Rewind to an authentic schema 67 Space: the schema 68 update policy and
    // the schema 69 usage-total objects are absent, while the schema 67
    // lookup indexes and every older baseline object stay in place.
    for statement in [
        "DROP INDEX runs_started_at",
        "DROP TABLE bot_usage_totals",
        "DROP TABLE bot_usage_cost_totals",
        "DROP TABLE bot_workspace_dir_reservations",
        "PRAGMA user_version = 68",
        "UPDATE meta SET value = '68' WHERE key = 'min_reader_version'",
    ] {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    for table in V69_TABLES {
        assert!(table_exists(&mut connection, table).await, "{table}");
    }
    for table in V70_TABLES {
        assert!(table_exists(&mut connection, table).await, "{table}");
    }
    assert!(index_exists(&mut connection, "runs_started_at").await);
    assert_usage_totals_shapes(&mut connection).await;
    assert_computer_update_policy_shape(&mut connection).await;
    let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts WHERE id = 'kept'")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(kept, 1, "upgrade preserves existing rows");

    let totals: (i64, i64, i64) = sqlx::query_as(
        "SELECT since_started_at, uncached_input_hi, uncached_input_lo \
         FROM bot_usage_totals WHERE bot_id = 'bot-a'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        totals,
        (50, 1, 200_000_000),
        "the remainder carry folds into the high word and since_started_at keeps the MIN"
    );
    let zero: (i64, i64, i64) = sqlx::query_as(
        "SELECT since_started_at, uncached_input_hi, uncached_input_lo \
         FROM bot_usage_totals WHERE bot_id = 'bot-zero'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        zero,
        (10, 0, 0),
        "a zero-token started Run still establishes since_started_at"
    );
    let saturated: (i64, i64) = sqlx::query_as(
        "SELECT uncached_input_hi, uncached_input_lo FROM bot_usage_totals \
         WHERE bot_id = 'bot-sat'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        saturated,
        (18_446_744_074, 0),
        "a total past u64::MAX clamps to the exact saturation high word"
    );
    let unstarted: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM bot_usage_totals WHERE bot_id = 'bot-unstarted'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(unstarted, 0, "an unstarted Run never contributes usage");

    let costs: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT total_cost_hi, total_cost_lo, cache_savings_hi, cache_savings_lo \
         FROM bot_usage_cost_totals WHERE acting_user_id = 'user-a' AND bot_id = 'bot-a'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        costs,
        (1, 200_000_000, 0, 12),
        "negative cost and savings clamp to zero exactly like the read path"
    );
    let no_bot: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM bot_usage_cost_totals WHERE bot_id IS NULL")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(no_bot, 0, "ledger rows without a Bot never aggregate");

    // A repeated open keeps the upgraded schema and the backfilled rows.
    migrate(&mut connection).await.unwrap();
    assert!(verify_current_reader(&mut connection).await.unwrap());
}

#[tokio::test]
async fn upgrades_a_schema_sixty_eight_database_to_seventy_and_backfills_usage_totals() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query(
        "INSERT INTO space_settings \
         (singleton, standing_work_paused, user_order_json, computer_order_json, \
          group_order_json, updated_seq) \
         VALUES ('default', 0, '[]', '[]', '[]', 1)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    insert_run(
        &mut connection,
        "run-b1",
        "bot-b",
        Some(200),
        [1_500_000_000, 2, 0, 0, 0, 0],
    )
    .await;
    insert_usage_record(
        &mut connection,
        "usage-b1",
        "user-b",
        Some("bot-b"),
        2_500_000_000,
        3,
    )
    .await;
    insert_usage_record(&mut connection, "usage-b2", "user-b", Some("bot-b"), 0, 0).await;

    // Rewind to an authentic schema 68 Space, which already has the update
    // policy column but none of the schema 69 objects.
    for statement in [
        "DROP INDEX runs_started_at",
        "DROP TABLE bot_usage_totals",
        "DROP TABLE bot_usage_cost_totals",
        "PRAGMA user_version = 68",
        "UPDATE meta SET value = '68' WHERE key = 'min_reader_version'",
    ] {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    for table in V69_TABLES {
        assert!(table_exists(&mut connection, table).await, "{table}");
    }
    assert_bot_workspace_dir_reservation_shape(&mut connection).await;
    assert!(index_exists(&mut connection, "runs_started_at").await);
    assert_usage_totals_shapes(&mut connection).await;
    assert_computer_update_policy_shape(&mut connection).await;
    let totals: (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT since_started_at, uncached_input_hi, uncached_input_lo, cache_read_hi, \
         cache_read_lo FROM bot_usage_totals WHERE bot_id = 'bot-b'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        totals,
        (200, 1, 500_000_000, 0, 2),
        "schema 68 rows backfill with normalized carry"
    );
    let costs: (i64, i64) = sqlx::query_as(
        "SELECT total_cost_hi, total_cost_lo FROM bot_usage_cost_totals \
         WHERE acting_user_id = 'user-b' AND bot_id = 'bot-b'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        costs,
        (2, 500_000_000),
        "schema 68 ledger rows backfill into cost totals"
    );

    migrate(&mut connection).await.unwrap();
    assert!(verify_current_reader(&mut connection).await.unwrap());
}

#[tokio::test]
async fn upgrades_a_schema_sixty_nine_database_to_seventy_with_unicode_folder_keys() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    for computer in ["computer-one", "computer-two"] {
        sqlx::query(
            "INSERT INTO computers \
             (computer_id, owner_id, kind, workspace, name, sharing, is_space) \
             VALUES (?, 'owner', 'local', '/tmp', 'Laptop', 'shared', 0)",
        )
        .bind(computer)
        .execute(&mut connection)
        .await
        .unwrap();
    }
    insert_bot_with_folder(&mut connection, "bot-live", "computer-one", Some("Über")).await;
    for (key, value) in [
        ("projection_seq", "7"),
        ("used_bot_workspace_dirs_complete_seq", "7"),
        ("used_bot_workspace_dirs", r#"["Über","über"]"#),
        (
            "used_bot_workspace_dirs_by_computer",
            r#"{"computer-one":["Über","über"],"computer-two":["über"]}"#,
        ),
        (
            "used_bot_workspace_dir_owners_by_computer",
            r#"{"computer-one":{"Über":"bot-live","über":"bot-live"},"computer-two":{"über":"bot-dead"}}"#,
        ),
    ] {
        sqlx::query(
            "INSERT INTO meta (key, value) VALUES (?, ?) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&mut connection)
        .await
        .unwrap();
    }
    sqlx::query("DROP TABLE bot_workspace_dir_reservations")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DELETE FROM meta WHERE key = 'workspace_dir_table_seq'")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 69")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '69' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    assert_bot_workspace_dir_reservation_shape(&mut connection).await;
    // Full Unicode lowercase collapses `"Über"` and `"über"` into one key;
    // the live Bot owns its folder on its Computer, and the deleted Bot's
    // tombstone keeps its recorded owner on the other Computer.
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT computer_id, folder_name, owner_bot_id \
         FROM bot_workspace_dir_reservations ORDER BY computer_id, folder_name",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            (
                "computer-one".to_owned(),
                "über".to_owned(),
                Some("bot-live".to_owned())
            ),
            (
                "computer-two".to_owned(),
                "über".to_owned(),
                Some("bot-dead".to_owned())
            ),
        ]
    );
    let table_seq: String =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'workspace_dir_table_seq'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(
        table_seq, "7",
        "the migration aligns workspace_dir_table_seq with projection_seq"
    );
    migrate(&mut connection).await.unwrap();
    assert!(verify_current_reader(&mut connection).await.unwrap());
}

#[tokio::test]
async fn upgrades_a_schema_sixty_nine_database_expands_legacy_flat_folders() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    for computer in ["computer-one", "computer-two"] {
        sqlx::query(
            "INSERT INTO computers \
             (computer_id, owner_id, kind, workspace, name, sharing, is_space) \
             VALUES (?, 'owner', 'local', '/tmp', 'Laptop', 'shared', 0)",
        )
        .bind(computer)
        .execute(&mut connection)
        .await
        .unwrap();
    }
    insert_bot_with_folder(&mut connection, "bot-live", "computer-one", Some("Alpha")).await;
    for (key, value) in [
        ("projection_seq", "9"),
        ("used_bot_workspace_dirs", r#"["Über"]"#),
    ] {
        sqlx::query(
            "INSERT INTO meta (key, value) VALUES (?, ?) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&mut connection)
        .await
        .unwrap();
    }
    // A legacy record with no completeness watermark or per-Computer maps.
    sqlx::query("DROP TABLE bot_workspace_dir_reservations")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DELETE FROM meta WHERE key = 'workspace_dir_table_seq'")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 69")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '69' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();

    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT computer_id, folder_name, owner_bot_id \
         FROM bot_workspace_dir_reservations ORDER BY computer_id, folder_name",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            (
                "computer-one".to_owned(),
                "alpha".to_owned(),
                Some("bot-live".to_owned())
            ),
            ("computer-one".to_owned(), "über".to_owned(), None),
            (
                "computer-two".to_owned(),
                "alpha".to_owned(),
                Some("bot-live".to_owned())
            ),
            ("computer-two".to_owned(), "über".to_owned(), None),
        ],
        "missing completeness expands the legacy flat name and live Bot folder over every existing Computer"
    );
    let table_seq: String =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'workspace_dir_table_seq'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(table_seq, "9");
}

#[tokio::test]
async fn refuses_a_schema_older_than_the_supported_baseline() {
    assert_eq!(OLDEST_SUPPORTED, 68);
    for version in [1_i64, 42, OLDEST_SUPPORTED - 1] {
        let mut connection = connection().await;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {version}"
        )))
        .execute(&mut connection)
        .await
        .unwrap();

        let error = migrate(&mut connection).await.unwrap_err();

        assert!(
            matches!(&error, SchemaError::Database(message)
                if message.contains(&format!("unsupported SQLite Space schema version {version}"))),
            "{error}"
        );
        assert_eq!(user_version(&mut connection).await, version);
    }
}

#[tokio::test]
async fn a_current_schema_without_a_reader_gate_records_it() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query("DELETE FROM meta WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    assert!(!verify_current_reader(&mut connection).await.unwrap());
    migrate(&mut connection).await.unwrap();

    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    assert!(verify_current_reader(&mut connection).await.unwrap());
}

#[tokio::test]
async fn current_schema_requires_auxiliary_catalog_and_refuses_damaged_opens() {
    // A healthy current schema opens read-only and is idempotent.
    let mut current = connection().await;
    migrate(&mut current).await.unwrap();
    assert!(verify_current_reader(&mut current).await.unwrap());
    migrate(&mut current).await.unwrap();
    assert_eq!(user_version(&mut current).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut current).await, SCHEMA_VERSION);

    // Missing non-projection tables, columns, or repair indexes are refused by
    // both the read-only verification and migrate instead of opening trust.
    for (needle, statement) in [
        ("digest_watermarks", "DROP TABLE digest_watermarks"),
        ("p2p_peers", "DROP TABLE p2p_peers"),
        ("user_locales", "DROP TABLE user_locales"),
        ("library_pins", "DROP TABLE library_pins"),
        ("approval_exceptions", "DROP TABLE approval_exceptions"),
        ("labs_overrides", "DROP TABLE labs_overrides"),
        (
            "library_pins.pinned_at",
            "ALTER TABLE library_pins DROP COLUMN pinned_at",
        ),
        (
            "approval_exceptions.effect",
            "ALTER TABLE approval_exceptions DROP COLUMN effect",
        ),
        (
            "labs_overrides.updated_seq",
            "ALTER TABLE labs_overrides DROP COLUMN updated_seq",
        ),
        (
            "channel_missed_notices.kind",
            "ALTER TABLE channel_missed_notices DROP COLUMN kind",
        ),
        (
            "runs.finished_at",
            "ALTER TABLE runs DROP COLUMN finished_at",
        ),
        ("runs_active_bot_chat", "DROP INDEX runs_active_bot_chat"),
        ("p2p_peers_session", "DROP INDEX p2p_peers_session"),
        ("p2p_peers_computer", "DROP INDEX p2p_peers_computer"),
        ("approvals_bot", "DROP INDEX approvals_bot"),
        ("compactions_bot", "DROP INDEX compactions_bot"),
        ("library_pins_item", "DROP INDEX library_pins_item"),
        ("library_pins_scope", "DROP INDEX library_pins_scope"),
        (
            "background_processes_owner_key",
            "DROP INDEX background_processes_owner_key",
        ),
        ("p2p_peers_owner", "DROP INDEX p2p_peers_owner"),
        (
            "usage_records_bot_created",
            "DROP INDEX usage_records_bot_created",
        ),
        (
            "p2p_peers.device_name",
            "ALTER TABLE p2p_peers DROP COLUMN device_name",
        ),
        (
            "bot_template_links_token",
            "DROP INDEX bot_template_links_token",
        ),
        (
            "bots.starter_prompts_json",
            "ALTER TABLE bots DROP COLUMN starter_prompts_json",
        ),
        (
            "space_settings.web_search_json",
            "ALTER TABLE space_settings DROP COLUMN web_search_json",
        ),
        (
            "user_preferences.web_search_json",
            "ALTER TABLE user_preferences DROP COLUMN web_search_json",
        ),
        (
            "runs.usage_web_search_requests",
            "ALTER TABLE runs DROP COLUMN usage_web_search_requests",
        ),
        (
            "usage_records.web_search_requests",
            "ALTER TABLE usage_records DROP COLUMN web_search_requests",
        ),
        (
            "computers.update_policy",
            "ALTER TABLE computers DROP COLUMN update_policy",
        ),
        (
            "page_public_links_token",
            "DROP INDEX page_public_links_token",
        ),
        (
            "usage_records_idempotency",
            "DROP INDEX usage_records_idempotency",
        ),
        (
            "compute_usage_idempotency",
            "DROP INDEX compute_usage_idempotency",
        ),
        (
            "channel_connections_user_kind",
            "DROP INDEX channel_connections_user_kind",
        ),
        (
            "channel_approval_tags_tag",
            "DROP INDEX channel_approval_tags_tag",
        ),
        (
            "run_actions.computer_id",
            "ALTER TABLE run_actions DROP COLUMN computer_id",
        ),
        ("runs.tainted", "ALTER TABLE runs DROP COLUMN tainted"),
        (
            "standing_firings.seq",
            "ALTER TABLE standing_firings DROP COLUMN seq",
        ),
        (
            "questions.call_index",
            "ALTER TABLE questions DROP COLUMN call_index",
        ),
        (
            "questions.answer_app_context_seq",
            "ALTER TABLE questions DROP COLUMN answer_app_context_seq",
        ),
        (
            "questions.answer_app_context_json",
            "ALTER TABLE questions DROP COLUMN answer_app_context_json",
        ),
        (
            "messages.automation_json",
            "ALTER TABLE messages DROP COLUMN automation_json",
        ),
    ] {
        let mut opened = connection().await;
        migrate(&mut opened).await.unwrap();
        sqlx::query(statement).execute(&mut opened).await.unwrap();

        let error = verify_current_reader(&mut opened).await.unwrap_err();
        assert!(
            error.to_string().contains(needle)
                && error
                    .to_string()
                    .contains("missing required auxiliary objects"),
            "{needle}: {error}"
        );
        let error = migrate(&mut opened).await.unwrap_err();
        assert!(error.to_string().contains(needle), "{needle}: {error}");
        assert_eq!(user_version(&mut opened).await, SCHEMA_VERSION);
        assert_eq!(min_reader_version(&mut opened).await, SCHEMA_VERSION);
    }

    // A missing reader gate is not recorded over a damaged current schema.
    let mut opened = connection().await;
    migrate(&mut opened).await.unwrap();
    sqlx::query("DROP TABLE digest_watermarks")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("DELETE FROM meta WHERE key = 'min_reader_version'")
        .execute(&mut opened)
        .await
        .unwrap();
    let error = migrate(&mut opened).await.unwrap_err();
    assert!(error.to_string().contains("digest_watermarks"), "{error}");
    let reader_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM meta WHERE key = 'min_reader_version'")
            .fetch_one(&mut opened)
            .await
            .unwrap();
    assert_eq!(
        reader_rows, 0,
        "a refused migrate must not record the current reader gate"
    );

    // An upgrade that would advance a schema 68 database with a missing
    // baseline table is rolled back instead of committing schema 69/70 over
    // damage.
    let mut opened = connection().await;
    migrate(&mut opened).await.unwrap();
    sqlx::query("DROP TABLE user_locales")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("DROP INDEX runs_started_at")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("DROP TABLE bot_usage_totals")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("DROP TABLE bot_usage_cost_totals")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("DROP TABLE bot_workspace_dir_reservations")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 68")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '68' WHERE key = 'min_reader_version'")
        .execute(&mut opened)
        .await
        .unwrap();
    let error = migrate(&mut opened).await.unwrap_err();
    assert!(error.to_string().contains("user_locales"), "{error}");
    assert_eq!(user_version(&mut opened).await, 68);
    assert_eq!(min_reader_version(&mut opened).await, 68);
    assert!(
        table_exists(&mut opened, "p2p_peers").await,
        "the rolled-back upgrade keeps the schema 64 baseline table"
    );
    assert!(
        table_exists(&mut opened, "bot_template_links").await,
        "the rolled-back upgrade keeps the schema 65 baseline table"
    );
    let bot_columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('bots')")
        .fetch_all(&mut opened)
        .await
        .unwrap();
    assert!(
        bot_columns
            .iter()
            .any(|name| name == "starter_prompts_json"),
        "the rolled-back upgrade keeps the schema 65 baseline column"
    );
    let settings_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('space_settings')")
            .fetch_all(&mut opened)
            .await
            .unwrap();
    assert!(
        settings_columns
            .iter()
            .any(|name| name == "web_search_json"),
        "the rolled-back upgrade keeps the schema 66 baseline column"
    );
    assert!(
        index_exists(&mut opened, "approvals_bot").await,
        "the rolled-back upgrade keeps the schema 67 baseline index"
    );
    assert!(
        !table_exists(&mut opened, "bot_usage_totals").await,
        "the rolled-back upgrade must not keep the additive schema 69 table"
    );
    assert!(
        !table_exists(&mut opened, "bot_workspace_dir_reservations").await,
        "the rolled-back upgrade must not keep the additive schema 70 table"
    );

    // Projection tables are not part of the auxiliary catalog: a missing
    // projection table is handled by the projection layer's missing_core check,
    // not by migrate.
    for table in [
        "questions",
        "file_scopes",
        "page_public_links",
        "bot_template_links",
        "bot_usage_totals",
        "bot_usage_cost_totals",
        "bot_workspace_dir_reservations",
    ] {
        let mut opened = connection().await;
        migrate(&mut opened).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&mut opened)
            .await
            .unwrap();
        migrate(&mut opened).await.unwrap();
        assert!(verify_current_reader(&mut opened).await.unwrap());
    }
}

#[tokio::test]
async fn required_auxiliary_catalog_matches_the_fresh_schema_and_old_repairs() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();

    // Every static index in the folded schema 67 baseline and the additive
    // schema 68/69 steps must be in the required catalog (and no stale entry
    // may remain), so adding an index to the baseline DDL without extending the
    // catalog fails this test.
    let actual_indexes: Vec<(String, String)> = sqlx::query_as(
        "SELECT name, tbl_name FROM sqlite_master \
         WHERE type = 'index' AND sql IS NOT NULL AND name NOT LIKE 'sqlite_%' \
         ORDER BY name",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    let baseline_statements = BASELINE_V68_STATEMENTS
        .iter()
        .copied()
        .chain(VERSION_SIXTY_EIGHT_STATEMENTS.iter().copied())
        .chain(VERSION_SIXTY_NINE_STATEMENTS.iter().copied());
    let mut baseline_indexes = BTreeSet::new();
    for statement in baseline_statements {
        let lower = statement.to_ascii_lowercase();
        let rest = lower
            .strip_prefix("create index ")
            .or_else(|| lower.strip_prefix("create unique index "));
        let Some(rest) = rest else {
            continue;
        };
        let rest = rest.strip_prefix("if not exists ").unwrap_or(rest);
        let name = rest.split_whitespace().next().unwrap_or_default();
        assert!(!name.is_empty(), "unparsable index DDL: {statement}");
        baseline_indexes.insert(name.to_owned());
    }
    let actual_names: BTreeSet<String> = actual_indexes
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    let required_names: BTreeSet<String> = REQUIRED_AUXILIARY_INDEXES
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    assert_eq!(
        baseline_indexes, actual_names,
        "every baseline index DDL must materialize on a fresh schema"
    );
    assert_eq!(
        actual_names, required_names,
        "the required catalog must cover every baseline and schema 67/68 static index"
    );
    for (name, table) in &actual_indexes {
        let required_table = REQUIRED_AUXILIARY_INDEXES
            .iter()
            .find(|(required, _)| required == name)
            .map(|(_, table)| *table)
            .expect("the required catalog covers every fresh index");
        assert_eq!(
            table, required_table,
            "required catalog owner table mismatch for {name}"
        );
    }

    // Every listed requirement must exist on a fresh schema (catches typos or
    // stale names) and the old ensure_v37_columns repair columns must all be
    // represented in the required column catalog.
    for table in REQUIRED_AUXILIARY_TABLES {
        assert!(table_exists(&mut connection, table).await, "{table}");
    }
    for (table, columns) in REQUIRED_AUXILIARY_COLUMNS {
        let present: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT name FROM pragma_table_info('{table}')"
        )))
        .fetch_all(&mut connection)
        .await
        .unwrap();
        for column in *columns {
            assert!(
                present.iter().any(|name| name == column),
                "required column {table}.{column} is absent from the fresh schema"
            );
        }
    }
    for (table, column) in [
        ("runs", "subagent"),
        ("runs", "subagent_title"),
        ("runs", "subagent_parent"),
        ("runs", "input"),
        ("runs", "result"),
        ("runs", "delivered"),
        ("runs", "standing_command"),
        ("runs", "standing_interval"),
        ("runs", "standing_generation"),
        ("runs", "standing_manual"),
        ("runs", "tainted"),
        ("runs", "finished_at"),
        ("run_actions", "computer_id"),
        ("run_actions", "screenshot_generation"),
        ("standing_firings", "seq"),
        ("messages", "automation_json"),
        ("messages", "bot_id"),
        ("messages", "files_json"),
        ("questions", "call_index"),
        ("questions", "answer_app_context_seq"),
        ("questions", "answer_app_context_json"),
        ("commands", "created_at"),
    ] {
        assert!(
            REQUIRED_AUXILIARY_COLUMNS
                .iter()
                .any(|(required_table, columns)| *required_table == table
                    && columns.contains(&column)),
            "old ensure repair column {table}.{column} is missing from the required catalog"
        );
    }
    assert!(
        REQUIRED_AUXILIARY_COLUMNS
            .iter()
            .any(|(table, columns)| *table == "bots" && columns.contains(&"starter_prompts_json")),
        "bots.starter_prompts_json is missing from the required column catalog"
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

    let error = migrate(&mut connection).await.unwrap_err();

    assert!(matches!(
        error,
        SchemaError::TooNew { found, supported } if found == newer && supported == SCHEMA_VERSION
    ));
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
async fn a_newer_min_reader_version_refuses_a_current_schema() {
    let mut connection = connection_with_versions(SCHEMA_VERSION, SCHEMA_VERSION + 1).await;

    let refused = migrate(&mut connection).await.unwrap_err();

    assert!(matches!(
        refused,
        SchemaError::ReaderTooNew { found, supported }
            if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION
    ));
}

#[tokio::test]
async fn a_newer_schema_is_refused_before_the_reader_policy() {
    for minimum in [SCHEMA_VERSION - 1, SCHEMA_VERSION + 1] {
        let mut connection = connection_with_versions(SCHEMA_VERSION + 1, minimum).await;

        let refused = migrate(&mut connection).await.unwrap_err();

        assert!(matches!(
            refused,
            SchemaError::TooNew { found, supported }
                if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION
        ));
    }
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
