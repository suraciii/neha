use super::{SqliteDurability, SqliteOpenOptions, SqliteStore};
use crate::schema::{SCHEMA_VERSION, sqlite_template};
use crate::store::RecordBackend as _;

/// The template is an optimization; the cold migration path must keep
/// creating a complete current database on its own.
#[tokio::test]
async fn a_cold_database_migrates_through_the_whole_chain() {
    let directory = tempfile::TempDir::new().unwrap();
    let path = directory.path().join("neha.sqlite3");
    let store = SqliteStore::open_with_options(
        &path,
        None,
        SqliteOpenOptions::fast_for_test().without_template(),
    )
    .await
    .unwrap();

    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", path.display()))
        .await
        .unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let scope: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'space_scope'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(store.space_scope(), scope);
    pool.close().await;
}

#[tokio::test]
async fn durable_open_defaults_to_synchronous_normal_and_fast_uses_off() {
    let directory = tempfile::TempDir::new().unwrap();
    let durable_path = directory.path().join("durable.sqlite3");
    let durable = SqliteStore::open(&durable_path).await.unwrap();
    let durable_sync: i64 = sqlx::query_scalar("PRAGMA synchronous")
        .fetch_one(&durable.reader)
        .await
        .unwrap();
    assert_eq!(
        durable_sync, 1,
        "Durable mode must use PRAGMA synchronous=NORMAL"
    );

    let fast_path = directory.path().join("fast.sqlite3");
    let fast = SqliteStore::open_with_options(
        &fast_path,
        None,
        SqliteOpenOptions {
            durability: SqliteDurability::Fast,
            use_template: true,
        },
    )
    .await
    .unwrap();
    let fast_sync: i64 = sqlx::query_scalar("PRAGMA synchronous")
        .fetch_one(&fast.reader)
        .await
        .unwrap();
    assert_eq!(fast_sync, 0, "Fast mode must use PRAGMA synchronous=OFF");
}

#[tokio::test]
async fn a_template_database_opens_in_wal_mode_at_the_current_schema() {
    let directory = tempfile::TempDir::new().unwrap();
    let copied = directory.path().join("template-copy.sqlite3");
    assert!(
        sqlite_template::copy_to(&copied).await,
        "the pre-migrated SQLite template must build and copy cleanly"
    );
    assert!(
        sqlite_template::path().is_file(),
        "the shared template file must be published in TMPDIR"
    );

    let path = directory.path().join("neha.sqlite3");
    let store = SqliteStore::open_with_options(&path, None, SqliteOpenOptions::fast_for_test())
        .await
        .unwrap();

    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", path.display()))
        .await
        .unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
    let min_reader: String =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'min_reader_version'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(min_reader, SCHEMA_VERSION.to_string());
    let has_event_index: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'events_kind_seq'",
    )
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert!(
        has_event_index.is_some(),
        "the template copy must include the baseline indexes"
    );
    let scope: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'space_scope'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(store.space_scope(), scope);
    let mut reader = store.reader.acquire().await.unwrap();
    let cache_size: i64 = sqlx::query_scalar("PRAGMA cache_size")
        .fetch_one(&mut *reader)
        .await
        .unwrap();
    let temp_store: i64 = sqlx::query_scalar("PRAGMA temp_store")
        .fetch_one(&mut *reader)
        .await
        .unwrap();
    assert_eq!(cache_size, -16384, "a 16 MiB SQLite page cache");
    assert_eq!(temp_store, 2, "temporary tables stay in memory");
    drop(reader);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_reopen_converges_legacy_standing_work_index_and_reads_legacy_rows() {
    use neha::id::Id;
    use neha::record::{Author, EventKind};
    use neha::seq::Seq;
    use neha_record::store::ReadBackend as _;
    use tempfile::tempdir;

    let directory = tempdir().unwrap();
    let path = directory.path().join("legacy-standing.sqlite3");
    let store = SqliteStore::open(&path).await.unwrap();
    drop(store);

    let user = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let work = Id::new();
    let run = Id::new();
    let command = Id::new();
    let message = Id::new();

    // Simulate a pre-#1437 database: old single-value partial index,
    // legacy `neha.standing_work.added` & `neha.run.queued` events, and a
    // projected `runs` row with `origin = 'standing_work'`.
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", path.display()))
        .await
        .unwrap();
    sqlx::query("DROP INDEX runs_standing_active")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE INDEX runs_standing_active ON runs(standing_work_id, seq) \
             WHERE origin = 'standing_work' AND status IN ('queued', 'running', 'waiting')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let added_data = serde_json::json!({
        "work": work,
        "bot": bot,
        "conversation": chat,
        "creator": user,
        "name": "Daily brief",
        "trigger": {"kind": "schedule", "daily": {"time": "09:00"}},
        "prompt": "Summarize overnight activity.",
        "time_zone": "UTC",
    })
    .to_string();
    let queued_data = serde_json::json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": command,
        "message": message,
        "origin": "standing_work",
        "standing_work": work,
        "standing_instruction": "Summarize overnight activity.",
    })
    .to_string();
    let bot_author = serde_json::to_string(&Author::Bot(bot)).unwrap();
    sqlx::query(
        "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
             VALUES (1, 'neha.standing_work.added', 'presentation', 1, 1000, ?, ?, ?, ?), \
                    (2, 'neha.run.queued', 'presentation', 1, 2000, ?, ?, ?, ?)",
    )
    .bind(&bot_author)
    .bind(user.to_string())
    .bind(command.to_string())
    .bind(&added_data)
    .bind(&bot_author)
    .bind(user.to_string())
    .bind(command.to_string())
    .bind(&queued_data)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO runs \
             (run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
              standing_work_id, status, seq, usage_seq, cwd_writable, \
              usage_uncached_input, usage_cache_read, usage_cache_write, \
              usage_output, usage_reasoning, steps_json, plan_json) \
             VALUES (?, ?, ?, ?, ?, ?, 'standing_work', 0, ?, 'running', 2, 0, 0, \
                     0, 0, 0, 0, 0, '[]', '[]')",
    )
    .bind(run.to_string())
    .bind(chat.to_string())
    .bind(bot.to_string())
    .bind(user.to_string())
    .bind(command.to_string())
    .bind(message.to_string())
    .bind(work.to_string())
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    // Reopening must converge `runs_standing_active` and serve all reads.
    let reopened = SqliteStore::open(&path).await.unwrap();
    let page = reopened
        .events_from(Seq::ZERO, 10)
        .await
        .expect("legacy standing_work events decode cleanly");
    assert_eq!(page.events.len(), 2);
    assert_eq!(page.events[0].kind, EventKind::AutomationAdded);
    assert_eq!(page.events[1].kind, EventKind::RunQueued);

    let reader = reopened.reader();
    let active = reader
        .automation_active_runs(Some(work))
        .await
        .expect("INDEXED BY runs_standing_active succeeds after reopen");
    assert_eq!(active, vec![run]);
}
