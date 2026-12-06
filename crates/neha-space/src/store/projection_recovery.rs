//! Recovery behavior through the real ProjectedStore open/append entry points.

use std::collections::BTreeMap;
use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::seq::Seq;
use serde_json::json;
use sqlx::Row;
use sqlx::{Value, ValueRef};
use tempfile::tempdir;

use super::{AppendRequest, ProjectedStore, Store, StoreError};
use crate::home::Home;

const PROJECTION_TABLES: [&str; 13] = [
    "proj_messages",
    "proj_threads",
    "proj_files",
    "proj_runs",
    "proj_run_actions",
    "proj_approvals",
    "proj_questions",
    "proj_pages",
    "proj_page_versions",
    "proj_compactions",
    "proj_tasks",
    "proj_standing_firings",
    "proj_group_bot_activity",
];

const REPLAY_AUTHORITY_EVENTS: usize = 260;

async fn sqlite_fixture() -> (tempfile::TempDir, Home, Arc<Store>, Arc<ProjectedStore>) {
    let directory = tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
    (directory, home, record, projected)
}

async fn sqlite_pool(directory: &tempfile::TempDir) -> sqlx::SqlitePool {
    let url = format!(
        "sqlite://{}",
        directory
            .path()
            .join("db")
            .join(crate::SPACE_DATABASE_FILE)
            .display()
    );
    sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap()
}

fn joined(user: Id, name: &str) -> EventDraft {
    EventDraft::new(
        EventKind::UserJoined,
        Author::User(user),
        json!({"display_name":name,"is_admin":false}),
    )
}

fn invitation() -> EventDraft {
    EventDraft::new(
        EventKind::InvitationChanged,
        Author::User(Id::new()),
        json!({}),
    )
}

fn gap_after(authority_count: usize) -> bool {
    authority_count.is_multiple_of(50) || authority_count == 256
}

fn recovery_corpus() -> Vec<EventDraft> {
    let owner = Id::new();
    let skill = Id::new();
    let group = Id::new();
    let message = Id::new();
    vec![
        joined(owner, "Owner"),
        EventDraft::new(
            EventKind::SkillAdded,
            Author::User(owner),
            json!({
                "skill":skill,"library":"space","name":"recovery-skill",
                "description":"Recovery skill","body":"Recover the projection."
            }),
        ),
        EventDraft::new(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group":group,"owner":owner,"name":"Recovery"}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message":message,"chat":group,"text":"Recovery needle"}),
        ),
    ]
}

async fn marker(pool: &sqlx::SqlitePool, key: &str) -> Option<String> {
    sqlx::query_scalar("SELECT value FROM meta WHERE key = ?")
        .bind(key)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn sqlite_dump(pool: &sqlx::SqlitePool) -> BTreeMap<String, Vec<String>> {
    let mut dump = BTreeMap::new();
    for table in ["space_entities"]
        .into_iter()
        .chain(PROJECTION_TABLES)
        .chain(["proj_messages_fts"])
    {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!("SELECT * FROM {table}")))
            .fetch_all(pool)
            .await
            .unwrap();
        let mut values = rows
            .iter()
            .map(|row| {
                (0..row.len())
                    .map(|index| {
                        let value = row.try_get_raw(index).unwrap().to_owned();
                        if value.is_null() {
                            "null".to_owned()
                        } else if let Ok(value) = value.try_decode::<i64>() {
                            format!("i:{value}")
                        } else if let Ok(value) = value.try_decode::<f64>() {
                            format!("r:{value}")
                        } else if let Ok(value) = value.try_decode::<String>() {
                            format!("t:{value}")
                        } else if let Ok(value) = value.try_decode::<Vec<u8>>() {
                            format!("b:{}", hex(&value))
                        } else {
                            panic!("unsupported SQLite value in projection dump")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .collect::<Vec<_>>();
        values.sort();
        dump.insert(table.to_owned(), values);
    }
    dump
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn close_sqlite(record: Arc<Store>, projected: Arc<ProjectedStore>) {
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
}

#[tokio::test]
async fn sqlite_marker_trust_repairs_missing_stale_ahead_corrupt_and_bad_dto() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:corpus".to_owned(),
            recovery_corpus(),
        ))
        .await
        .unwrap();
    let expected_state = serde_json::to_value(&*projected.shared_state().lock().unwrap()).unwrap();
    let pool = sqlite_pool(&directory).await;
    let expected_dump = sqlite_dump(&pool).await;
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("4"));
    close_sqlite(record, projected).await;

    for case in [
        "missing",
        "stale",
        "ahead",
        "corrupt",
        "manifest",
        "bad_dto",
        "missing_settings",
        "unknown_kind",
        "unknown_version",
        "identity_mismatch",
        "active_run_orphan",
        "authority",
    ] {
        // This is a valid extra User DTO. If startup trusts a bad marker, it
        // survives; a real rebuild removes it with the rest of the old cache.
        let sentinel = Id::new();
        sqlx::query(
            "INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
             VALUES ('user', ?, 1, ?, 4)",
        )
        .bind(sentinel.to_string())
        .bind(json!({"entity":"user","id":sentinel}).to_string())
        .execute(&pool)
        .await
        .unwrap();
        match case {
            "missing" => {
                sqlx::query("DELETE FROM meta WHERE key = 'projection_seq'")
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "stale" | "ahead" | "corrupt" => {
                let value = match case {
                    "stale" => "0",
                    "ahead" => "99",
                    _ => "broken",
                };
                sqlx::query("UPDATE meta SET value = ? WHERE key = 'projection_seq'")
                    .bind(value)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "manifest" => {
                sqlx::query(
                    "UPDATE meta SET value = '999' WHERE key = 'hot_state_manifest_version'",
                )
                .execute(&pool)
                .await
                .unwrap();
            }
            "bad_dto" => {
                sqlx::query("UPDATE space_entities SET data_json = '{' WHERE kind = 'user'")
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "missing_settings" => {
                sqlx::query("DELETE FROM space_entities WHERE kind = 'space_settings'")
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "unknown_kind" => {
                sqlx::query(
                    "INSERT INTO space_entities \
                     (kind, entity_id, dto_version, data_json, updated_seq) \
                     VALUES ('future_kind', 'future', 1, '{}', 4)",
                )
                .execute(&pool)
                .await
                .unwrap();
            }
            "unknown_version" => {
                sqlx::query("UPDATE space_entities SET dto_version = 999 WHERE kind = 'user'")
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "identity_mismatch" => {
                sqlx::query(
                    "UPDATE space_entities SET data_json = ? \
                     WHERE kind = 'user' AND entity_id = ?",
                )
                .bind(json!({"entity":"user","id":Id::new()}).to_string())
                .bind(sentinel.to_string())
                .execute(&pool)
                .await
                .unwrap();
            }
            "active_run_orphan" => {
                let run = Id::new();
                sqlx::query(
                    "INSERT INTO space_entities \
                     (kind, entity_id, dto_version, data_json, updated_seq) \
                     VALUES ('run_step', ?, 1, ?, 4)",
                )
                .bind(json!([run, 0]).to_string())
                .bind(json!({"entity":"run_step","run":run,"index":0}).to_string())
                .execute(&pool)
                .await
                .unwrap();
            }
            "authority" => {
                sqlx::query(
                    "UPDATE meta SET value = '999' WHERE key = 'max_authority_kind_version'",
                )
                .execute(&pool)
                .await
                .unwrap();
            }
            _ => unreachable!(),
        }

        let record = Arc::new(Store::open(&home).await.unwrap());
        let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
        assert_eq!(
            serde_json::to_value(&*projected.shared_state().lock().unwrap()).unwrap(),
            expected_state,
            "{case} rebuilt the wrong State"
        );
        assert_eq!(
            marker(&pool, "projection_seq").await.as_deref(),
            Some("4"),
            "{case}"
        );
        assert_eq!(
            marker(&pool, "hot_state_manifest_version").await.as_deref(),
            Some("1"),
            "{case}"
        );
        let sentinel_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM space_entities WHERE kind = 'user' AND entity_id = ?",
        )
        .bind(sentinel.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(sentinel_rows, 0, "{case} trusted a stale cache row");
        assert_eq!(sqlite_dump(&pool).await, expected_dump, "{case}");
        close_sqlite(record, projected).await;
    }
    pool.close().await;
}

#[tokio::test]
async fn sqlite_seq0_fresh_needs_no_rebuild_but_corrupt_empty_cache_rebuilds() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let pool = sqlite_pool(&directory).await;
    assert_eq!(projected.seq(), Seq::ZERO);
    assert_eq!(marker(&pool, "projection_seq").await, None);
    let settings: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_entities WHERE kind = 'space_settings'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(settings, 0, "a fresh Space should not rebuild");
    close_sqlite(record, projected).await;

    sqlx::query("INSERT INTO meta (key, value) VALUES ('projection_seq', 'broken')")
        .execute(&pool)
        .await
        .unwrap();
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
    assert_eq!(projected.seq(), Seq::ZERO);
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("0"));
    let settings: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_entities \
         WHERE kind = 'space_settings' AND entity_id = 'singleton'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(settings, 1);
    close_sqlite(record, projected).await;

    sqlx::query(
        "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
         VALUES (1, 'invitation_changed', 'presentation', 1, 0, '{}', NULL, NULL, '{}')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let record = Arc::new(Store::open(&home).await.unwrap());
    assert!(ProjectedStore::open(Arc::clone(&record)).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
    pool.close().await;
}

#[tokio::test]
async fn sqlite_rebuild_failure_leaves_no_marker_and_retry_converges() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:failure-corpus".to_owned(),
            recovery_corpus(),
        ))
        .await
        .unwrap();
    let expected_state = serde_json::to_value(&*projected.shared_state().lock().unwrap()).unwrap();
    close_sqlite(record, projected).await;
    let pool = sqlite_pool(&directory).await;
    sqlx::query("DELETE FROM meta WHERE key = 'projection_seq'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_rebuild_marker BEFORE INSERT ON meta \
         WHEN NEW.key = 'projection_seq' \
         BEGIN SELECT RAISE(ABORT, 'injected rebuild marker failure'); END",
    )
    .execute(&pool)
    .await
    .unwrap();

    let record = Arc::new(Store::open(&home).await.unwrap());
    assert!(ProjectedStore::open(Arc::clone(&record)).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
    assert_eq!(marker(&pool, "projection_seq").await, None);
    let entities: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_entities")
        .fetch_one(&pool)
        .await
        .unwrap();
    let messages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proj_messages")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        entities > 0,
        "the failed rebuild had no replayed entity rows"
    );
    assert!(
        messages > 0,
        "the failed rebuild had no replayed projection rows"
    );

    sqlx::query("DROP TRIGGER reject_rebuild_marker")
        .execute(&pool)
        .await
        .unwrap();
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
    assert_eq!(
        serde_json::to_value(&*projected.shared_state().lock().unwrap()).unwrap(),
        expected_state
    );
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("4"));
    close_sqlite(record, projected).await;
    pool.close().await;
}

#[tokio::test]
async fn sqlite_raw_append_invalidates_marker_and_rebuild_restores_trust() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let first = Id::new();
    let second = Id::new();
    let third = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:planned".to_owned(),
            vec![joined(first, "First")],
        ))
        .await
        .unwrap();
    let pool = sqlite_pool(&directory).await;
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("1"));

    record
        .append(AppendRequest::new(
            Id::new(),
            "recovery:raw".to_owned(),
            vec![joined(second, "Second")],
        ))
        .await
        .unwrap();
    assert_eq!(marker(&pool, "projection_seq").await, None);
    record.enforce_projection_marker_guard_for_test();
    let error = projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:must-refuse".to_owned(),
            vec![joined(third, "Third")],
        ))
        .await
        .unwrap_err();
    assert!(matches!(error, StoreError::Closed), "{error}");
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(2).unwrap());
    assert_eq!(marker(&pool, "projection_seq").await, None);
    close_sqlite(record, projected).await;

    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
    assert_eq!(projected.shared_state().lock().unwrap().users.len(), 2);
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("2"));
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:after-rebuild".to_owned(),
            vec![joined(third, "Third")],
        ))
        .await
        .unwrap();
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("3"));
    close_sqlite(record, projected).await;
    pool.close().await;
}

#[tokio::test]
async fn sqlite_rebuild_allows_presentation_gaps_across_pages_and_marks_cursor() {
    let directory = tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let record = Store::open(&home).await.unwrap();
    let pool = sqlite_pool(&directory).await;
    for index in 0..REPLAY_AUTHORITY_EVENTS {
        record
            .append(AppendRequest::new(
                Id::new(),
                format!("replay:gap:{index}"),
                vec![invitation()],
            ))
            .await
            .unwrap();
        if gap_after(index + 1) {
            let seq = record.last_seq().await.unwrap().next().unwrap();
            sqlx::query(
                "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
                 VALUES (?, 'future_presentation', 'presentation', 1, 0, '{}', NULL, NULL, '{}')",
            )
            .bind(seq.as_i64())
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query("UPDATE meta SET value = ? WHERE key = 'last_seq'")
                .bind(seq.as_i64().to_string())
                .execute(&pool)
                .await
                .unwrap();
        }
    }
    let last = record.last_seq().await.unwrap().next().unwrap();
    sqlx::query(
        "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
         VALUES (?, 'future_presentation', 'presentation', 1, 0, '{}', NULL, NULL, '{}')",
    )
    .bind(last.as_i64())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE meta SET value = ? WHERE key = 'last_seq'")
        .bind(last.as_i64().to_string())
        .execute(&pool)
        .await
        .unwrap();
    record.close().await.unwrap();

    let last_authority: i64 =
        sqlx::query_scalar("SELECT MAX(seq) FROM events WHERE kind <> 'future_presentation'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(last_authority < last.as_i64());
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
    assert_eq!(projected.seq(), last);
    assert!(projected.shared_state().lock().unwrap().users.is_empty());
    assert_eq!(
        marker(&pool, "projection_seq").await.as_deref(),
        Some(last.as_i64().to_string().as_str())
    );
    let settings: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_entities WHERE kind = 'space_settings' AND entity_id = 'singleton'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(settings, 1);
    close_sqlite(record, projected).await;
    pool.close().await;
}

#[tokio::test]
async fn sqlite_rebuild_rejects_a_missing_physical_authority_row() {
    let directory = tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let record = Store::open(&home).await.unwrap();
    for index in 0..3 {
        record
            .append(AppendRequest::new(
                Id::new(),
                format!("replay:missing:{index}"),
                vec![invitation()],
            ))
            .await
            .unwrap();
    }
    record.close().await.unwrap();
    let pool = sqlite_pool(&directory).await;
    sqlx::query("DELETE FROM events WHERE seq = 2")
        .execute(&pool)
        .await
        .unwrap();

    let record = Arc::new(Store::open(&home).await.unwrap());
    assert!(ProjectedStore::open(Arc::clone(&record)).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
    assert_eq!(marker(&pool, "projection_seq").await, None);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_rebuild_rejects_extra_tail_before_appending_future_state() {
    let directory = tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let record = Store::open(&home).await.unwrap();
    for index in 0..2 {
        record
            .append(AppendRequest::new(
                Id::new(),
                format!("replay:extra:{index}"),
                vec![invitation()],
            ))
            .await
            .unwrap();
    }
    let pool = sqlite_pool(&directory).await;
    sqlx::query(
        "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
         VALUES (3, 'future_presentation', 'presentation', 1, 0, '{}', NULL, NULL, '{}')",
    )
    .execute(&pool)
    .await
    .unwrap();

    assert!(record.rebuild_projections().await.is_err());
    assert_eq!(marker(&pool, "projection_seq").await, None);
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(2).unwrap());
    drop(record);
    let record = Arc::new(Store::open(&home).await.unwrap());
    assert!(ProjectedStore::open(Arc::clone(&record)).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
    pool.close().await;
}

#[tokio::test]
async fn sqlite_trusted_startup_rejects_a_missing_middle_event() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let users = [Id::new(), Id::new(), Id::new()];
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:trusted-gap".to_owned(),
            users.iter().map(|user| joined(*user, "Trusted")).collect(),
        ))
        .await
        .unwrap();
    close_sqlite(record, projected).await;
    let pool = sqlite_pool(&directory).await;
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("3"));
    sqlx::query("DELETE FROM events WHERE seq = 2")
        .execute(&pool)
        .await
        .unwrap();

    let record = Arc::new(Store::open(&home).await.unwrap());
    assert!(ProjectedStore::open(Arc::clone(&record)).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
    pool.close().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_rebuild_allows_presentation_gaps_across_pages_and_marks_cursor() {
    let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
    let space = Id::new();
    let record = Store::open_postgres((*pool).clone(), space).await.unwrap();
    for index in 0..REPLAY_AUTHORITY_EVENTS {
        record
            .append(AppendRequest::new(
                Id::new(),
                format!("replay:pg-gap:{index}"),
                vec![invitation()],
            ))
            .await
            .unwrap();
        if gap_after(index + 1) {
            let seq = record.last_seq().await.unwrap().next().unwrap();
            crate::postgres::space_raw_query(
                space,
                "INSERT INTO events \
                 (space_id, seq, kind, class, version, at, author, acting, command, data) \
                 VALUES ($1, $2, 'future_presentation', 'presentation', 1, 0, '{}', NULL, NULL, '{}')",
            )
            .bind(*space.as_uuid())
            .bind(seq.as_i64())
            .execute(&*pool)
            .await
            .unwrap();
            crate::postgres::space_raw_query(
                space,
                "UPDATE space_cursors SET last_seq = $2 WHERE space_id = $1",
            )
            .bind(*space.as_uuid())
            .bind(seq.as_i64())
            .execute(&*pool)
            .await
            .unwrap();
        }
    }
    let last = record.last_seq().await.unwrap().next().unwrap();
    crate::postgres::space_raw_query(
        space,
        "INSERT INTO events \
         (space_id, seq, kind, class, version, at, author, acting, command, data) \
         VALUES ($1, $2, 'future_presentation', 'presentation', 1, 0, '{}', NULL, NULL, '{}')",
    )
    .bind(*space.as_uuid())
    .bind(last.as_i64())
    .execute(&*pool)
    .await
    .unwrap();
    crate::postgres::space_raw_query(
        space,
        "UPDATE space_cursors SET last_seq = $2 WHERE space_id = $1",
    )
    .bind(*space.as_uuid())
    .bind(last.as_i64())
    .execute(&*pool)
    .await
    .unwrap();
    record.close().await.unwrap();

    let last_authority: i64 = crate::postgres::space_raw_query_scalar(
        space,
        "SELECT MAX(seq) FROM events WHERE space_id = $1 AND kind <> 'future_presentation'",
    )
    .bind(*space.as_uuid())
    .fetch_one(&*pool)
    .await
    .unwrap();
    assert!(last_authority < last.as_i64());
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
    assert_eq!(projected.seq(), last);
    assert!(projected.shared_state().lock().unwrap().users.is_empty());
    let marker: String = crate::postgres::space_raw_query_scalar(
        space,
        "SELECT value FROM meta WHERE space_id = $1 AND key = 'projection_seq'",
    )
    .bind(*space.as_uuid())
    .fetch_one(&*pool)
    .await
    .unwrap();
    assert_eq!(marker, last.as_i64().to_string());
    let settings: i64 = crate::postgres::space_raw_query_scalar(
        space,
        "SELECT COUNT(*) FROM space_entities \
         WHERE space_id = $1 AND kind = 'space_settings' AND entity_id = 'singleton'",
    )
    .bind(*space.as_uuid())
    .fetch_one(&*pool)
    .await
    .unwrap();
    assert_eq!(settings, 1);
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_rebuild_rejects_a_missing_physical_authority_row() {
    let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
    let space = Id::new();
    let record = Store::open_postgres((*pool).clone(), space).await.unwrap();
    for index in 0..3 {
        record
            .append(AppendRequest::new(
                Id::new(),
                format!("replay:pg-missing:{index}"),
                vec![invitation()],
            ))
            .await
            .unwrap();
    }
    record.close().await.unwrap();
    crate::postgres::space_raw_query(space, "DELETE FROM events WHERE space_id = $1 AND seq = 2")
        .bind(*space.as_uuid())
        .execute(&*pool)
        .await
        .unwrap();

    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    assert!(ProjectedStore::open(Arc::clone(&record)).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
    let marker: Option<String> = crate::postgres::space_raw_query_scalar(
        space,
        "SELECT value FROM meta WHERE space_id = $1 AND key = 'projection_seq'",
    )
    .bind(*space.as_uuid())
    .fetch_optional(&*pool)
    .await
    .unwrap();
    assert_eq!(marker, None);
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_rebuild_rejects_extra_tail_before_appending_future_state() {
    let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
    let space = Id::new();
    let record = Store::open_postgres((*pool).clone(), space).await.unwrap();
    for index in 0..2 {
        record
            .append(AppendRequest::new(
                Id::new(),
                format!("replay:pg-extra:{index}"),
                vec![invitation()],
            ))
            .await
            .unwrap();
    }
    crate::postgres::space_raw_query(
        space,
        "INSERT INTO events \
         (space_id, seq, kind, class, version, at, author, acting, command, data) \
         VALUES ($1, 3, 'future_presentation', 'presentation', 1, 0, '{}', NULL, NULL, '{}')",
    )
    .bind(*space.as_uuid())
    .execute(&*pool)
    .await
    .unwrap();

    assert!(record.rebuild_projections().await.is_err());
    let marker: Option<String> = crate::postgres::space_raw_query_scalar(
        space,
        "SELECT value FROM meta WHERE space_id = $1 AND key = 'projection_seq'",
    )
    .bind(*space.as_uuid())
    .fetch_optional(&*pool)
    .await
    .unwrap();
    assert_eq!(marker, None);
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(2).unwrap());
    record.close().await.unwrap();

    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    assert!(ProjectedStore::open(Arc::clone(&record)).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_trusted_startup_rejects_a_missing_middle_event() {
    let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
    let space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
    let users = [Id::new(), Id::new(), Id::new()];
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-trusted-gap".to_owned(),
            users.iter().map(|user| joined(*user, "Trusted")).collect(),
        ))
        .await
        .unwrap();
    projected.checkpoint().await.unwrap();
    drop(projected);
    drop(record);
    crate::postgres::space_raw_query(space, "DELETE FROM events WHERE space_id = $1 AND seq = 2")
        .bind(*space.as_uuid())
        .execute(&*pool)
        .await
        .unwrap();

    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    assert!(ProjectedStore::open(Arc::clone(&record)).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_seq0_fresh_rejects_events_without_cursor() {
    let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
    let space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
    crate::postgres::space_raw_query(
        space,
        "INSERT INTO events \
         (space_id, seq, kind, class, version, at, author, acting, command, data) \
         VALUES ($1, 1, 'invitation_changed', 'presentation', 1, 0, '{}', NULL, NULL, '{}')",
    )
    .bind(*space.as_uuid())
    .execute(&*pool)
    .await
    .unwrap();

    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    assert!(ProjectedStore::open(Arc::clone(&record)).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_raw_append_marker_guard_returns_closed_until_rebuild() {
    let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
    let space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
    let first = Id::new();
    let second = Id::new();
    let third = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-planned".to_owned(),
            vec![joined(first, "First")],
        ))
        .await
        .unwrap();
    record
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-raw".to_owned(),
            vec![joined(second, "Second")],
        ))
        .await
        .unwrap();
    record.enforce_projection_marker_guard_for_test();
    let error = projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-must-refuse".to_owned(),
            vec![joined(third, "Third")],
        ))
        .await
        .unwrap_err();
    assert!(matches!(error, StoreError::Closed), "{error}");
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(2).unwrap());
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();

    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
    assert_eq!(projected.shared_state().lock().unwrap().users.len(), 2);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-after-rebuild".to_owned(),
            vec![joined(third, "Third")],
        ))
        .await
        .unwrap();
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(3).unwrap());
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_rebuild_failure_leaves_no_marker_and_retry_converges() {
    let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();
    let space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-corpus".to_owned(),
            recovery_corpus(),
        ))
        .await
        .unwrap();
    let expected_state = serde_json::to_value(&*projected.shared_state().lock().unwrap()).unwrap();
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();

    crate::postgres::space_raw_query(
        space,
        "DELETE FROM meta WHERE space_id = $1 AND key = 'projection_seq'",
    )
    .bind(*space.as_uuid())
    .execute(&*pool)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(
        "CREATE FUNCTION reject_rebuild_marker() RETURNS trigger LANGUAGE plpgsql \
         AS $$ BEGIN \
             IF NEW.key = 'projection_seq' THEN \
                 RAISE EXCEPTION 'injected rebuild marker failure'; \
             END IF; \
             RETURN NEW; \
         END; $$"
            .to_owned(),
    ))
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(
        "CREATE TRIGGER reject_rebuild_marker BEFORE INSERT ON meta \
         FOR EACH ROW EXECUTE FUNCTION reject_rebuild_marker()"
            .to_owned(),
    ))
    .execute(&admin)
    .await
    .unwrap();

    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    assert!(ProjectedStore::open(Arc::clone(&record)).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
    let marker: Option<String> = crate::postgres::space_raw_query_scalar(
        space,
        "SELECT value FROM meta WHERE space_id = $1 AND key = 'projection_seq'",
    )
    .bind(*space.as_uuid())
    .fetch_optional(&*pool)
    .await
    .unwrap();
    assert_eq!(marker, None);
    let entities: i64 = crate::postgres::space_raw_query_scalar(
        space,
        "SELECT COUNT(*) FROM space_entities WHERE space_id = $1",
    )
    .bind(*space.as_uuid())
    .fetch_one(&*pool)
    .await
    .unwrap();
    assert!(
        entities > 0,
        "the failed rebuild had no replayed entity rows"
    );

    sqlx::query(sqlx::AssertSqlSafe(
        "DROP TRIGGER reject_rebuild_marker ON meta".to_owned(),
    ))
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(
        "DROP FUNCTION reject_rebuild_marker()".to_owned(),
    ))
    .execute(&admin)
    .await
    .unwrap();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
    assert_eq!(
        serde_json::to_value(&*projected.shared_state().lock().unwrap()).unwrap(),
        expected_state
    );
    let marker: String = crate::postgres::space_raw_query_scalar(
        space,
        "SELECT value FROM meta WHERE space_id = $1 AND key = 'projection_seq'",
    )
    .bind(*space.as_uuid())
    .fetch_one(&*pool)
    .await
    .unwrap();
    assert_eq!(marker, "4");
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
    admin.close().await;
}
