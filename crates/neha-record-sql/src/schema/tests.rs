use super::{
    BASELINE_V69_STATEMENTS, MIGRATIONS, REQUIRED_AUXILIARY_COLUMNS, REQUIRED_AUXILIARY_INDEXES,
    REQUIRED_AUXILIARY_TABLES, RETIRED_V39_TABLES, SCHEMA_VERSION, SchemaError, V37_TABLES,
    V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES, V42_TABLES, V44_TABLES, V45_TABLES, V50_TABLES,
    V51_TABLES, V52_TABLES, V56_TABLES, V58_TABLES, V59_TABLES, V60_TABLES, V61_TABLES, V63_TABLES,
    V64_TABLES, V65_TABLES, V69_TABLES, V70_TABLES, V74_TABLES, V76_TABLES, V77_TABLES, V83_TABLES,
    build_schema_version, migrate, parse_schema_build_label, schema_build_label,
    verify_current_reader,
};
use std::collections::BTreeSet;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::time::Timestamp;
use serde_json::json;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, SqliteConnection};

const OLDEST_SUPPORTED: i64 = super::OLDEST_SUPPORTED_SCHEMA_VERSION;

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
async fn a_fresh_database_creates_the_schema_sixty_nine_baseline_and_additive_objects() {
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
        .chain(V74_TABLES)
        .chain(V76_TABLES)
        .chain(V77_TABLES)
        .chain(V83_TABLES)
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
    assert!(index_exists(&mut connection, "memory_tombstones_scope_seq").await);
    assert!(index_exists(&mut connection, "run_steers_seq").await);
    assert!(index_exists(&mut connection, "runs_queued_at").await);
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
    assert_command_actor_shape(&mut connection).await;
    assert_workspace_archive_upload_shape(&mut connection).await;
    assert_bots_starter_prompts_shape(&mut connection).await;
    assert_web_search_shapes(&mut connection).await;
    assert_computer_update_policy_shape(&mut connection).await;
    assert_computer_app_policy_shape(&mut connection).await;
    assert_usage_totals_shapes(&mut connection).await;
    assert_background_conversation_shape(&mut connection).await;
    assert_event_fact_shapes(&mut connection).await;
    assert_work_plan_shapes(&mut connection).await;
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
        ("space_settings", "limits_json", "TEXT", 0, None),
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
    assert_eq!(
        position,
        columns.len() - 3,
        "only the schema 82 application policy columns follow update_policy"
    );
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

/// Schema 81 adds the application grant list and foreground policy last,
/// both nullable with no default: old rows read as no grants and ask first.
async fn assert_computer_app_policy_shape(connection: &mut SqliteConnection) {
    let columns = computer_columns(connection).await;
    let tail: Vec<&str> = columns[columns.len() - 2..]
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(
        tail,
        ["app_grants_json", "require_foreground_consent"],
        "the schema 82 application policy columns are added last"
    );
    for (column, data_type) in [
        ("app_grants_json", "TEXT"),
        ("require_foreground_consent", "INTEGER"),
    ] {
        let shape: (String, i64, Option<String>) = sqlx::query_as(
            "SELECT type, \"notnull\", dflt_value FROM pragma_table_info('computers') \
             WHERE name = ?",
        )
        .bind(column)
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(
            shape,
            (data_type.to_owned(), 0, None),
            "computers.{column} is nullable {data_type} with no default"
        );
    }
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

/// Schema 71 adds the three nullable coding-conversation columns, and Schema 75
/// adds `origin_run_id` (nullable TEXT) and `externally_tainted` (INTEGER NOT NULL DEFAULT 0).
async fn assert_background_conversation_shape(connection: &mut SqliteConnection) {
    let columns = table_columns(connection, "background_processes").await;
    for column in [
        "origin_run_id",
        "agent_tool",
        "agent_session_id",
        "conversation_snapshot",
    ] {
        assert!(
            columns
                .iter()
                .any(|(name, data_type, not_null, default, _)| name == column
                    && data_type == "TEXT"
                    && *not_null == 0
                    && default.is_none()),
            "background_processes.{column} must be a nullable TEXT column: {columns:?}"
        );
    }
    assert!(
        columns.iter().any(
            |(name, data_type, not_null, default, _)| name == "externally_tainted"
                && data_type == "INTEGER"
                && *not_null == 1
                && default.as_deref() == Some("0")
        ),
        "background_processes.externally_tainted must be an INTEGER NOT NULL DEFAULT 0 column: {columns:?}"
    );
}

async fn assert_event_fact_shapes(connection: &mut SqliteConnection) {
    let tasks = table_columns(connection, "tasks").await;
    for (column, data_type) in [("external_taint", "INTEGER"), ("origin_message_id", "TEXT")] {
        assert!(
            tasks.iter().any(|(name, kind, not_null, default, _)| {
                name == column && kind == data_type && *not_null == 0 && default.is_none()
            }),
            "tasks.{column} must be a nullable {data_type} column: {tasks:?}"
        );
    }
    let runs = table_columns(connection, "runs").await;
    for (column, data_type) in [
        ("origin_automation_id", "TEXT"),
        ("queued_at", "BIGINT"),
        ("locale", "TEXT"),
    ] {
        assert!(
            runs.iter().any(|(name, kind, not_null, default, _)| {
                name == column && kind == data_type && *not_null == 0 && default.is_none()
            }),
            "runs.{column} must be a nullable {data_type} column: {runs:?}"
        );
    }
    let steers = table_columns(connection, "run_steers").await;
    assert_eq!(
        steers
            .iter()
            .map(|(name, data_type, not_null, default, pk)| {
                (
                    name.as_str(),
                    data_type.as_str(),
                    *not_null,
                    default.as_deref(),
                    *pk,
                )
            })
            .collect::<Vec<_>>(),
        vec![
            ("run_id", "TEXT", 1, None, 1),
            ("message_id", "TEXT", 1, None, 2),
            ("seq", "BIGINT", 1, None, 0),
        ],
        "run_steers keys (run_id, message_id) with a required event sequence"
    );
}

/// Removes the additive schema 78 object so a fresh database simulates a
/// schema 77 source before a migration test.
/// Removes the additive schema 81 objects so a fresh database simulates a
/// schema 80 source before a migration test.
/// Schema 87 adds the nullable work progress columns on Threads and 1:1
/// Chats.
async fn assert_work_plan_shapes(connection: &mut SqliteConnection) {
    for (table, columns) in [
        (
            "threads",
            [
                ("plan_json", "TEXT"),
                ("plan_updated_at", "BIGINT"),
                ("plan_updated_by", "TEXT"),
            ]
            .as_slice(),
        ),
        (
            "chats",
            [
                ("work_plan_json", "TEXT"),
                ("work_plan_updated_at", "BIGINT"),
            ]
            .as_slice(),
        ),
    ] {
        let present = table_columns(connection, table).await;
        for (column, data_type) in columns {
            assert!(
                present.iter().any(|(name, kind, not_null, default, _)| {
                    name == column && kind == data_type && *not_null == 0 && default.is_none()
                }),
                "{table}.{column} must be a nullable {data_type} column: {present:?}"
            );
        }
    }
}

/// Removes the additive schema 87 work progress columns so a fresh database
/// simulates a schema 86 source before a migration test.
async fn drop_schema_87_objects(connection: &mut SqliteConnection) {
    for (table, column) in [
        ("threads", "plan_json"),
        ("threads", "plan_updated_at"),
        ("threads", "plan_updated_by"),
        ("chats", "work_plan_json"),
        ("chats", "work_plan_updated_at"),
    ] {
        let columns = table_columns(connection, table).await;
        if columns.iter().any(|(name, ..)| name == column) {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {table} DROP COLUMN {column}"
            )))
            .execute(&mut *connection)
            .await
            .unwrap();
        }
    }
}

async fn drop_schema_81_objects(connection: &mut SqliteConnection) {
    let columns = table_columns(connection, "tasks").await;
    for column in ["state_reason", "state_history_json"] {
        if columns.iter().any(|(name, ..)| name == column) {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE tasks DROP COLUMN {column}"
            )))
            .execute(&mut *connection)
            .await
            .unwrap();
        }
    }
}

/// Removes the additive schema 78 object so a fresh database simulates a
/// schema 77 source before a migration test.
async fn drop_schema_78_objects(connection: &mut SqliteConnection) {
    drop_schema_82_objects(connection).await;
    sqlx::query("ALTER TABLE commands DROP COLUMN actor_id")
        .execute(&mut *connection)
        .await
        .unwrap();
}

/// Removes the additive schema 79 object so a fresh database simulates a
/// schema 78 source before a migration test.
async fn drop_schema_79_objects(connection: &mut SqliteConnection) {
    drop_schema_82_objects(connection).await;
    sqlx::query("ALTER TABLE computer_workspace_archives DROP COLUMN multipart_upload_id")
        .execute(&mut *connection)
        .await
        .unwrap();
}

/// Removes the additive schema 80 object so a fresh database simulates a
/// schema 79 source before a migration test.
async fn drop_schema_80_objects(connection: &mut SqliteConnection) {
    drop_schema_82_objects(connection).await;
    sqlx::query("ALTER TABLE space_settings DROP COLUMN limits_json")
        .execute(&mut *connection)
        .await
        .unwrap();
}

/// Removes the additive schema 83 table so a fresh database simulates a
/// schema 82 source before a migration test.
async fn drop_schema_83_objects(connection: &mut SqliteConnection) {
    sqlx::query("DROP TABLE IF EXISTS deferred_wakes")
        .execute(&mut *connection)
        .await
        .unwrap();
}

/// Removes the additive schema 84 archive columns and indexes (and the newer
/// schema 87 work progress columns) so a fresh database simulates a schema 83
/// source before a migration test.
async fn drop_schema_84_objects(connection: &mut SqliteConnection) {
    drop_schema_87_objects(connection).await;
    for index in ["threads_group_archived_activity", "tasks_group_archived"] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX IF EXISTS {index}")))
            .execute(&mut *connection)
            .await
            .unwrap();
    }
    for (table, column) in [
        ("threads", "archived_at"),
        ("tasks", "archived_at"),
        ("tasks", "state_changed_at"),
    ] {
        let columns = table_columns(connection, table).await;
        if columns.iter().any(|(name, ..)| name == column) {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {table} DROP COLUMN {column}"
            )))
            .execute(&mut *connection)
            .await
            .unwrap();
        }
    }
}

/// Removes the additive schema 86 per-member MCP OAuth client column so a fresh
/// database simulates a schema 85 source before a migration test.
async fn drop_schema_86_objects(connection: &mut SqliteConnection) {
    let columns = table_columns(connection, "mcps").await;
    if columns
        .iter()
        .any(|(name, ..)| name == "user_oauth_clients_json")
    {
        sqlx::query("ALTER TABLE mcps DROP COLUMN user_oauth_clients_json")
            .execute(&mut *connection)
            .await
            .unwrap();
    }
}

/// Removes the additive schema 82 application policy columns (and the newer
/// schema 83/84/86/87 rollout objects) so a fresh database simulates a schema
/// 81 source before a migration test.
async fn drop_schema_82_columns(connection: &mut SqliteConnection) {
    drop_schema_86_objects(connection).await;
    drop_schema_83_objects(connection).await;
    drop_schema_84_objects(connection).await;
    let columns = table_columns(connection, "computers").await;
    for column in ["app_grants_json", "require_foreground_consent"] {
        if columns.iter().any(|(name, ..)| name == column) {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE computers DROP COLUMN {column}"
            )))
            .execute(&mut *connection)
            .await
            .unwrap();
        }
    }
}

/// Removes the additive schema 82 and 81 objects so a fresh database simulates
/// a schema 80 source before a migration test.
async fn drop_schema_82_objects(connection: &mut SqliteConnection) {
    drop_schema_82_columns(connection).await;
    drop_schema_81_objects(connection).await;
}

/// Removes the additive schema 77 objects so a fresh database simulates a
/// schema 76 source before a migration test.
async fn drop_schema_77_objects(connection: &mut SqliteConnection) {
    drop_schema_82_objects(connection).await;
    for statement in [
        "DROP TABLE run_steers",
        "ALTER TABLE tasks DROP COLUMN external_taint",
        "ALTER TABLE tasks DROP COLUMN origin_message_id",
        "DROP INDEX runs_queued_at",
        "ALTER TABLE runs DROP COLUMN origin_automation_id",
        "ALTER TABLE runs DROP COLUMN queued_at",
        "ALTER TABLE runs DROP COLUMN locale",
    ] {
        sqlx::query(statement)
            .execute(&mut *connection)
            .await
            .unwrap();
    }
}

async fn insert_event(
    connection: &mut SqliteConnection,
    seq: i64,
    at: i64,
    kind: EventKind,
    author: Author,
    acting: Option<Id>,
    data: serde_json::Value,
) {
    let mut draft = EventDraft::new(kind, author, data);
    if let Some(acting) = acting {
        draft = draft.acting(acting);
    }
    draft.validate().expect("test event validates");
    sqlx::query(
        "INSERT INTO events \
         (seq, kind, class, version, at, author, acting, command, data) \
         VALUES (?, ?, ?, ?, ?, ?, ?, NULL, ?)",
    )
    .bind(seq)
    .bind(draft.kind.as_str())
    .bind(draft.kind.class().as_str())
    .bind(i64::from(draft.version))
    .bind(at)
    .bind(serde_json::to_string(&draft.author).unwrap())
    .bind(draft.acting.map(|id| id.to_string()))
    .bind(draft.data.to_string())
    .execute(&mut *connection)
    .await
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
async fn insert_run_fact_row(
    connection: &mut SqliteConnection,
    run: Id,
    bot: Id,
    chat: Id,
    owner: Id,
    origin: &str,
    quiet: bool,
    automation: Option<Id>,
    parent: Option<Id>,
    status: &str,
    seq: i64,
    usage_seq: i64,
    finished_at: Option<i64>,
) {
    sqlx::query(
        "INSERT INTO runs \
         (run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
          standing_work_id, subagent_parent, status, seq, usage_seq, cwd_writable, \
          usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
          usage_reasoning, steps_json, plan_json, finished_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, 0, 0, 0, 0, '[]', '[]', ?)",
    )
    .bind(run.to_string())
    .bind(chat.to_string())
    .bind(bot.to_string())
    .bind(owner.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(origin)
    .bind(i64::from(quiet))
    .bind(automation.map(|id| id.to_string()))
    .bind(parent.map(|id| id.to_string()))
    .bind(status)
    .bind(seq)
    .bind(usage_seq)
    .bind(finished_at)
    .execute(&mut *connection)
    .await
    .unwrap();
}

async fn insert_task_fact_row(
    connection: &mut SqliteConnection,
    task: Id,
    group: Id,
    root: Id,
    owner: Id,
) {
    sqlx::query(
        "INSERT INTO tasks \
         (task_id, group_id, root_message_id, thread_id, owner_id, state, created, \
          changed_seq, tags_json, needs_json) \
         VALUES (?, ?, ?, ?, ?, 'ready', 0, 0, '[]', '[]')",
    )
    .bind(task.to_string())
    .bind(group.to_string())
    .bind(root.to_string())
    .bind(root.to_string())
    .bind(owner.to_string())
    .execute(&mut *connection)
    .await
    .unwrap();
}

async fn insert_standing_work_fact_row(
    connection: &mut SqliteConnection,
    work: Id,
    bot: Id,
    chat: Id,
    creator: Id,
    prompt_author: Option<Id>,
    trigger_json: &str,
) {
    sqlx::query(
        "INSERT INTO standing_works \
         (work_id, bot_id, conversation_id, creator_id, name, trigger_json, prompt, \
          prompt_author_id, time_zone, paused, done, failures, seq, trigger_generation) \
         VALUES (?, ?, ?, ?, 'test', ?, 'prompt', ?, 'UTC', 0, 0, 0, 0, 0)",
    )
    .bind(work.to_string())
    .bind(bot.to_string())
    .bind(chat.to_string())
    .bind(creator.to_string())
    .bind(trigger_json)
    .bind(prompt_author.map(|id| id.to_string()))
    .execute(&mut *connection)
    .await
    .unwrap();
}

async fn run_event_fact_backfills(connection: &mut SqliteConnection) {
    let mut transaction = connection.begin().await.unwrap();
    {
        let mut exec = crate::db::DbExec::Sqlite(&mut transaction);
        crate::projection::backfill_event_facts(&mut exec)
            .await
            .unwrap();
        crate::projection::backfill_run_steers(&mut exec)
            .await
            .unwrap();
    }
    transaction.commit().await.unwrap();
}

type RunFactRow = (Option<i64>, Option<String>, Option<String>, Option<i64>);

async fn read_event_fact_state(
    connection: &mut SqliteConnection,
    task: Id,
    run: Id,
    refill_run: Id,
    work: Id,
) -> (
    (Option<i64>, Option<String>),
    RunFactRow,
    RunFactRow,
    Option<String>,
    Vec<(String, String, i64)>,
) {
    let task_facts: (Option<i64>, Option<String>) =
        sqlx::query_as("SELECT external_taint, origin_message_id FROM tasks WHERE task_id = ?")
            .bind(task.to_string())
            .fetch_one(&mut *connection)
            .await
            .unwrap();
    let run_facts: RunFactRow = sqlx::query_as(
        "SELECT queued_at, locale, origin_automation_id, finished_at \
         FROM runs WHERE run_id = ?",
    )
    .bind(run.to_string())
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    let refill_facts: RunFactRow = sqlx::query_as(
        "SELECT queued_at, locale, origin_automation_id, finished_at \
         FROM runs WHERE run_id = ?",
    )
    .bind(refill_run.to_string())
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    let author: Option<String> =
        sqlx::query_scalar("SELECT prompt_author_id FROM standing_works WHERE work_id = ?")
            .bind(work.to_string())
            .fetch_one(&mut *connection)
            .await
            .unwrap();
    let steers: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT run_id, message_id, seq FROM run_steers ORDER BY run_id, message_id",
    )
    .fetch_all(&mut *connection)
    .await
    .unwrap();
    (task_facts, run_facts, refill_facts, author, steers)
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
async fn upgrades_a_schema_sixty_nine_database_to_seventy_one_with_unicode_folder_keys() {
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
        ("last_seq", "7"),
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
    for column in [
        "origin_run_id",
        "externally_tainted",
        "agent_tool",
        "agent_session_id",
        "conversation_snapshot",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE background_processes DROP COLUMN {column}"
        )))
        .execute(&mut connection)
        .await
        .unwrap();
    }
    sqlx::query("ALTER TABLE messages DROP COLUMN source_channel")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE tasks DROP COLUMN title")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE groups DROP COLUMN archived")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DELETE FROM meta WHERE key = 'workspace_dir_table_seq'")
        .execute(&mut connection)
        .await
        .unwrap();
    drop_schema_77_objects(&mut connection).await;
    drop_schema_79_objects(&mut connection).await;
    drop_schema_80_objects(&mut connection).await;
    drop_schema_82_objects(&mut connection).await;
    drop_schema_78_objects(&mut connection).await;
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
    assert_background_conversation_shape(&mut connection).await;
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
        "the migration aligns workspace_dir_table_seq with last_seq"
    );
    migrate(&mut connection).await.unwrap();
    assert!(verify_current_reader(&mut connection).await.unwrap());
}

#[tokio::test]
async fn upgrades_a_schema_sixty_nine_database_expands_legacy_flat_folders_and_adds_conversation_columns()
 {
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
        ("last_seq", "9"),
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
    drop_schema_77_objects(&mut connection).await;
    drop_schema_79_objects(&mut connection).await;
    drop_schema_80_objects(&mut connection).await;
    drop_schema_82_objects(&mut connection).await;
    drop_schema_78_objects(&mut connection).await;
    sqlx::query("DROP TABLE bot_workspace_dir_reservations")
        .execute(&mut connection)
        .await
        .unwrap();
    for column in [
        "origin_run_id",
        "externally_tainted",
        "agent_tool",
        "agent_session_id",
        "conversation_snapshot",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE background_processes DROP COLUMN {column}"
        )))
        .execute(&mut connection)
        .await
        .unwrap();
    }
    sqlx::query("ALTER TABLE messages DROP COLUMN source_channel")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE tasks DROP COLUMN title")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE groups DROP COLUMN archived")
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
    assert_background_conversation_shape(&mut connection).await;
}

#[tokio::test]
async fn refuses_a_schema_older_than_the_supported_baseline() {
    assert_eq!(OLDEST_SUPPORTED, 69);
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
        ("read_watermarks", "DROP TABLE read_watermarks"),
        (
            "memory_tombstones_scope_seq",
            "DROP INDEX memory_tombstones_scope_seq",
        ),
        ("run_steers_seq", "DROP INDEX run_steers_seq"),
        ("runs_queued_at", "DROP INDEX runs_queued_at"),
        (
            "commands.actor_id",
            "ALTER TABLE commands DROP COLUMN actor_id",
        ),
        (
            "computer_workspace_archives.multipart_upload_id",
            "ALTER TABLE computer_workspace_archives DROP COLUMN multipart_upload_id",
        ),
        (
            "mcps.user_oauth_clients_json",
            "ALTER TABLE mcps DROP COLUMN user_oauth_clients_json",
        ),
        (
            "threads.plan_json",
            "ALTER TABLE threads DROP COLUMN plan_json",
        ),
        (
            "threads.plan_updated_at",
            "ALTER TABLE threads DROP COLUMN plan_updated_at",
        ),
        (
            "threads.plan_updated_by",
            "ALTER TABLE threads DROP COLUMN plan_updated_by",
        ),
        (
            "chats.work_plan_json",
            "ALTER TABLE chats DROP COLUMN work_plan_json",
        ),
        (
            "chats.work_plan_updated_at",
            "ALTER TABLE chats DROP COLUMN work_plan_updated_at",
        ),
        (
            "tasks.external_taint",
            "ALTER TABLE tasks DROP COLUMN external_taint",
        ),
        (
            "tasks.origin_message_id",
            "ALTER TABLE tasks DROP COLUMN origin_message_id",
        ),
        (
            "runs.origin_automation_id",
            "ALTER TABLE runs DROP COLUMN origin_automation_id",
        ),
        ("runs.locale", "ALTER TABLE runs DROP COLUMN locale"),
        (
            "read_watermarks.manual_unread",
            "ALTER TABLE read_watermarks DROP COLUMN manual_unread",
        ),
        (
            "background_processes.origin_run_id",
            "ALTER TABLE background_processes DROP COLUMN origin_run_id",
        ),
        (
            "background_processes.externally_tainted",
            "ALTER TABLE background_processes DROP COLUMN externally_tainted",
        ),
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
            "space_settings.limits_json",
            "ALTER TABLE space_settings DROP COLUMN limits_json",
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
            "computers.app_grants_json",
            "ALTER TABLE computers DROP COLUMN app_grants_json",
        ),
        (
            "computers.require_foreground_consent",
            "ALTER TABLE computers DROP COLUMN require_foreground_consent",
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
        ("deferred_wakes_due", "DROP INDEX deferred_wakes_due"),
        ("deferred_wakes_chat", "DROP INDEX deferred_wakes_chat"),
    ] {
        sqlx::query("SAVEPOINT probe")
            .execute(&mut current)
            .await
            .unwrap();
        sqlx::query(statement).execute(&mut current).await.unwrap();

        let error = verify_current_reader(&mut current).await.unwrap_err();
        assert!(
            error.to_string().contains(needle)
                && error
                    .to_string()
                    .contains("missing required auxiliary objects"),
            "{needle}: {error}"
        );
        let error = migrate(&mut current).await.unwrap_err();
        assert!(error.to_string().contains(needle), "{needle}: {error}");
        assert_eq!(user_version(&mut current).await, SCHEMA_VERSION);
        assert_eq!(min_reader_version(&mut current).await, SCHEMA_VERSION);

        sqlx::query("ROLLBACK TO probe")
            .execute(&mut current)
            .await
            .unwrap();
        sqlx::query("RELEASE probe")
            .execute(&mut current)
            .await
            .unwrap();
    }
    assert!(verify_current_reader(&mut current).await.unwrap());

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

    // An upgrade that would advance a schema 69 database with a missing
    // baseline table is rolled back instead of committing schema 70/71 over
    // damage.
    let mut opened = connection().await;
    migrate(&mut opened).await.unwrap();
    sqlx::query("DROP TABLE user_locales")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("DROP TABLE bot_workspace_dir_reservations")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("DROP TABLE memory_tombstones")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("DROP TABLE run_steers")
        .execute(&mut opened)
        .await
        .unwrap();
    for column in ["external_taint", "origin_message_id"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE tasks DROP COLUMN {column}"
        )))
        .execute(&mut opened)
        .await
        .unwrap();
    }
    sqlx::query("ALTER TABLE runs DROP COLUMN origin_automation_id")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("DROP INDEX runs_queued_at")
        .execute(&mut opened)
        .await
        .unwrap();
    for column in ["queued_at", "locale"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE runs DROP COLUMN {column}"
        )))
        .execute(&mut opened)
        .await
        .unwrap();
    }
    for column in [
        "origin_run_id",
        "externally_tainted",
        "agent_tool",
        "agent_session_id",
        "conversation_snapshot",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE background_processes DROP COLUMN {column}"
        )))
        .execute(&mut opened)
        .await
        .unwrap();
    }
    sqlx::query("ALTER TABLE messages DROP COLUMN source_channel")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE tasks DROP COLUMN title")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE groups DROP COLUMN archived")
        .execute(&mut opened)
        .await
        .unwrap();
    drop_schema_79_objects(&mut opened).await;
    drop_schema_80_objects(&mut opened).await;
    drop_schema_82_objects(&mut opened).await;
    drop_schema_78_objects(&mut opened).await;
    sqlx::query("PRAGMA user_version = 69")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '69' WHERE key = 'min_reader_version'")
        .execute(&mut opened)
        .await
        .unwrap();
    let error = migrate(&mut opened).await.unwrap_err();
    assert!(error.to_string().contains("user_locales"), "{error}");
    assert_eq!(user_version(&mut opened).await, 69);
    assert_eq!(min_reader_version(&mut opened).await, 69);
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
        !settings_columns.iter().any(|name| name == "limits_json"),
        "the rolled-back upgrade must not keep the additive schema 80 column"
    );
    let computer_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('computers')")
            .fetch_all(&mut opened)
            .await
            .unwrap();
    for column in ["app_grants_json", "require_foreground_consent"] {
        assert!(
            !computer_columns.iter().any(|name| name == column),
            "the rolled-back upgrade must not keep the additive schema 82 column {column}"
        );
    }
    assert!(
        index_exists(&mut opened, "approvals_bot").await,
        "the rolled-back upgrade keeps the schema 67 baseline index"
    );
    assert!(
        index_exists(&mut opened, "runs_started_at").await,
        "the rolled-back upgrade keeps the schema 69 baseline index"
    );
    assert!(
        !table_exists(&mut opened, "bot_workspace_dir_reservations").await,
        "the rolled-back upgrade must not keep the additive schema 70 table"
    );
    assert!(
        !table_exists(&mut opened, "memory_tombstones").await,
        "the rolled-back upgrade must not keep the additive schema 76 table"
    );
    assert!(
        !table_exists(&mut opened, "run_steers").await,
        "the rolled-back upgrade must not keep the additive schema 77 table"
    );
    let task_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('tasks')")
            .fetch_all(&mut opened)
            .await
            .unwrap();
    for column in ["external_taint", "origin_message_id"] {
        assert!(
            !task_columns.iter().any(|name| name == column),
            "the rolled-back upgrade must not keep the additive schema 77 column tasks.{column}"
        );
    }
    let run_columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('runs')")
        .fetch_all(&mut opened)
        .await
        .unwrap();
    for column in ["origin_automation_id", "queued_at", "locale"] {
        assert!(
            !run_columns.iter().any(|name| name == column),
            "the rolled-back upgrade must not keep the additive schema 77 column runs.{column}"
        );
    }
    let process_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('background_processes')")
            .fetch_all(&mut opened)
            .await
            .unwrap();
    for column in [
        "origin_run_id",
        "externally_tainted",
        "agent_tool",
        "agent_session_id",
        "conversation_snapshot",
    ] {
        assert!(
            !process_columns.iter().any(|name| name == column),
            "the rolled-back upgrade must not keep the additive schema 71 column {column}"
        );
    }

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
        "memory_tombstones",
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

    // Every static index in the folded schema 69 baseline and the additive
    // migration steps must be in the required catalog (and no stale entry may
    // remain), so adding an index to the fresh or upgrade DDL without extending
    // the catalog fails this test.
    let actual_indexes: Vec<(String, String)> = sqlx::query_as(
        "SELECT name, tbl_name FROM sqlite_master \
         WHERE type = 'index' AND sql IS NOT NULL AND name NOT LIKE 'sqlite_%' \
         ORDER BY name",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    let baseline_statements = BASELINE_V69_STATEMENTS.iter().copied().chain(
        MIGRATIONS
            .iter()
            .flat_map(|statements| statements.iter().copied()),
    );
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
async fn upgrades_a_v73_database_to_v74_with_read_watermarks() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    // Simulate a schema-73 database prior to `read_watermarks` and `origin_run_id`.
    drop_schema_77_objects(&mut connection).await;
    drop_schema_79_objects(&mut connection).await;
    drop_schema_80_objects(&mut connection).await;
    drop_schema_82_objects(&mut connection).await;
    drop_schema_78_objects(&mut connection).await;
    sqlx::query("DROP TABLE read_watermarks")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE background_processes DROP COLUMN origin_run_id")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE background_processes DROP COLUMN externally_tainted")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 73")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '73' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    verify_current_reader(&mut connection).await.unwrap();
}

#[tokio::test]
async fn upgrades_a_v74_database_to_v75_with_background_process_origin_run_id() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    // Simulate a schema-74 database prior to `background_processes.origin_run_id`
    // and `background_processes.externally_tainted`.
    drop_schema_77_objects(&mut connection).await;
    drop_schema_79_objects(&mut connection).await;
    drop_schema_80_objects(&mut connection).await;
    drop_schema_82_objects(&mut connection).await;
    drop_schema_78_objects(&mut connection).await;
    sqlx::query("ALTER TABLE background_processes DROP COLUMN origin_run_id")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE background_processes DROP COLUMN externally_tainted")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 74")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '74' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    verify_current_reader(&mut connection).await.unwrap();
    assert_background_conversation_shape(&mut connection).await;
}

#[tokio::test]
async fn upgrades_a_v75_database_to_v76_with_memory_tombstones() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    // Simulate a schema-75 database prior to the schema 76 tombstone table.
    drop_schema_77_objects(&mut connection).await;
    drop_schema_79_objects(&mut connection).await;
    drop_schema_80_objects(&mut connection).await;
    drop_schema_82_objects(&mut connection).await;
    drop_schema_78_objects(&mut connection).await;
    sqlx::query("DROP TABLE memory_tombstones")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 75")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '75' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    assert!(!table_exists(&mut connection, "memory_tombstones").await);

    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    verify_current_reader(&mut connection).await.unwrap();
    assert!(table_exists(&mut connection, "memory_tombstones").await);
    assert!(index_exists(&mut connection, "memory_tombstones_scope_seq").await);
}

#[tokio::test]
async fn upgrades_a_v76_database_to_v77_with_event_fact_columns_and_run_steers() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    // Simulate a schema-76 database prior to the schema 77 event-fact columns,
    // run_steers table, and runs_queued_at index.
    sqlx::query("DROP TABLE run_steers")
        .execute(&mut connection)
        .await
        .unwrap();
    for column in ["external_taint", "origin_message_id"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE tasks DROP COLUMN {column}"
        )))
        .execute(&mut connection)
        .await
        .unwrap();
    }
    sqlx::query("ALTER TABLE runs DROP COLUMN origin_automation_id")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DROP INDEX runs_queued_at")
        .execute(&mut connection)
        .await
        .unwrap();
    for column in ["queued_at", "locale"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE runs DROP COLUMN {column}"
        )))
        .execute(&mut connection)
        .await
        .unwrap();
    }
    drop_schema_79_objects(&mut connection).await;
    drop_schema_80_objects(&mut connection).await;
    drop_schema_82_objects(&mut connection).await;
    drop_schema_78_objects(&mut connection).await;
    sqlx::query("PRAGMA user_version = 76")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '76' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    assert!(!table_exists(&mut connection, "run_steers").await);
    assert!(!index_exists(&mut connection, "runs_queued_at").await);

    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    verify_current_reader(&mut connection).await.unwrap();
    assert!(table_exists(&mut connection, "run_steers").await);
    assert!(index_exists(&mut connection, "run_steers_seq").await);
    assert!(index_exists(&mut connection, "runs_queued_at").await);
    assert_event_fact_shapes(&mut connection).await;
    assert_command_actor_shape(&mut connection).await;
}

async fn assert_command_actor_shape(connection: &mut SqliteConnection) {
    let columns = table_columns(connection, "commands").await;
    let actor = columns
        .iter()
        .find(|(name, ..)| name == "actor_id")
        .map(|(_, kind, notnull, default, _)| (kind.clone(), *notnull, default.clone()));
    assert_eq!(
        actor,
        Some(("TEXT".to_owned(), 0, None)),
        "commands.actor_id is a nullable TEXT column without a default"
    );
    let nullable: i64 = sqlx::query_scalar(
        "SELECT \"notnull\" FROM pragma_table_info('commands') WHERE name = 'actor_id'",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert_eq!(nullable, 0, "commands.actor_id is nullable");
}

async fn assert_workspace_archive_upload_shape(connection: &mut SqliteConnection) {
    let columns = table_columns(connection, "computer_workspace_archives").await;
    let upload = columns
        .iter()
        .find(|(name, ..)| name == "multipart_upload_id")
        .map(|(_, kind, notnull, default, _)| (kind.clone(), *notnull, default.clone()));
    assert_eq!(
        upload,
        Some(("TEXT".to_owned(), 0, None)),
        "computer_workspace_archives.multipart_upload_id is a nullable TEXT column without a default"
    );
}

#[tokio::test]
async fn upgrades_a_v78_database_to_v79_with_the_archive_multipart_upload_column() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    // Simulate a schema-78 database prior to the archive multipart column.
    drop_schema_80_objects(&mut connection).await;
    drop_schema_82_objects(&mut connection).await;
    drop_schema_79_objects(&mut connection).await;
    let computer = Id::new();
    let pending_key = "spaces/s/workspaces/c/gen-2-pending.tar.gz";
    sqlx::query(
        "INSERT INTO computer_workspace_archives \
         (computer_id, state, last_awake_at, archive_generation, object_key, updated_at) \
         VALUES (?, 'archiving', 1_000, 2, ?, 2_000)",
    )
    .bind(computer.to_string())
    .bind(pending_key)
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query("PRAGMA user_version = 78")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '78' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    assert!(
        !table_columns(&mut connection, "computer_workspace_archives")
            .await
            .iter()
            .any(|(name, ..)| name == "multipart_upload_id")
    );

    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    verify_current_reader(&mut connection).await.unwrap();
    assert_workspace_archive_upload_shape(&mut connection).await;
    let row: (String, Option<String>, i64, Option<String>) = sqlx::query_as(
        "SELECT state, multipart_upload_id, archive_generation, object_key \
         FROM computer_workspace_archives WHERE computer_id = ?",
    )
    .bind(computer.to_string())
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            "archiving".to_owned(),
            None,
            2,
            Some(pending_key.to_owned())
        ),
        "the upgrade preserves the pending archive row and leaves its upload unset"
    );

    // A recorded upload survives a repeated current open untouched.
    sqlx::query(
        "UPDATE computer_workspace_archives SET multipart_upload_id = 'upload-1' \
         WHERE computer_id = ?",
    )
    .bind(computer.to_string())
    .execute(&mut connection)
    .await
    .unwrap();
    migrate(&mut connection).await.unwrap();
    assert!(verify_current_reader(&mut connection).await.unwrap());
    let upload: Option<String> = sqlx::query_scalar(
        "SELECT multipart_upload_id FROM computer_workspace_archives WHERE computer_id = ?",
    )
    .bind(computer.to_string())
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(upload.as_deref(), Some("upload-1"));
}

#[tokio::test]
async fn upgrades_a_v77_database_to_v78_backfilling_command_actors_from_legacy_markers() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    drop_schema_79_objects(&mut connection).await;
    drop_schema_80_objects(&mut connection).await;
    drop_schema_82_objects(&mut connection).await;
    drop_schema_78_objects(&mut connection).await;
    let owner = Id::new();
    let legacy_owned = Id::new();
    let legacy_malformed = Id::new();
    let legacy_markerless = Id::new();
    let legacy_not_json = Id::new();
    let settled_by_run = Id::new();
    for (command, result) in [
        (legacy_owned, Some(r#"{"user":"<owner>","status":"done"}"#)),
        (legacy_malformed, Some(r#"{"user":"not-an-id"}"#)),
        (legacy_markerless, Some(r#"{"status":"done"}"#)),
        (legacy_not_json, Some("not json")),
        // A Run still in flight when the Space stopped: its result is the
        // `running` placeholder, which carries no marker.
        (settled_by_run, Some(r#"{"status":"running"}"#)),
    ] {
        sqlx::query(
            "INSERT INTO commands (command_id, fingerprint, first_seq, last_seq, result) \
             VALUES (?, 'legacy', 0, 0, ?)",
        )
        .bind(command.to_string())
        .bind(result.map(|result| result.replace("<owner>", &owner.to_string())))
        .execute(&mut connection)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO commands (command_id, fingerprint, first_seq, last_seq, result) \
                 VALUES ('no-result', 'legacy', 0, 0, NULL)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query("PRAGMA user_version = 77")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '77' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    assert!(
        !table_columns(&mut connection, "commands")
            .await
            .iter()
            .any(|(name, ..)| name == "actor_id")
    );

    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    verify_current_reader(&mut connection).await.unwrap();
    assert_command_actor_shape(&mut connection).await;
    let actors: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT command_id, actor_id FROM commands ORDER BY command_id")
            .fetch_all(&mut connection)
            .await
            .unwrap();
    let actor_of = |command: &Id| {
        actors
            .iter()
            .find(|(id, _)| id == &command.to_string())
            .and_then(|(_, actor)| actor.clone())
    };
    assert_eq!(actor_of(&legacy_owned), Some(owner.to_string()));
    assert_eq!(actor_of(&legacy_malformed), None);
    assert_eq!(actor_of(&legacy_markerless), None);
    assert_eq!(actor_of(&legacy_not_json), None);
    assert_eq!(actor_of(&settled_by_run), None);
    assert!(
        actors
            .iter()
            .any(|(id, actor)| id == "no-result" && actor.is_none())
    );

    // A fresh database carries the column through the same step, and a value a
    // schema 78 writer stored survives a repeated migration untouched.
    sqlx::query("UPDATE commands SET actor_id = ? WHERE command_id = ?")
        .bind(owner.to_string())
        .bind(legacy_malformed.to_string())
        .execute(&mut connection)
        .await
        .unwrap();
    migrate(&mut connection).await.unwrap();
    assert!(verify_current_reader(&mut connection).await.unwrap());
    let stored: Option<String> =
        sqlx::query_scalar("SELECT actor_id FROM commands WHERE command_id = ?")
            .bind(legacy_malformed.to_string())
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(stored, Some(owner.to_string()));
}

#[tokio::test]
async fn a_schema_79_sqlite_source_reads_hot_settings_without_limits_json() {
    use crate::store::sqlite::SqliteStore;
    use crate::store::{AppendRequest, Store};
    use neha_record::projection::HydratedProjectionTrust;

    let directory = tempfile::tempdir().unwrap();
    let db_path = directory.path().join("space.db");
    let store = std::sync::Arc::new(Store::open_fast_for_test(&db_path).await.unwrap());
    let projected = store.open_projected().await.unwrap();
    let owner = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "pre80-source".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::SpaceUpdated,
                    Author::User(owner),
                    json!({"welcome_bot": true}),
                ),
            ],
        ))
        .await
        .unwrap();
    drop(projected);
    std::sync::Arc::try_unwrap(store)
        .ok()
        .expect("the projection released its record")
        .close()
        .await
        .unwrap();

    let mut connection =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
            .await
            .unwrap();
    let last_seq: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'last_seq'")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    drop_schema_82_objects(&mut connection).await;
    sqlx::query("ALTER TABLE space_settings DROP COLUMN limits_json")
        .execute(&mut connection)
        .await
        .unwrap();
    drop_schema_82_objects(&mut connection).await;
    sqlx::query("PRAGMA user_version = 79")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '79' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    for (key, value) in [
        ("projection_seq", last_seq.as_str()),
        (
            "hot_state_manifest_version",
            neha_record::projection::HOT_STATE_MANIFEST_VERSION,
        ),
        ("max_authority_kind_version", "34"),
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
    let metadata = SqliteStore::read_projection_metadata(&mut connection)
        .await
        .unwrap();
    assert_eq!(
        metadata
            .hot_projections
            .as_ref()
            .expect("trusted hot projections")
            .space_settings[0]
            .limits_json,
        None,
        "schema 79 has no limits_json column and reads no override"
    );
    match metadata.trust_and_hydrate() {
        HydratedProjectionTrust::Trusted(state) => {
            assert_eq!(state.space_limits, None);
        }
        other => panic!(
            "schema 79 source should hydrate: {}",
            match other {
                HydratedProjectionTrust::Fresh => "fresh".to_owned(),
                HydratedProjectionTrust::Refuse(reason) => reason,
                HydratedProjectionTrust::Trusted(_) => unreachable!(),
            }
        ),
    }
}

#[tokio::test]
async fn upgrades_a_v79_database_to_v80_with_nullable_space_limits() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    drop_schema_80_objects(&mut connection).await;
    drop_schema_82_objects(&mut connection).await;
    sqlx::query("PRAGMA user_version = 79")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '79' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    assert!(
        !table_columns(&mut connection, "space_settings")
            .await
            .iter()
            .any(|(name, ..)| name == "limits_json")
    );
    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    verify_current_reader(&mut connection).await.unwrap();
    let shape: Option<(String, i64, Option<String>)> = sqlx::query_as(
        "SELECT type, \"notnull\", dflt_value FROM pragma_table_info('space_settings') WHERE name = 'limits_json'",
    )
    .fetch_optional(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        shape,
        Some(("TEXT".to_owned(), 0, None)),
        "space_settings.limits_json is nullable TEXT without a default"
    );
}

#[tokio::test]
async fn upgrades_a_v81_database_to_v82_with_application_policy_columns() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query(
        "INSERT INTO computers \
         (computer_id, owner_id, kind, workspace, name, sharing, is_space) \
         VALUES ('legacy-computer', 'owner', 'local', '/tmp', 'Laptop', 'shared', 0)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    drop_schema_82_columns(&mut connection).await;
    sqlx::query("PRAGMA user_version = 81")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '81' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    for column in ["app_grants_json", "require_foreground_consent"] {
        assert!(
            !computer_columns(&mut connection)
                .await
                .iter()
                .any(|name| name == column),
            "a schema 81 source has no {column} column"
        );
    }

    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    verify_current_reader(&mut connection).await.unwrap();
    assert_computer_app_policy_shape(&mut connection).await;
    let row: (Option<String>, Option<i64>) = sqlx::query_as(
        "SELECT app_grants_json, require_foreground_consent FROM computers \
         WHERE computer_id = 'legacy-computer'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        row,
        (None, None),
        "the upgrade preserves the Computer row and leaves the application policy unset"
    );
}

#[tokio::test]
async fn upgrades_a_v82_database_to_v83_with_deferred_wakes() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    drop_schema_83_objects(&mut connection).await;
    drop_schema_84_objects(&mut connection).await;
    drop_schema_86_objects(&mut connection).await;
    sqlx::query("PRAGMA user_version = 82")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '82' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    assert!(
        !table_exists(&mut connection, "deferred_wakes").await,
        "a schema 82 source has no deferred_wakes table"
    );

    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    verify_current_reader(&mut connection).await.unwrap();
    assert!(table_exists(&mut connection, "deferred_wakes").await);
    for index in ["deferred_wakes_due", "deferred_wakes_chat"] {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?",
        )
        .bind(index)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(count, 1, "missing upgraded index {index}");
    }
}

#[tokio::test]
async fn upgrades_a_v86_database_to_v87_with_work_plan_columns() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query(
        "INSERT INTO chats (chat_id, owner_id, bot_id, status)          VALUES ('legacy-chat', 'owner', 'bot', 'idle')",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO threads (thread_id, group_id, author, preview, created, created_seq,          reply_count, participants_json, last_activity, last_activity_seq, last_run_status)          VALUES ('legacy-thread', 'group', 'owner', 'preview', 1, 1, 0, '[]', 1, 1, 'idle')",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    drop_schema_87_objects(&mut connection).await;
    sqlx::query("PRAGMA user_version = 86")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '86' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    assert!(
        table_columns(&mut connection, "mcps")
            .await
            .iter()
            .any(|(name, ..)| name == "user_oauth_clients_json"),
        "a schema 86 source keeps its MCP personal OAuth client column"
    );
    for (table, column) in [
        ("threads", "plan_json"),
        ("threads", "plan_updated_at"),
        ("threads", "plan_updated_by"),
        ("chats", "work_plan_json"),
        ("chats", "work_plan_updated_at"),
    ] {
        assert!(
            !table_columns(&mut connection, table)
                .await
                .iter()
                .any(|(name, ..)| name == column),
            "a schema 86 source has no {table}.{column} column"
        );
    }

    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    verify_current_reader(&mut connection).await.unwrap();
    assert_work_plan_shapes(&mut connection).await;
    let chat: (String, Option<String>, Option<i64>) = sqlx::query_as(
        "SELECT status, work_plan_json, work_plan_updated_at FROM chats \
         WHERE chat_id = 'legacy-chat'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(chat, ("idle".to_owned(), None, None));
    let thread: (String, Option<String>, Option<i64>, Option<String>) = sqlx::query_as(
        "SELECT preview, plan_json, plan_updated_at, plan_updated_by FROM threads \
         WHERE thread_id = 'legacy-thread'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(thread, ("preview".to_owned(), None, None, None));
}

#[tokio::test]
async fn a_schema_81_sqlite_source_reads_hot_computers_without_app_policy_columns() {
    use crate::store::sqlite::SqliteStore;
    use crate::store::{AppendRequest, Store};
    use neha_record::projection::HydratedProjectionTrust;

    let directory = tempfile::tempdir().unwrap();
    let db_path = directory.path().join("space.db");
    let store = std::sync::Arc::new(Store::open_fast_for_test(&db_path).await.unwrap());
    let projected = store.open_projected().await.unwrap();
    let owner = Id::new();
    let computer = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "pre81-source".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "local",
                        "workspace": "/tmp/pre81",
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    drop(projected);
    std::sync::Arc::try_unwrap(store)
        .ok()
        .expect("the projection released its record")
        .close()
        .await
        .unwrap();

    let mut connection =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
            .await
            .unwrap();
    let last_seq: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'last_seq'")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    drop_schema_82_columns(&mut connection).await;
    sqlx::query("PRAGMA user_version = 81")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '81' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    for (key, value) in [
        ("projection_seq", last_seq.as_str()),
        (
            "hot_state_manifest_version",
            neha_record::projection::HOT_STATE_MANIFEST_VERSION,
        ),
        ("max_authority_kind_version", "34"),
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
    let metadata = SqliteStore::read_projection_metadata(&mut connection)
        .await
        .unwrap();
    let row = &metadata
        .hot_projections
        .as_ref()
        .expect("trusted hot projections")
        .computers[0];
    assert_eq!(row.computer_id, computer.to_string());
    assert_eq!(
        row.app_grants_json, None,
        "schema 81 has no app_grants_json column and reads no grants"
    );
    assert_eq!(
        row.require_foreground_consent, None,
        "schema 81 has no require_foreground_consent column and reads the asking default"
    );
    match metadata.trust_and_hydrate() {
        HydratedProjectionTrust::Trusted(state) => {
            let view = &state.computers[&computer];
            assert!(view.app_grants.is_empty());
            assert_eq!(view.require_foreground_consent, None);
        }
        other => panic!(
            "schema 81 source should hydrate: {}",
            match other {
                HydratedProjectionTrust::Fresh => "fresh".to_owned(),
                HydratedProjectionTrust::Refuse(reason) => reason,
                HydratedProjectionTrust::Trusted(_) => unreachable!(),
            }
        ),
    }
}

#[tokio::test]
async fn upgrades_a_v76_database_to_v77_backfilling_retained_event_facts() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    drop_schema_77_objects(&mut connection).await;
    drop_schema_79_objects(&mut connection).await;
    drop_schema_80_objects(&mut connection).await;
    drop_schema_82_objects(&mut connection).await;
    drop_schema_78_objects(&mut connection).await;
    let base = 1_700_000_000_000_000_i64;
    let at = |seq: i64| base + seq;
    let owner = Id::new();
    let other = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let root = Id::new();
    let origin_message = Id::new();
    let clean_task = Id::new();
    let tainted_task = Id::new();
    let pruned_task = Id::new();
    let work = Id::new();
    let work2 = Id::new();
    let work3 = Id::new();
    let watch_work = Id::new();
    let pruned_work = Id::new();
    let watch_seed_work = Id::new();
    let removed_work = Id::new();
    let run1 = Id::new();
    let run2 = Id::new();
    let run3 = Id::new();
    let run4 = Id::new();
    let run5 = Id::new();
    let run6 = Id::new();
    let run7 = Id::new();
    let run8 = Id::new();
    let run9 = Id::new();
    let run10 = Id::new();
    let run_sched = Id::new();
    let run_child = Id::new();
    let run_watch_seed = Id::new();
    let run_removed = Id::new();
    let old_parent = Id::new();
    let pruned_run = Id::new();
    let steer = Id::new();
    let deleted_run = Id::new();
    let deleted_steer = Id::new();
    let keep_author = Id::new();
    let due = Timestamp::from_microseconds(4_102_444_800_000_000).unwrap();
    let schedule = json!({"kind": "schedule", "at": due});
    let watch = json!({"kind": "watch", "command": "echo ok", "every_seconds": 300});
    let schedule_json = serde_json::to_string(&schedule).unwrap();
    let watch_json = serde_json::to_string(&watch).unwrap();
    let run_queued = |run: Id,
                      origin: &str,
                      quiet: bool,
                      automation: Option<Id>,
                      parent: Option<Id>,
                      payload: Option<Id>,
                      locale: Option<&str>| {
        let mut data = json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": root,
            "origin": origin,
            "quiet": quiet,
        });
        if let Some(automation) = automation {
            data["automation"] = json!(automation);
        }
        if let Some(parent) = parent {
            data["subagent_parent"] = json!(parent);
        }
        if let Some(payload) = payload {
            data["origin_automation"] = json!(payload);
        }
        if let Some(locale) = locale {
            data["locale"] = json!(locale);
        }
        data
    };

    insert_event(
        &mut connection,
        10,
        at(10),
        EventKind::TaskCreated,
        Author::User(owner),
        None,
        json!({
            "task": clean_task,
            "group": group,
            "root_message": root,
            "owner": owner,
            "state": "ready",
            "origin_message": origin_message,
        }),
    )
    .await;
    insert_event(
        &mut connection,
        11,
        at(11),
        EventKind::TaskCreated,
        Author::User(owner),
        None,
        json!({
            "task": tainted_task,
            "group": group,
            "root_message": root,
            "owner": owner,
            "state": "ready",
            "external_taint": true,
        }),
    )
    .await;
    insert_event(
        &mut connection,
        12,
        at(12),
        EventKind::AutomationAdded,
        Author::Bot(bot),
        Some(owner),
        json!({
            "work": watch_work,
            "bot": bot,
            "conversation": chat,
            "creator": owner,
            "name": "watcher",
            "trigger": watch.clone(),
            "prompt": "watch prompt",
            "time_zone": "UTC",
        }),
    )
    .await;
    insert_event(
        &mut connection,
        13,
        at(13),
        EventKind::AutomationAdded,
        Author::Bot(bot),
        Some(owner),
        json!({
            "work": work,
            "bot": bot,
            "conversation": chat,
            "creator": owner,
            "name": "scheduled",
            "trigger": schedule.clone(),
            "prompt": "work prompt",
            "time_zone": "UTC",
        }),
    )
    .await;
    insert_event(
        &mut connection,
        14,
        at(14),
        EventKind::AutomationAdded,
        Author::Bot(bot),
        Some(owner),
        json!({
            "work": work2,
            "bot": bot,
            "conversation": chat,
            "creator": owner,
            "name": "updated prompt",
            "trigger": schedule.clone(),
            "prompt": "original prompt",
            "time_zone": "UTC",
        }),
    )
    .await;
    insert_event(
        &mut connection,
        15,
        at(15),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        run_queued(
            run1,
            "automation",
            false,
            Some(work),
            None,
            None,
            Some("zh-CN"),
        ),
    )
    .await;
    insert_event(
        &mut connection,
        16,
        at(16),
        EventKind::RunFinished,
        Author::Bot(bot),
        Some(owner),
        json!({"run": run1, "status": "succeeded"}),
    )
    .await;
    insert_event(
        &mut connection,
        17,
        at(17),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        run_queued(run2, "subagent", false, None, Some(run1), None, None),
    )
    .await;
    insert_event(
        &mut connection,
        18,
        at(18),
        EventKind::RunFinished,
        Author::Bot(bot),
        Some(owner),
        json!({"run": run2, "status": "succeeded"}),
    )
    .await;
    insert_event(
        &mut connection,
        19,
        at(19),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        run_queued(
            run3,
            "subagent_delivery",
            false,
            None,
            Some(run2),
            None,
            None,
        ),
    )
    .await;
    insert_event(
        &mut connection,
        20,
        at(20),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        run_queued(
            run4,
            "subagent_delivery",
            false,
            None,
            None,
            Some(work),
            None,
        ),
    )
    .await;
    insert_event(
        &mut connection,
        21,
        at(21),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        run_queued(
            run5,
            "subagent_delivery",
            false,
            None,
            None,
            Some(watch_work),
            None,
        ),
    )
    .await;
    insert_event(
        &mut connection,
        22,
        at(22),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        run_queued(run6, "process_event", false, None, None, Some(work), None),
    )
    .await;
    insert_event(
        &mut connection,
        23,
        at(23),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        run_queued(run7, "automation", true, Some(work), None, None, None),
    )
    .await;
    insert_event(
        &mut connection,
        24,
        at(24),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        run_queued(
            run8,
            "automation",
            false,
            Some(watch_work),
            None,
            None,
            None,
        ),
    )
    .await;
    insert_event(
        &mut connection,
        25,
        at(25),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        run_queued(
            run10,
            "subagent_delivery",
            false,
            None,
            Some(old_parent),
            None,
            None,
        ),
    )
    .await;
    insert_event(
        &mut connection,
        26,
        at(26),
        EventKind::AutomationUpdated,
        Author::Bot(bot),
        Some(other),
        json!({"work": work2, "prompt": "updated prompt"}),
    )
    .await;
    insert_event(
        &mut connection,
        27,
        at(27),
        EventKind::AutomationUpdated,
        Author::Bot(bot),
        Some(owner),
        json!({"work": work, "trigger": watch.clone()}),
    )
    .await;
    insert_event(
        &mut connection,
        28,
        at(28),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        run_queued(run9, "automation", false, Some(work), None, None, None),
    )
    .await;
    insert_event(
        &mut connection,
        29,
        at(29),
        EventKind::RunSteered,
        Author::User(owner),
        None,
        json!({"run": run1, "message": steer}),
    )
    .await;
    insert_event(
        &mut connection,
        30,
        at(30),
        EventKind::RunSteered,
        Author::User(owner),
        None,
        json!({"run": deleted_run, "message": deleted_steer}),
    )
    .await;
    insert_event(
        &mut connection,
        31,
        at(31),
        EventKind::AutomationRemoved,
        Author::Bot(bot),
        Some(owner),
        json!({"work": removed_work}),
    )
    .await;
    insert_event(
        &mut connection,
        32,
        at(32),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        run_queued(
            run_sched,
            "automation",
            false,
            Some(pruned_work),
            None,
            None,
            None,
        ),
    )
    .await;
    insert_event(
        &mut connection,
        33,
        at(33),
        EventKind::RunFinished,
        Author::Bot(bot),
        Some(owner),
        json!({"run": run_sched, "status": "succeeded"}),
    )
    .await;
    insert_event(
        &mut connection,
        34,
        at(34),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        run_queued(
            run_child,
            "subagent_delivery",
            false,
            None,
            Some(run_sched),
            None,
            None,
        ),
    )
    .await;
    insert_event(
        &mut connection,
        35,
        at(35),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        run_queued(
            run_watch_seed,
            "automation",
            false,
            Some(watch_seed_work),
            None,
            None,
            None,
        ),
    )
    .await;
    insert_event(
        &mut connection,
        36,
        at(36),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        run_queued(
            run_removed,
            "automation",
            false,
            Some(removed_work),
            None,
            None,
            None,
        ),
    )
    .await;
    sqlx::query(
        "INSERT INTO meta (key, value) VALUES ('last_seq', '100'), ('projection_seq', '100') \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .execute(&mut connection)
    .await
    .unwrap();

    insert_task_fact_row(&mut connection, clean_task, group, root, owner).await;
    insert_task_fact_row(&mut connection, tainted_task, group, root, owner).await;
    insert_task_fact_row(&mut connection, pruned_task, group, root, owner).await;
    insert_standing_work_fact_row(
        &mut connection,
        work,
        bot,
        chat,
        owner,
        None,
        &schedule_json,
    )
    .await;
    insert_standing_work_fact_row(
        &mut connection,
        work2,
        bot,
        chat,
        owner,
        None,
        &schedule_json,
    )
    .await;
    insert_standing_work_fact_row(
        &mut connection,
        work3,
        bot,
        chat,
        owner,
        Some(keep_author),
        &watch_json,
    )
    .await;
    insert_standing_work_fact_row(
        &mut connection,
        pruned_work,
        bot,
        chat,
        owner,
        None,
        &schedule_json,
    )
    .await;
    insert_standing_work_fact_row(
        &mut connection,
        watch_seed_work,
        bot,
        chat,
        owner,
        None,
        &watch_json,
    )
    .await;
    insert_standing_work_fact_row(
        &mut connection,
        removed_work,
        bot,
        chat,
        owner,
        None,
        &schedule_json,
    )
    .await;
    for (run, origin, quiet, automation, parent, status, seq, usage_seq, finished_at) in [
        (
            run1,
            "automation",
            false,
            Some(work),
            None,
            "succeeded",
            15,
            16,
            None,
        ),
        (
            run2,
            "subagent",
            false,
            None,
            Some(run1),
            "succeeded",
            17,
            18,
            Some(7777),
        ),
        (
            run3,
            "subagent_delivery",
            false,
            None,
            Some(run2),
            "running",
            19,
            0,
            None,
        ),
        (
            run4,
            "subagent_delivery",
            false,
            None,
            None,
            "running",
            20,
            0,
            None,
        ),
        (
            run5,
            "subagent_delivery",
            false,
            None,
            None,
            "running",
            21,
            0,
            None,
        ),
        (
            run6,
            "process_event",
            false,
            None,
            None,
            "running",
            22,
            0,
            None,
        ),
        (
            run7,
            "automation",
            true,
            Some(work),
            None,
            "running",
            23,
            0,
            None,
        ),
        (
            run8,
            "automation",
            false,
            Some(watch_work),
            None,
            "running",
            24,
            0,
            None,
        ),
        (
            run9,
            "automation",
            false,
            Some(work),
            None,
            "running",
            28,
            0,
            None,
        ),
        (
            run10,
            "subagent_delivery",
            false,
            None,
            Some(old_parent),
            "running",
            25,
            0,
            None,
        ),
        (
            old_parent,
            "automation",
            false,
            Some(work),
            None,
            "succeeded",
            2,
            0,
            None,
        ),
        (
            pruned_run,
            "user",
            false,
            None,
            None,
            "succeeded",
            99,
            98,
            None,
        ),
        (
            run_sched,
            "automation",
            false,
            Some(pruned_work),
            None,
            "succeeded",
            32,
            33,
            None,
        ),
        (
            run_child,
            "subagent_delivery",
            false,
            None,
            Some(run_sched),
            "running",
            34,
            0,
            None,
        ),
        (
            run_watch_seed,
            "automation",
            false,
            Some(watch_seed_work),
            None,
            "running",
            35,
            0,
            None,
        ),
        (
            run_removed,
            "automation",
            false,
            Some(removed_work),
            None,
            "running",
            36,
            0,
            None,
        ),
    ] {
        insert_run_fact_row(
            &mut connection,
            run,
            bot,
            chat,
            owner,
            origin,
            quiet,
            automation,
            parent,
            status,
            seq,
            usage_seq,
            finished_at,
        )
        .await;
    }
    sqlx::query("PRAGMA user_version = 76")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '76' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();

    migrate(&mut connection).await.unwrap();
    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_event_fact_shapes(&mut connection).await;

    for (task, expected) in [
        (clean_task, (Some(0), Some(origin_message.to_string()))),
        (tainted_task, (Some(1), None)),
        (pruned_task, (None, None)),
    ] {
        let actual: (Option<i64>, Option<String>) =
            sqlx::query_as("SELECT external_taint, origin_message_id FROM tasks WHERE task_id = ?")
                .bind(task.to_string())
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert_eq!(actual, expected, "Task {task} event facts");
    }
    for (work, expected) in [
        (work, Some(owner.to_string())),
        (work2, Some(other.to_string())),
        (work3, Some(keep_author.to_string())),
        (pruned_work, None),
        (watch_seed_work, None),
        (removed_work, None),
    ] {
        let actual: Option<String> =
            sqlx::query_scalar("SELECT prompt_author_id FROM standing_works WHERE work_id = ?")
                .bind(work.to_string())
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert_eq!(actual, expected, "Automation {work} prompt author");
    }
    for (run, expected) in [
        (
            run1,
            (
                Some(at(15)),
                Some("zh-CN".to_owned()),
                Some(work.to_string()),
                Some(at(16)),
            ),
        ),
        (
            run2,
            (Some(at(17)), None, Some(work.to_string()), Some(7777)),
        ),
        (run3, (Some(at(19)), None, Some(work.to_string()), None)),
        (run4, (Some(at(20)), None, Some(work.to_string()), None)),
        (run5, (Some(at(21)), None, None, None)),
        (run6, (Some(at(22)), None, Some(work.to_string()), None)),
        (run7, (Some(at(23)), None, None, None)),
        (run8, (Some(at(24)), None, None, None)),
        (run9, (Some(at(28)), None, None, None)),
        (run10, (Some(at(25)), None, Some(work.to_string()), None)),
        (old_parent, (None, None, None, None)),
        (pruned_run, (None, None, None, None)),
        (
            run_sched,
            (
                Some(at(32)),
                None,
                Some(pruned_work.to_string()),
                Some(at(33)),
            ),
        ),
        (
            run_child,
            (Some(at(34)), None, Some(pruned_work.to_string()), None),
        ),
        (run_watch_seed, (Some(at(35)), None, None, None)),
        (run_removed, (Some(at(36)), None, None, None)),
    ] {
        let actual: (Option<i64>, Option<String>, Option<String>, Option<i64>) = sqlx::query_as(
            "SELECT queued_at, locale, origin_automation_id, finished_at \
                 FROM runs WHERE run_id = ?",
        )
        .bind(run.to_string())
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(actual, expected, "Run {run} event facts");
    }
    let steers: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT run_id, message_id, seq FROM run_steers ORDER BY run_id, message_id",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        steers,
        vec![(run1.to_string(), steer.to_string(), 29)],
        "run_steers keeps a live steer and drops a deleted Run's steer"
    );

    // Once materialized, the cold Subagent delivery lineage and its steer
    // survive event pruning and a repeated backfill.
    sqlx::query("DELETE FROM events")
        .execute(&mut connection)
        .await
        .unwrap();
    run_event_fact_backfills(&mut connection).await;
    for (run, expected) in [(run3, work), (run_child, pruned_work)] {
        let inherited: Option<String> =
            sqlx::query_scalar("SELECT origin_automation_id FROM runs WHERE run_id = ?")
                .bind(run.to_string())
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert_eq!(
            inherited,
            Some(expected.to_string()),
            "cold Subagent delivery lineage survives event pruning"
        );
    }
    let surviving_steers: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM run_steers")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(surviving_steers, 1);
}

#[tokio::test]
async fn event_fact_backfill_is_idempotent_and_preserves_existing_values() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    let base = 1_700_100_000_000_000_i64;
    let at = |seq: i64| base + seq;
    let owner = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let root = Id::new();
    let origin_message = Id::new();
    let task = Id::new();
    let work = Id::new();
    let run = Id::new();
    let refill_run = Id::new();
    let steer = Id::new();
    let due = Timestamp::from_microseconds(4_102_444_800_000_000).unwrap();
    let schedule = json!({"kind": "schedule", "at": due});
    let schedule_json = serde_json::to_string(&schedule).unwrap();

    insert_event(
        &mut connection,
        10,
        at(10),
        EventKind::TaskCreated,
        Author::User(owner),
        None,
        json!({
            "task": task,
            "group": group,
            "root_message": root,
            "owner": owner,
            "state": "ready",
            "origin_message": origin_message,
        }),
    )
    .await;
    insert_event(
        &mut connection,
        11,
        at(11),
        EventKind::AutomationAdded,
        Author::Bot(bot),
        Some(owner),
        json!({
            "work": work,
            "bot": bot,
            "conversation": chat,
            "creator": owner,
            "name": "scheduled",
            "trigger": schedule.clone(),
            "prompt": "work prompt",
            "time_zone": "UTC",
        }),
    )
    .await;
    insert_event(
        &mut connection,
        12,
        at(12),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": root,
            "origin": "automation",
            "automation": work,
            "locale": "zh-CN",
        }),
    )
    .await;
    insert_event(
        &mut connection,
        13,
        at(13),
        EventKind::RunFinished,
        Author::Bot(bot),
        Some(owner),
        json!({"run": run, "status": "succeeded"}),
    )
    .await;
    insert_event(
        &mut connection,
        14,
        at(14),
        EventKind::RunQueued,
        Author::Bot(bot),
        Some(owner),
        json!({
            "run": refill_run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": root,
            "origin": "automation",
            "automation": work,
            "locale": "en-US",
        }),
    )
    .await;
    insert_event(
        &mut connection,
        15,
        at(15),
        EventKind::RunSteered,
        Author::User(owner),
        None,
        json!({"run": run, "message": steer}),
    )
    .await;
    insert_task_fact_row(&mut connection, task, group, root, owner).await;
    insert_standing_work_fact_row(
        &mut connection,
        work,
        bot,
        chat,
        owner,
        None,
        &schedule_json,
    )
    .await;
    insert_run_fact_row(
        &mut connection,
        run,
        bot,
        chat,
        owner,
        "automation",
        false,
        Some(work),
        None,
        "succeeded",
        12,
        13,
        None,
    )
    .await;
    insert_run_fact_row(
        &mut connection,
        refill_run,
        bot,
        chat,
        owner,
        "automation",
        false,
        Some(work),
        None,
        "running",
        14,
        0,
        None,
    )
    .await;

    run_event_fact_backfills(&mut connection).await;
    let initial = read_event_fact_state(&mut connection, task, run, refill_run, work).await;
    assert_eq!(
        initial,
        (
            (Some(0), Some(origin_message.to_string())),
            (
                Some(at(12)),
                Some("zh-CN".to_owned()),
                Some(work.to_string()),
                Some(at(13)),
            ),
            (
                Some(at(14)),
                Some("en-US".to_owned()),
                Some(work.to_string()),
                None,
            ),
            Some(owner.to_string()),
            vec![(run.to_string(), steer.to_string(), 15)],
        )
    );

    let sentinel_message = Id::new();
    let sentinel_automation = Id::new();
    let sentinel_author = Id::new();
    sqlx::query("UPDATE tasks SET external_taint = 1, origin_message_id = ?")
        .bind(sentinel_message.to_string())
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE runs SET queued_at = 4242, locale = 'keep', \
         origin_automation_id = ?, finished_at = 5555 WHERE run_id = ?",
    )
    .bind(sentinel_automation.to_string())
    .bind(run.to_string())
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE runs SET queued_at = NULL, locale = NULL, \
         origin_automation_id = NULL, finished_at = NULL WHERE run_id = ?",
    )
    .bind(refill_run.to_string())
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query("UPDATE standing_works SET prompt_author_id = ? WHERE work_id = ?")
        .bind(sentinel_author.to_string())
        .bind(work.to_string())
        .execute(&mut connection)
        .await
        .unwrap();

    run_event_fact_backfills(&mut connection).await;
    let preserved = read_event_fact_state(&mut connection, task, run, refill_run, work).await;
    assert_eq!(
        preserved,
        (
            (Some(1), Some(sentinel_message.to_string())),
            (
                Some(4242),
                Some("keep".to_owned()),
                Some(sentinel_automation.to_string()),
                Some(5555),
            ),
            (
                Some(at(14)),
                Some("en-US".to_owned()),
                Some(work.to_string()),
                None,
            ),
            Some(sentinel_author.to_string()),
            vec![(run.to_string(), steer.to_string(), 15)],
        ),
        "a repeated backfill must not overwrite a value a newer writer recorded"
    );

    sqlx::query("DELETE FROM events")
        .execute(&mut connection)
        .await
        .unwrap();
    run_event_fact_backfills(&mut connection).await;
    assert_eq!(
        read_event_fact_state(&mut connection, task, run, refill_run, work).await,
        preserved,
        "facts survive a repeat after the retained events were pruned"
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

/// Per-release SQLite upgrade fixture: an authentic schema 79 through 86
/// database written by an earlier release upgrades on open, then opens and
/// hydrates Hot `State` from the canonical tables at `last_seq` without
/// replaying events.
#[tokio::test]
async fn a_per_release_sqlite_source_upgrades_opens_and_hydrates() {
    use crate::store::{AppendRequest, Store};
    use neha_record::state::State;

    let joined = |owner: Id| {
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Owner", "is_admin": true}),
        )
    };
    for release in [
        79_i64, 80_i64, 81_i64, 82_i64, 83_i64, 84_i64, 85_i64, 86_i64,
    ] {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("space.db");
        let store = std::sync::Arc::new(Store::open_fast_for_test(&db_path).await.unwrap());
        let projected = store.open_projected().await.unwrap();
        {
            // Simulate the previous release's rolling reader gate before the
            // append; rewinding it after a schema-78+ append would leave no
            // legacy markers for the upgrade/open fixture to consume.
            let mut gate =
                SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
                    .await
                    .unwrap();
            sqlx::query("UPDATE meta SET value = ? WHERE key = 'min_reader_version'")
                .bind(release.to_string())
                .execute(&mut gate)
                .await
                .unwrap();
        }
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let task = Id::new();
        let message = Id::new();
        projected
            .append(AppendRequest::new(
                Id::new(),
                format!("per-release:{release}"),
                vec![
                    joined(owner),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "local", "workspace": "/tmp/per-release"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Release"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": message, "chat": group, "text": "release"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({"task": task, "group": group, "root_message": message, "owner": owner, "state": "ready"}),
                    ),
                ],
            ))
            .await
            .unwrap();
        let mut gate =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
                .await
                .unwrap();
        let marker_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM meta WHERE key IN \
             ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')",
        )
        .fetch_one(&mut gate)
        .await
        .unwrap();
        let expected_markers =
            if release < neha_record::projection::MARKER_RETIREMENT_SCHEMA_VERSION {
                3
            } else {
                0
            };
        assert_eq!(
            marker_count, expected_markers,
            "the previous release's append keeps the legacy markers only while they are read"
        );
        gate.close().await.unwrap();
        let expected: State = projected.shared_state().read().unwrap().clone();
        drop(projected);
        std::sync::Arc::try_unwrap(store)
            .ok()
            .expect("the projection released its record")
            .close()
            .await
            .unwrap();

        let mut connection =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
                .await
                .unwrap();
        let mut statements = Vec::new();
        if release < 79 {
            statements.push(
                "ALTER TABLE computer_workspace_archives DROP COLUMN multipart_upload_id"
                    .to_owned(),
            );
        }
        if release < neha::schema::SPACE_LIMITS_SCHEMA_VERSION {
            statements.push("ALTER TABLE space_settings DROP COLUMN limits_json".to_owned());
        }
        if release < neha::schema::TASK_STATUS_HONESTY_SCHEMA_VERSION {
            statements.push("ALTER TABLE tasks DROP COLUMN state_reason".to_owned());
            statements.push("ALTER TABLE tasks DROP COLUMN state_history_json".to_owned());
        }
        if release < neha::schema::DEFERRED_WAKES_SCHEMA_VERSION {
            statements.push("DROP TABLE IF EXISTS deferred_wakes".to_owned());
        }
        if release < neha::schema::COMPUTER_APP_POLICY_SCHEMA_VERSION {
            statements.push("ALTER TABLE computers DROP COLUMN app_grants_json".to_owned());
            statements
                .push("ALTER TABLE computers DROP COLUMN require_foreground_consent".to_owned());
        }
        if release < neha::schema::THREAD_ARCHIVE_SCHEMA_VERSION {
            statements.extend([
                "DROP INDEX threads_group_archived_activity".to_owned(),
                "DROP INDEX tasks_group_archived".to_owned(),
                "ALTER TABLE threads DROP COLUMN archived_at".to_owned(),
                "ALTER TABLE tasks DROP COLUMN archived_at".to_owned(),
                "ALTER TABLE tasks DROP COLUMN state_changed_at".to_owned(),
            ]);
        }
        if release < neha::schema::MCP_USER_OAUTH_CLIENTS_SCHEMA_VERSION {
            statements.push("ALTER TABLE mcps DROP COLUMN user_oauth_clients_json".to_owned());
        }
        if release < neha::schema::WORK_PLAN_SCHEMA_VERSION {
            statements.extend([
                "ALTER TABLE threads DROP COLUMN plan_json".to_owned(),
                "ALTER TABLE threads DROP COLUMN plan_updated_at".to_owned(),
                "ALTER TABLE threads DROP COLUMN plan_updated_by".to_owned(),
                "ALTER TABLE chats DROP COLUMN work_plan_json".to_owned(),
                "ALTER TABLE chats DROP COLUMN work_plan_updated_at".to_owned(),
            ]);
        }
        if release < neha::schema::COMMAND_ACTOR_SCHEMA_VERSION {
            statements.push("ALTER TABLE commands DROP COLUMN actor_id".to_owned());
        }
        if release < 77 {
            statements.extend([
                "DROP TABLE run_steers".to_owned(),
                "ALTER TABLE tasks DROP COLUMN external_taint".to_owned(),
                "ALTER TABLE tasks DROP COLUMN origin_message_id".to_owned(),
                "DROP INDEX runs_queued_at".to_owned(),
                "ALTER TABLE runs DROP COLUMN origin_automation_id".to_owned(),
                "ALTER TABLE runs DROP COLUMN queued_at".to_owned(),
                "ALTER TABLE runs DROP COLUMN locale".to_owned(),
            ]);
        }
        statements.push(format!("PRAGMA user_version = {release}"));
        for statement in statements {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&mut connection)
                .await
                .unwrap();
        }
        drop(connection);

        let store = std::sync::Arc::new(Store::open_fast_for_test(&db_path).await.unwrap());
        let projected = store.open_projected().await.unwrap();
        let hydrated = projected.shared_state().read().unwrap().clone();
        neha_record::entities::verify_hot_state_parity(&hydrated, &expected).unwrap();
        assert_eq!(projected.seq().as_i64(), 7);
        drop(projected);
        std::sync::Arc::try_unwrap(store)
            .ok()
            .expect("the projection released its record")
            .close()
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn refuses_a_schema_sixty_nine_database_with_an_unfinished_rebuild_cursor() {
    use crate::store::{Store, StoreError};

    let directory = tempfile::tempdir().unwrap();
    let db_path = directory.path().join("space.db");
    let mut connection = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    migrate(&mut connection).await.unwrap();
    for (key, value) in [
        ("last_seq", "4"),
        ("projection_seq", "4"),
        ("rebuild_cursor", "2"),
        ("min_reader_version", "69"),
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
    sqlx::query("PRAGMA user_version = 69")
        .execute(&mut connection)
        .await
        .unwrap();

    let error = migrate(&mut connection)
        .await
        .expect_err("a v69 database with rebuild_cursor must refuse upgrade");
    assert!(matches!(error, SchemaError::Refused(_)), "{error}");
    assert_eq!(
        user_version(&mut connection).await,
        69,
        "refused upgrade must leave user_version untouched"
    );
    let cursor: Option<String> =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'rebuild_cursor'")
            .fetch_optional(&mut connection)
            .await
            .unwrap();
    assert_eq!(
        cursor.as_deref(),
        Some("2"),
        "refused v69 upgrade must never delete rebuild_cursor"
    );
    connection.close().await.unwrap();

    let open_error = Store::open(&db_path)
        .await
        .err()
        .expect("Store::open must refuse an unfinished v69 rebuild");
    assert!(
        matches!(open_error, StoreError::Refused(_)),
        "Store::open must surface SchemaError::Refused as StoreError::Refused: {open_error}"
    );
}

#[tokio::test]
async fn refuses_a_pre_retirement_sqlite_database_with_stale_or_missing_projection_seq() {
    for (release, gate, projection_seq) in [
        (76_i64, 76_i64, Some("5")),
        (76_i64, 76_i64, None),
        (77_i64, 77_i64, Some("5")),
        (77_i64, 77_i64, None),
        (77_i64, 77_i64, Some("+10")),
        (77_i64, 78_i64, Some("5")),
    ] {
        let mut connection = connection().await;
        migrate(&mut connection).await.unwrap();
        sqlx::query(
            "INSERT INTO meta (key, value) VALUES ('last_seq', '10') \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .execute(&mut connection)
        .await
        .unwrap();
        match projection_seq {
            Some(seq) => {
                sqlx::query(
                    "INSERT INTO meta (key, value) VALUES ('projection_seq', ?) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                )
                .bind(seq)
                .execute(&mut connection)
                .await
                .unwrap();
            }
            None => {
                sqlx::query("DELETE FROM meta WHERE key = 'projection_seq'")
                    .execute(&mut connection)
                    .await
                    .unwrap();
            }
        }
        sqlx::query("UPDATE meta SET value = ? WHERE key = 'min_reader_version'")
            .bind(gate.to_string())
            .execute(&mut connection)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {release}"
        )))
        .execute(&mut connection)
        .await
        .unwrap();

        let error = migrate(&mut connection).await.expect_err(&format!(
            "release {release} (gate {gate}) with projection_seq={projection_seq:?} must be refused"
        ));
        assert!(matches!(error, SchemaError::Refused(_)), "{error}");
        assert_eq!(
            user_version(&mut connection).await,
            release,
            "refused upgrade must leave release {release} user_version untouched"
        );
        assert_eq!(
            min_reader_version(&mut connection).await,
            gate,
            "refused upgrade must not advance min_reader_version"
        );
    }
}
