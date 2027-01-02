use neha::id::Id;
use neha::seq::Seq;
use serde_json::json;
use sqlx::sqlite::SqlitePoolOptions;

use super::{ReadBackend, SqliteReader};
use crate::projection::RunScope;
use crate::schema;
use neha_record::state::ReadSet;
use neha_record::state::cold_read::{COLD_READ_CHUNK, ColdReadRequest};
use std::collections::BTreeSet;

const _: () = assert!(
    COLD_READ_CHUNK < 999,
    "a chunk must fit SQLite's variable cap"
);

async fn pool() -> sqlx::SqlitePool {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let mut connection = pool.acquire().await.unwrap();
    schema::migrate(&mut connection).await.unwrap();
    drop(connection);
    pool
}

async fn insert_markers(pool: &sqlx::SqlitePool, last_seq: Option<&str>, _retired: Option<&str>) {
    if let Some(value) = last_seq {
        sqlx::query("UPDATE meta SET value = ? WHERE key = 'last_seq'")
            .bind(value)
            .execute(pool)
            .await
            .unwrap();
    }
}

async fn insert_file(pool: &sqlx::SqlitePool, file: Id, chat: Id, at: i64) {
    sqlx::query(
        "INSERT INTO file_scopes \
             (chat_id, file_id, name, name_folded, media_type, sha256, size, author, \
              acting_id, at, seq) \
             VALUES (?, ?, 'report.csv', 'report.csv', 'text/csv', ?, 1, ?, NULL, 0, ?)",
    )
    .bind(chat.to_string())
    .bind(file.to_string())
    .bind("a".repeat(64))
    .bind(json!({"kind": "user", "id": Id::new()}).to_string())
    .bind(at)
    .execute(pool)
    .await
    .unwrap();
}

fn request(
    expected: i64,
    ids: impl IntoIterator<Item = Id>,
    scopes: impl IntoIterator<Item = Id>,
    pairs: &[(Id, Id)],
) -> ColdReadRequest {
    let mut read_set = ReadSet::default();
    for (file, chat) in pairs {
        read_set.insert_file(*file, *chat);
    }
    ColdReadRequest {
        expected_seq: Seq::from_i64(expected).unwrap(),
        file_ids: ids.into_iter().collect(),
        file_scopes: scopes.into_iter().collect(),
        read_set,
        run_scopes: Vec::new(),
        ..ColdReadRequest::default()
    }
}

fn run_request(expected: i64, scopes: Vec<RunScope>) -> ColdReadRequest {
    ColdReadRequest {
        expected_seq: Seq::from_i64(expected).unwrap(),
        file_ids: BTreeSet::new(),
        file_scopes: BTreeSet::new(),
        read_set: ReadSet::default(),
        run_scopes: scopes,
        ..ColdReadRequest::default()
    }
}

async fn insert_run(pool: &sqlx::SqlitePool, run: Id, chat: Id, bot: Id, status: &str, seq: i64) {
    sqlx::query(
            "INSERT INTO runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, usage_web_search_requests, steps_json, \
                 plan_json, delivered\
             ) VALUES (?, ?, ?, ?, ?, ?, 'user', 0, ?, ?, 0, 0, 0, 0, 0, 0, 0, 0, '[]', \
                       '[]', 0)",
        )
        .bind(run.to_string())
        .bind(chat.to_string())
        .bind(bot.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(status)
        .bind(seq)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn cold_read_names_the_runs_and_active_runs_each_cascade_scope_removes() {
    let pool = pool().await;
    insert_markers(
        &pool,
        Some("5"),
        Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
    )
    .await;
    let (bot, other_bot) = (Id::new(), Id::new());
    let (chat_a, chat_b, other_chat) = (Id::new(), Id::new(), Id::new());
    let (bot_run, foreign_run, chat_run, unrelated) = (Id::new(), Id::new(), Id::new(), Id::new());
    insert_run(&pool, bot_run, other_chat, bot, "running", 1).await;
    insert_run(&pool, foreign_run, chat_a, other_bot, "running", 2).await;
    insert_run(&pool, chat_run, chat_b, bot, "waiting", 3).await;
    insert_run(&pool, unrelated, other_chat, other_bot, "running", 4).await;

    let reader = SqliteReader::from_pool(pool.clone());
    let scope = RunScope::Bot {
        bot,
        chats: vec![chat_a, chat_b],
    };
    let batch = reader
        .read_cold(run_request(5, vec![scope.clone()]))
        .await
        .unwrap();
    assert_eq!(
        batch.cold.run_ids.get(&scope),
        Some(&BTreeSet::from([bot_run, foreign_run, chat_run]))
    );
    // Only the Bot's own active Runs may refuse the deletion. The
    // foreign Bot's active Run in its private Chat is removed with the
    // Chat but never guards it.
    assert_eq!(
        batch.cold.active_run_ids.get(&scope),
        Some(&BTreeSet::from([bot_run, chat_run]))
    );
    assert!(
        !batch
            .cold
            .active_run_ids
            .get(&scope)
            .is_some_and(|active| active.contains(&foreign_run))
    );

    let chat_scope = RunScope::Chats(vec![chat_a]);
    let batch = reader
        .read_cold(run_request(5, vec![chat_scope.clone()]))
        .await
        .unwrap();
    assert_eq!(
        batch.cold.run_ids.get(&chat_scope),
        Some(&BTreeSet::from([foreign_run]))
    );
    // A Chat scope feeds no activity guard.
    assert!(!batch.cold.active_run_ids.contains_key(&chat_scope));

    let empty_scope = RunScope::Bot {
        bot: Id::new(),
        chats: Vec::new(),
    };
    let batch = reader
        .read_cold(run_request(5, vec![empty_scope.clone()]))
        .await
        .unwrap();
    assert_eq!(batch.cold.run_ids.get(&empty_scope), Some(&BTreeSet::new()));
    assert_eq!(
        batch.cold.active_run_ids.get(&empty_scope),
        Some(&BTreeSet::new())
    );
}

#[tokio::test]
async fn cold_read_chunks_run_scopes_over_more_chats_than_one_statement() {
    let pool = pool().await;
    insert_markers(
        &pool,
        Some("9"),
        Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
    )
    .await;
    let (bot, decoy_chat) = (Id::new(), Id::new());
    let chats = (0..COLD_READ_CHUNK * 2 + 1)
        .map(|_| Id::new())
        .collect::<Vec<_>>();
    // The target Run sits in the last Chat chunk, so a reader that only
    // bound one statement would never see it.
    let target_chat = *chats.last().expect("Chat chunks");
    let target = Id::new();
    insert_run(&pool, target, target_chat, bot, "running", 1).await;
    let decoy = Id::new();
    insert_run(&pool, decoy, decoy_chat, bot, "running", 2).await;

    let reader = SqliteReader::from_pool(pool.clone());
    let scope = RunScope::Chats(chats);
    let batch = reader
        .read_cold(run_request(9, vec![scope.clone()]))
        .await
        .unwrap();
    assert_eq!(
        batch.cold.run_ids.get(&scope),
        Some(&BTreeSet::from([target]))
    );
    assert!(!batch.cold.active_run_ids.contains_key(&scope));
}

#[tokio::test]
async fn cold_read_reads_ids_and_file_scopes_from_one_snapshot() {
    let pool = pool().await;
    insert_markers(
        &pool,
        Some("5"),
        Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
    )
    .await;
    let (chat_a, chat_b) = (Id::new(), Id::new());
    let (by_id, by_scope, shared) = (Id::new(), Id::new(), Id::new());
    insert_file(&pool, by_id, chat_a, 1).await;
    insert_file(&pool, by_scope, chat_a, 2).await;
    insert_file(&pool, shared, chat_b, 3).await;

    let reader = SqliteReader::from_pool(pool.clone());
    let batch = reader
        .read_cold(request(
            5,
            [by_id, shared, Id::new()],
            [chat_a],
            &[(by_id, chat_a), (shared, chat_b)],
        ))
        .await
        .unwrap();

    assert_eq!(batch.watermark, Seq::from_i64(5).unwrap());
    assert_eq!(batch.cold.files.len(), 3);
    assert_eq!(
        batch.cold.files.get_keyed(&(by_id, chat_a)).unwrap().id,
        by_id
    );
    assert_eq!(
        batch.cold.files.get_keyed(&(by_scope, chat_a)).unwrap().id,
        by_scope
    );
    assert_eq!(
        batch.cold.files.get_keyed(&(shared, chat_b)).unwrap().id,
        shared
    );
    assert!(batch.read_set.allows_file(by_id, chat_a));
    assert!(batch.read_set.allows_file(by_scope, chat_a));
    assert!(batch.read_set.allows_file(shared, chat_b));
}

#[tokio::test]
async fn cold_read_reads_both_conversations_of_one_file_id() {
    let pool = pool().await;
    insert_markers(
        &pool,
        Some("5"),
        Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
    )
    .await;
    let (chat_a, chat_b) = (Id::new(), Id::new());
    let file = Id::new();
    insert_file(&pool, file, chat_a, 1).await;
    insert_file(&pool, file, chat_b, 2).await;

    let reader = SqliteReader::from_pool(pool.clone());
    let batch = reader
        .read_cold(request(5, [file], [], &[(file, chat_a), (file, chat_b)]))
        .await
        .unwrap();
    assert_eq!(batch.cold.files.len(), 2);
    assert_eq!(
        batch.cold.files.get_keyed(&(file, chat_a)).unwrap().chat,
        chat_a
    );
    assert_eq!(
        batch.cold.files.get_keyed(&(file, chat_b)).unwrap().chat,
        chat_b
    );
}

#[tokio::test]
async fn cold_read_reports_a_missing_file_as_absent_not_unloaded() {
    let pool = pool().await;
    insert_markers(
        &pool,
        Some("5"),
        Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
    )
    .await;
    let (chat, file) = (Id::new(), Id::new());
    let reader = SqliteReader::from_pool(pool.clone());

    let batch = reader
        .read_cold(request(5, [file], [chat], &[(file, chat)]))
        .await
        .unwrap();
    assert!(batch.cold.files.is_empty());
    assert!(batch.read_set.allows_file(file, chat));
}

#[tokio::test]
async fn cold_read_reports_a_stale_projection_without_reading_files() {
    let pool = pool().await;
    insert_markers(
        &pool,
        Some("7"),
        Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
    )
    .await;
    insert_file(&pool, Id::new(), Id::new(), 1).await;

    let reader = SqliteReader::from_pool(pool.clone());
    let batch = reader
        .read_cold(request(5, [Id::new()], [Id::new()], &[]))
        .await
        .unwrap();
    assert_eq!(batch.watermark, Seq::from_i64(7).unwrap());
    assert!(batch.cold.files.is_empty());
}

#[tokio::test]
async fn cold_read_chunks_more_ids_than_one_statement() {
    let pool = pool().await;
    insert_markers(
        &pool,
        Some("9"),
        Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
    )
    .await;
    let chat = Id::new();
    let count = COLD_READ_CHUNK * 2 + 1;
    let mut ids = Vec::with_capacity(count);
    for index in 0..count {
        let id = Id::new();
        insert_file(&pool, id, chat, index as i64 + 1).await;
        ids.push(id);
    }

    let pairs = ids.iter().map(|id| (*id, chat)).collect::<Vec<_>>();
    let reader = SqliteReader::from_pool(pool.clone());
    let batch = reader
        .read_cold(request(9, [], [chat], &pairs))
        .await
        .unwrap();
    assert_eq!(batch.cold.files.len(), count);
    assert_eq!(count, 1_001);
}

#[tokio::test]
async fn cold_read_point_reads_only_the_requested_conversation() {
    let pool = pool().await;
    insert_markers(
        &pool,
        Some("5"),
        Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
    )
    .await;
    let (chat_a, unrelated_chat) = (Id::new(), Id::new());
    let file = Id::new();
    insert_file(&pool, file, chat_a, 1).await;
    // A row in another Conversation for the same File ID is not part of
    // this point read and must not be connected to it.
    insert_file(&pool, file, unrelated_chat, 2).await;

    let reader = SqliteReader::from_pool(pool.clone());
    let batch = reader
        .read_cold(request(5, [], [], &[(file, chat_a)]))
        .await
        .unwrap();
    assert_eq!(batch.cold.files.len(), 1);
    assert!(batch.cold.files.get_keyed(&(file, chat_a)).is_some());
    assert!(
        batch
            .cold
            .files
            .get_keyed(&(file, unrelated_chat))
            .is_none()
    );
    assert!(batch.read_set.allows_file(file, chat_a));
    assert!(!batch.read_set.allows_file(file, unrelated_chat));
}
