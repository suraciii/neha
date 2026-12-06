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

use super::{AppendRequest, ProjectedStore, Store};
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
