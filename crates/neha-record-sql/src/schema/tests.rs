use super::{
    RETIRED_V39_TABLES, SCHEMA_VERSION, SchemaError, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES,
    V40_TABLES, V42_TABLES, V44_TABLES, V45_TABLES, V50_TABLES, V51_TABLES, V52_TABLES, V56_TABLES,
    V58_TABLES, V59_TABLES, V60_TABLES, V61_TABLES, V63_TABLES, build_schema_version, migrate,
    parse_schema_build_label, schema_build_label, verify_current_reader,
};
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
async fn a_fresh_database_creates_the_schema_sixty_one_baseline_and_additive_objects() {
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
    {
        assert!(table_exists(&mut connection, table).await, "{table}");
    }
    assert!(table_exists(&mut connection, "messages_fts").await);
    assert!(index_exists(&mut connection, "runs_active_bot_chat").await);
    assert!(index_exists(&mut connection, "accounts_name_lower").await);
    assert_digest_watermark_shape(&mut connection).await;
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

#[tokio::test]
async fn upgrades_a_schema_sixty_one_database_through_sixty_two_and_sixty_three() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    for table in V63_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("DROP INDEX runs_active_bot_chat")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 61")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '61' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
         VALUES ('kept', 'Kept', 'hash', 1, 0)",
    )
    .execute(&mut connection)
    .await
    .unwrap();

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    assert!(table_exists(&mut connection, "digest_watermarks").await);
    assert_digest_watermark_shape(&mut connection).await;
    assert!(index_exists(&mut connection, "runs_active_bot_chat").await);
    let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts WHERE id = 'kept'")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(kept, 1, "upgrade preserves existing rows");
}

#[tokio::test]
async fn upgrades_a_schema_sixty_two_database_to_sixty_three_and_adds_digest_watermarks() {
    let mut connection = connection().await;
    migrate(&mut connection).await.unwrap();
    sqlx::query("DROP TABLE digest_watermarks")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 62")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '62' WHERE key = 'min_reader_version'")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
         VALUES ('kept', 'Kept', 'hash', 1, 0)",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    assert!(index_exists(&mut connection, "runs_active_bot_chat").await);

    migrate(&mut connection).await.unwrap();

    assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
    assert_eq!(min_reader_version(&mut connection).await, SCHEMA_VERSION);
    assert_digest_watermark_shape(&mut connection).await;
    assert!(index_exists(&mut connection, "runs_active_bot_chat").await);
    let rowid: i64 = sqlx::query_scalar(
        "INSERT INTO digest_watermarks (user_id, seen_seq, seen_at) \
         VALUES ('u1', 5, 100) RETURNING rowid",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert!(rowid > 0, "digest_watermarks keeps a standard rowid");
    assert!(
        sqlx::query(
            "INSERT INTO digest_watermarks (user_id, seen_seq, seen_at) VALUES ('u1', 6, 200)"
        )
        .execute(&mut connection)
        .await
        .is_err(),
        "one watermark row per User"
    );
    let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts WHERE id = 'kept'")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(kept, 1, "upgrade preserves existing rows");
    // Re-running is idempotent and preserves stored watermarks.
    migrate(&mut connection).await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM digest_watermarks")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn refuses_a_schema_older_than_the_supported_baseline() {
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

    // An upgrade that would advance a schema 62 database with a missing
    // baseline table is rolled back instead of committing schema 63 over
    // damage.
    let mut opened = connection().await;
    migrate(&mut opened).await.unwrap();
    for table in ["user_locales", "digest_watermarks"] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&mut opened)
            .await
            .unwrap();
    }
    sqlx::query("PRAGMA user_version = 62")
        .execute(&mut opened)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '62' WHERE key = 'min_reader_version'")
        .execute(&mut opened)
        .await
        .unwrap();
    let error = migrate(&mut opened).await.unwrap_err();
    assert!(error.to_string().contains("user_locales"), "{error}");
    assert_eq!(user_version(&mut opened).await, 62);
    assert_eq!(min_reader_version(&mut opened).await, 62);
    assert!(
        !table_exists(&mut opened, "digest_watermarks").await,
        "the rolled-back upgrade must not keep the additive schema 63 table"
    );

    // Projection tables are not part of the auxiliary catalog: a missing
    // projection table is handled by the projection layer's missing_core check,
    // not by migrate.
    for table in ["questions", "file_scopes"] {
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
