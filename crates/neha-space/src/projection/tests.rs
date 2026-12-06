//! Projection planner and writer behavior tests.

use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::seq::Seq;
use neha::time::Timestamp;
use serde_json::json;
use sqlx::Acquire as _;
use sqlx::Row;
use tempfile::tempdir;

use crate::home::Home;
use crate::store::{AppendRequest, ProjectedStore, Store};

use super::write_sqlite_projections as write_projections;
use super::*;

async fn sqlite_store() -> (tempfile::TempDir, Arc<Store>, Arc<ProjectedStore>) {
    let directory = tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
    (directory, record, projected)
}

async fn pool(directory: &tempfile::TempDir) -> sqlx::SqlitePool {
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

async fn count(pool: &sqlx::SqlitePool, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
        .fetch_one(pool)
        .await
        .unwrap()
}

struct PrivateIds {
    owner: Id,
    bot: Id,
    computer: Id,
    chat: Id,
    file: Id,
    root: Id,
    run: Id,
    action: Id,
    approval: Id,
    question: Id,
    card_message: Id,
    page: Id,
}

fn private_corpus() -> (Vec<EventDraft>, PrivateIds) {
    let ids = PrivateIds {
        owner: Id::new(),
        bot: Id::new(),
        computer: Id::new(),
        chat: Id::new(),
        file: Id::new(),
        root: Id::new(),
        run: Id::new(),
        action: Id::new(),
        approval: Id::new(),
        question: Id::new(),
        card_message: Id::new(),
        page: Id::new(),
    };
    let run = json!({
        "run": ids.run, "chat": ids.chat, "bot": ids.bot,
        "command": Id::new(), "message": ids.root,
    });
    let drafts = vec![
        EventDraft::new(EventKind::UserJoined, Author::User(ids.owner), json!({"display_name":"Owner","is_admin":true})),
        EventDraft::new(EventKind::ComputerCreated, Author::User(ids.owner), json!({"computer":ids.computer,"owner":ids.owner,"kind":"hosted","workspace":"/tmp/run"})),
        EventDraft::new(EventKind::BotCreated, Author::User(ids.owner), json!({"bot":ids.bot,"owner":ids.owner,"name":"Scout","computer":ids.computer,"chat":ids.chat})),
        EventDraft::new(EventKind::ChatCreated, Author::User(ids.owner), json!({"chat":ids.chat,"owner":ids.owner,"bot":ids.bot})),
        EventDraft::new(EventKind::FileAdded, Author::User(ids.owner), json!({"file":ids.file,"chat":ids.chat,"name":"Grüße.csv","media_type":"text/csv","size":7,"sha256":"a".repeat(64)})),
        EventDraft::new(EventKind::MessageAdded, Author::User(ids.owner), json!({"message":ids.root,"chat":ids.chat,"text":"Grüße Σ 中文 %_\\"})),
        EventDraft::new(EventKind::RunQueued, Author::Bot(ids.bot), run.clone()).acting(ids.owner),
        EventDraft::new(EventKind::RunStarted, Author::Bot(ids.bot), run.clone()).acting(ids.owner),
        EventDraft::new(EventKind::RunAccess, Author::Bot(ids.bot), json!({"run":ids.run,"full_access":false,"grants":[],"cwd_writable":false})).acting(ids.owner),
        EventDraft::new(EventKind::RunReply, Author::Bot(ids.bot), json!({"run":ids.run,"step":1,"content":"Working","calls":[{"call":"call-1","tool":"shell","arguments":{"command":"true"}}],"usage":{"uncached_input":3,"cache_read":4,"cache_write":5,"output":6,"reasoning":7}})).acting(ids.owner),
        EventDraft::new(EventKind::RunStep, Author::Bot(ids.bot), json!({"run":ids.run,"step":1,"tool_calls":1})).acting(ids.owner),
        EventDraft::new(EventKind::ActionStarted, Author::Bot(ids.bot), json!({"run":ids.run,"step":1,"action":ids.action,"tool":"shell","arguments":{"command":"true"}})).acting(ids.owner),
        EventDraft::new(EventKind::ActionFinished, Author::Bot(ids.bot), json!({"run":ids.run,"step":1,"action":ids.action,"tool":"shell","status":"succeeded","output":"ok","shell":{"exit_code":0,"stdout_sha256":"b".repeat(64),"stdout":"ok","stdout_truncated":false,"stdout_complete":true}})).acting(ids.owner),
        EventDraft::new(EventKind::ApprovalRequested, Author::Bot(ids.bot), json!({
            "approval":ids.approval,"run":ids.run,"bot":ids.bot,"computer":ids.computer,
            "chat":ids.chat,"acting":ids.owner,"action":ids.action,"index":0,"step":1,
            "call":"call-1","tool":"shell","arguments":{"command":"true"},
            "summary":"shell: true","reason":"first_use_local","lasting_scope":null,
            "cautions":["not_undoable"],"handoff":true,
        })).acting(ids.owner),
        EventDraft::new(EventKind::ApprovalDecided, Author::User(ids.owner), json!({
            "approval":ids.approval,"run":ids.run,"allow":true,"lasting":false,"user":ids.owner,
        })).acting(ids.owner),
        EventDraft::new(EventKind::MessageAdded, Author::Bot(ids.bot), json!({
            "message":ids.card_message,"chat":ids.chat,"text":"Continue?","run":ids.run,
            "card":{"kind":"question","question":ids.question,"input":{"text":"Continue?"}},
        })).acting(ids.owner),
        EventDraft::new(EventKind::QuestionRequested, Author::Bot(ids.bot), json!({
            "question":ids.question,"message":ids.card_message,"run":ids.run,"chat":ids.chat,
            "bot":ids.bot,"acting":ids.owner,"step":1,"index":0,"call":"call-1",
            "input":{"text":"Continue?"},"expires_at":null,
        })).acting(ids.owner),
        EventDraft::new(EventKind::PageCreated, Author::Bot(ids.bot), json!({"page":ids.page,"owner":ids.owner,"bot":ids.bot,"source_chat":ids.chat,"title":"Report"})).acting(ids.owner),
        EventDraft::new(EventKind::PageSaved, Author::Bot(ids.bot), json!({"page":ids.page,"version":1,"media_type":"text/html","size":5,"sha256":"c".repeat(64)})).acting(ids.owner),
        EventDraft::new(EventKind::ChatCompacted, Author::Bot(ids.bot), json!({"chat":ids.chat,"bot":ids.bot,"up_to_seq":Seq::from_i64(6).unwrap(),"summary":"Summary"})).acting(ids.owner),
        EventDraft::new(EventKind::RunFinished, Author::Bot(ids.bot), json!({"run":ids.run,"status":"failed","error":"boom","usage":null,"reply":null})).acting(ids.owner),
    ];
    (drafts, ids)
}

#[tokio::test]
async fn sqlite_append_materializes_private_tables_fts_and_rolls_back_together() {
    let (directory, record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let (drafts, ids) = private_corpus();
    let request = AppendRequest::new(Id::new(), "projection:private".to_owned(), drafts);
    let appended = projected.append(request.clone()).await.unwrap();
    assert_eq!(appended.events.len(), 21);

    for (table, expected) in [
        ("proj_messages", 2),
        ("proj_files", 1),
        ("proj_runs", 1),
        ("proj_run_actions", 1),
        ("proj_approvals", 1),
        ("proj_questions", 1),
        ("proj_pages", 1),
        ("proj_page_versions", 1),
        ("proj_compactions", 1),
        ("proj_threads", 0),
        ("proj_tasks", 0),
        ("proj_standing_firings", 0),
        ("proj_group_bot_activity", 0),
        ("proj_messages_fts", 2),
    ] {
        assert_eq!(count(&pool, table).await, expected, "{table}");
    }
    let message = sqlx::query("SELECT text_folded, compacted, compacted_summary, thread_id FROM proj_messages WHERE message_id = ?")
        .bind(ids.root.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(message.get::<String, _>("text_folded"), "grüße σ 中文 %_\\");
    assert_eq!(message.get::<i64, _>("compacted"), 1);
    assert_eq!(message.get::<String, _>("compacted_summary"), "Summary");
    assert_eq!(message.get::<Option<String>, _>("thread_id"), None);
    let mirrored: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM proj_messages m JOIN proj_messages_fts f ON f.rowid = m.rowid \
         WHERE f.message_id = m.message_id AND f.chat_id = m.chat_id AND f.text_folded = m.text_folded",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(mirrored, 2);

    let run = sqlx::query("SELECT status, thread_id, started_seq, seq, usage_seq, usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, usage_reasoning, steps_json, actions_json FROM proj_runs WHERE run_id = ?")
        .bind(ids.run.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(run.get::<String, _>("status"), "failed");
    assert_eq!(run.get::<Option<String>, _>("thread_id"), None);
    assert_eq!(run.get::<Option<i64>, _>("started_seq"), Some(8));
    assert_eq!(run.get::<i64, _>("seq"), 7);
    assert_eq!(run.get::<i64, _>("usage_seq"), 21);
    assert_eq!(run.get::<i64, _>("usage_uncached_input"), 3);
    assert_eq!(run.get::<i64, _>("usage_cache_read"), 4);
    assert_eq!(run.get::<i64, _>("usage_cache_write"), 5);
    assert_eq!(run.get::<i64, _>("usage_output"), 6);
    assert_eq!(run.get::<i64, _>("usage_reasoning"), 7);
    assert!(
        run.get::<String, _>("actions_json")
            .contains("\"finished\":true")
    );
    assert!(run.get::<String, _>("actions_json").contains("\"shell\""));

    let action =
        sqlx::query("SELECT seq, output, shell_json FROM proj_run_actions WHERE action_id = ?")
            .bind(ids.action.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(action.get::<i64, _>("seq"), 13);
    assert_eq!(action.get::<String, _>("output"), "ok");
    assert!(action.get::<Option<String>, _>("shell_json").is_some());
    let approval: String =
        sqlx::query_scalar("SELECT card_json FROM proj_approvals WHERE approval_id = ?")
            .bind(ids.approval.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(approval.contains("\"handoff\":true"));
    let closed: i64 = sqlx::query_scalar("SELECT closed FROM proj_questions WHERE question_id = ?")
        .bind(ids.question.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(closed, 1);
    let version: i64 =
        sqlx::query_scalar("SELECT seq FROM proj_page_versions WHERE page_id = ? AND version = 1")
            .bind(ids.page.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(version, 19);
    let marker: Option<String> =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'projection_seq'")
            .fetch_optional(&pool)
            .await
            .unwrap();
    assert_eq!(marker, None, "PR-2c2.2 must not write a trust marker");

    assert!(projected.append(request).await.unwrap().existing);
    assert_eq!(count(&pool, "proj_messages").await, 2);
    assert_eq!(count(&pool, "proj_messages_fts").await, 2);

    let before_state = projected.shared_state().lock().unwrap().clone();
    let before_wakeup = projected.wakeup();
    let rollback_tables = ["events", "commands", "space_entities", "proj_messages"];
    let mut before_counts = Vec::new();
    for table in rollback_tables {
        before_counts.push((table, count(&pool, table).await));
    }
    // FTS5 virtual tables do not support triggers. Removing the table makes
    // the FTS insert fail after proj_messages was written, which proves the
    // surrounding append transaction rolls the base row back as well.
    sqlx::query("DROP TABLE proj_messages_fts")
        .execute(&pool)
        .await
        .unwrap();
    let failing = AppendRequest::new(
        Id::new(),
        "projection:rollback".to_owned(),
        vec![EventDraft::new(
            EventKind::MessageAdded,
            Author::User(ids.owner),
            json!({"message":Id::new(),"chat":ids.chat,"text":"must roll back"}),
        )],
    );
    assert!(projected.append(failing.clone()).await.is_err());
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(21).unwrap());
    assert_eq!(projected.wakeup(), before_wakeup);
    assert_eq!(&*projected.shared_state().lock().unwrap(), &before_state);
    for (table, before) in before_counts {
        let after = count(&pool, table).await;
        assert_eq!(after, before, "{table} changed across rollback");
    }
    sqlx::query("CREATE VIRTUAL TABLE proj_messages_fts USING fts5(message_id UNINDEXED, chat_id UNINDEXED, text_folded, tokenize = 'trigram case_sensitive 1')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO proj_messages_fts(rowid, message_id, chat_id, text_folded) SELECT rowid, message_id, chat_id, text_folded FROM proj_messages")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(count(&pool, "proj_messages_fts").await, 2);
    let retried = projected.append(failing).await.unwrap();
    assert_eq!(retried.events[0].seq, Seq::from_i64(22).unwrap());
    assert_eq!(count(&pool, "proj_messages").await, 3);
    assert_eq!(count(&pool, "proj_messages_fts").await, 3);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:compaction-advance".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::ChatCompacted,
                    Author::Bot(ids.bot),
                    json!({
                        "chat":ids.chat,"bot":ids.bot,
                        "up_to_seq":Seq::from_i64(16).unwrap(),"summary":"Second summary",
                    }),
                )
                .acting(ids.owner),
            ],
        ))
        .await
        .unwrap();
    let markers: (i64, i64) = sqlx::query_as(
        "SELECT SUM(CASE WHEN message_id = ? THEN compacted ELSE 0 END), \
         SUM(CASE WHEN message_id = ? THEN compacted ELSE 0 END) FROM proj_messages",
    )
    .bind(ids.root.to_string())
    .bind(ids.card_message.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(markers, (0, 1));
    assert_eq!(count(&pool, "proj_messages_fts").await, 3);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_projection_writer_chunks_file_rows_at_999_binds() {
    let (directory, _record, projected) = sqlite_store().await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    projected.append(AppendRequest::new(Id::new(), "projection:chunk-setup".to_owned(), vec![
        EventDraft::new(EventKind::UserJoined, Author::User(owner), json!({"display_name":"Owner","is_admin":true})),
        EventDraft::new(EventKind::ComputerCreated, Author::User(owner), json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/run"})),
        EventDraft::new(EventKind::BotCreated, Author::User(owner), json!({"bot":bot,"owner":owner,"name":"Scout","computer":computer,"chat":chat})),
        EventDraft::new(EventKind::ChatCreated, Author::User(owner), json!({"chat":chat,"owner":owner,"bot":bot})),
    ])).await.unwrap();
    let files = (0..120).map(|index| EventDraft::new(EventKind::FileAdded, Author::User(owner), json!({
        "file":Id::new(),"chat":chat,"name":format!("Grüße-{index}.csv"),"media_type":"text/csv",
        "size":index,"sha256":"a".repeat(64),
    }))).collect();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:chunked".to_owned(),
            files,
        ))
        .await
        .unwrap();
    let pool = pool(&directory).await;
    assert_eq!(count(&pool, "proj_files").await, 120);
    let folded: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM proj_files WHERE name_folded LIKE 'grüße-%'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(folded, 120);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_page_and_bot_deletes_cascade_without_deleting_question_history() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let (drafts, ids) = private_corpus();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:cascade-setup".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    let second_page = Id::new();
    projected.append(AppendRequest::new(Id::new(), "projection:cascades".to_owned(), vec![
        EventDraft::new(EventKind::PageCreated, Author::Bot(ids.bot), json!({"page":second_page,"owner":ids.owner,"bot":ids.bot,"source_chat":ids.chat,"title":"Second"})).acting(ids.owner),
        EventDraft::new(EventKind::PageSaved, Author::Bot(ids.bot), json!({"page":second_page,"version":1,"media_type":"text/html","size":5,"sha256":"d".repeat(64)})).acting(ids.owner),
        EventDraft::new(EventKind::PageDeleted, Author::User(ids.owner), json!({"page":ids.page,"access":{"kind":"owner_only"}})),
        EventDraft::new(EventKind::BotDeleted, Author::User(ids.owner), json!({"bot":ids.bot,"deleted_by":ids.owner,"groups":[]})),
    ])).await.unwrap();
    for table in [
        "proj_messages",
        "proj_files",
        "proj_runs",
        "proj_run_actions",
        "proj_approvals",
        "proj_pages",
        "proj_page_versions",
        "proj_compactions",
        "proj_messages_fts",
    ] {
        assert_eq!(count(&pool, table).await, 0, "{table}");
    }
    assert_eq!(
        count(&pool, "proj_questions").await,
        1,
        "question history is retained"
    );
    pool.close().await;
}

#[tokio::test]
async fn sqlite_user_removed_deletes_private_history_and_run_tombstones() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let owner = Id::new();
    let user = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let file = Id::new();
    let message = Id::new();
    let run = Id::new();
    let page = Id::new();
    let run_data = json!({"run":run,"chat":chat,"bot":bot,"command":Id::new(),"message":message});
    projected.append(AppendRequest::new(Id::new(), "projection:user-remove".to_owned(), vec![
        EventDraft::new(EventKind::UserJoined, Author::User(owner), json!({"display_name":"Owner","is_admin":true})),
        EventDraft::new(EventKind::UserJoined, Author::User(user), json!({"display_name":"Member","is_admin":false})),
        EventDraft::new(EventKind::ComputerCreated, Author::User(owner), json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/run"})),
        EventDraft::new(EventKind::BotCreated, Author::User(owner), json!({"bot":bot,"owner":owner,"name":"Shared","computer":computer,"chat":Id::new()})),
        EventDraft::new(EventKind::BotAccessChanged, Author::User(owner), json!({"bot":bot,"access":{"kind":"everyone"}})),
        EventDraft::new(EventKind::ChatCreated, Author::User(user), json!({"chat":chat,"owner":user,"bot":bot})),
        EventDraft::new(EventKind::FileAdded, Author::User(user), json!({"file":file,"chat":chat,"name":"private.csv","media_type":"text/csv","size":1,"sha256":"e".repeat(64)})),
        EventDraft::new(EventKind::MessageAdded, Author::User(user), json!({"message":message,"chat":chat,"text":"private"})),
        EventDraft::new(EventKind::RunQueued, Author::Bot(bot), run_data.clone()).acting(user),
        EventDraft::new(EventKind::RunStarted, Author::Bot(bot), run_data).acting(user),
        EventDraft::new(EventKind::PageCreated, Author::Bot(bot), json!({"page":page,"owner":user,"bot":bot,"source_chat":chat,"title":"Private"})).acting(user),
        EventDraft::new(EventKind::PageSaved, Author::Bot(bot), json!({"page":page,"version":1,"media_type":"text/html","size":5,"sha256":"f".repeat(64)})).acting(user),
        EventDraft::new(EventKind::UserRemoved, Author::User(user), json!({"user":user,"owner":owner})),
    ])).await.unwrap();
    for table in [
        "proj_messages",
        "proj_files",
        "proj_runs",
        "proj_pages",
        "proj_page_versions",
        "proj_messages_fts",
    ] {
        assert_eq!(count(&pool, table).await, 0, "{table}");
    }
    let user_entities: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_entities WHERE kind = 'user' AND entity_id = ?",
    )
    .bind(user.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(user_entities, 0);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_duplicate_append_only_primary_key_is_rejected_before_sql() {
    let (directory, record, projected) = sqlite_store().await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    projected.append(AppendRequest::new(Id::new(), "projection:duplicate-setup".to_owned(), vec![
        EventDraft::new(EventKind::UserJoined, Author::User(owner), json!({"display_name":"Owner","is_admin":true})),
        EventDraft::new(EventKind::ComputerCreated, Author::User(owner), json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/run"})),
        EventDraft::new(EventKind::BotCreated, Author::User(owner), json!({"bot":bot,"owner":owner,"name":"Scout","computer":computer,"chat":chat})),
        EventDraft::new(EventKind::ChatCreated, Author::User(owner), json!({"chat":chat,"owner":owner,"bot":bot})),
    ])).await.unwrap();
    let message = Id::new();
    let duplicate = EventDraft::new(
        EventKind::MessageAdded,
        Author::User(owner),
        json!({"message":message,"chat":chat,"text":"same"}),
    );
    assert!(
        projected
            .append(AppendRequest::new(
                Id::new(),
                "projection:duplicate".to_owned(),
                vec![duplicate.clone(), duplicate],
            ))
            .await
            .is_err()
    );
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(4).unwrap());
    let pool = pool(&directory).await;
    assert_eq!(count(&pool, "proj_messages").await, 0);
    assert_eq!(count(&pool, "events").await, 4);
    pool.close().await;
}

#[test]
fn projection_planner_does_not_clone_or_materialize_the_full_state() {
    let source = include_str!("mutate.rs");
    assert!(!source.contains("State::clone"), "{source}");
    assert!(!source.contains("base.clone()"), "{source}");
    assert!(!source.contains(".materialize("), "{source}");
}

struct GroupIds {
    owner: Id,
    bot: Id,
    target_bot: Id,
    computer: Id,
    bot_chat: Id,
    target_chat: Id,
    group: Id,
    root: Id,
    run: Id,
    work: Id,
    task: Id,
}

fn group_setup() -> (Vec<EventDraft>, GroupIds) {
    let ids = GroupIds {
        owner: Id::new(),
        bot: Id::new(),
        target_bot: Id::new(),
        computer: Id::new(),
        bot_chat: Id::new(),
        target_chat: Id::new(),
        group: Id::new(),
        root: Id::new(),
        run: Id::new(),
        work: Id::new(),
        task: Id::new(),
    };
    let target_computer = Id::new();
    let run = json!({
        "run":ids.run,"chat":ids.group,"bot":ids.bot,"command":Id::new(),
        "message":ids.root,"origin":"standing_work","standing_work":ids.work,
    });
    let drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(ids.owner),
            json!({"display_name":"Owner","is_admin":true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(ids.owner),
            json!({"computer":ids.computer,"owner":ids.owner,"kind":"hosted","workspace":"/tmp/run"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(ids.owner),
            json!({"bot":ids.bot,"owner":ids.owner,"name":"Scout","computer":ids.computer,"chat":ids.bot_chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(ids.owner),
            json!({"chat":ids.bot_chat,"owner":ids.owner,"bot":ids.bot}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(ids.owner),
            json!({"computer":target_computer,"owner":ids.owner,"kind":"hosted","workspace":"/tmp/helper"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(ids.owner),
            json!({"bot":ids.target_bot,"owner":ids.owner,"name":"Helper","computer":target_computer,"chat":ids.target_chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(ids.owner),
            json!({"chat":ids.target_chat,"owner":ids.owner,"bot":ids.target_bot}),
        ),
        EventDraft::new(
            EventKind::GroupCreated,
            Author::User(ids.owner),
            json!({"group":ids.group,"owner":ids.owner,"name":"Project"}),
        ),
        EventDraft::new(
            EventKind::GroupMemberAdded,
            Author::User(ids.owner),
            json!({"group":ids.group,"member":{"kind":"bot","id":ids.bot},"added_by":ids.owner}),
        ),
        EventDraft::new(
            EventKind::GroupMemberAdded,
            Author::User(ids.owner),
            json!({"group":ids.group,"member":{"kind":"bot","id":ids.target_bot},"added_by":ids.owner}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(ids.owner),
            json!({"message":ids.root,"chat":ids.group,"text":"Root"}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(ids.owner),
            json!({"message":Id::new(),"chat":ids.group,"text":"Reply","reply_to":ids.root}),
        ),
        EventDraft::new(
            EventKind::StandingWorkAdded,
            Author::Bot(ids.bot),
            json!({
                "work":ids.work,"bot":ids.bot,"creator":ids.owner,"conversation":ids.group,
                "name":"Watch","trigger":{"kind":"schedule","every_seconds":900},
                "prompt":"Check","time_zone":"UTC",
            }),
        )
        .acting(ids.owner),
        EventDraft::new(EventKind::RunQueued, Author::Bot(ids.bot), run.clone()).acting(ids.owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(ids.bot),
            json!({
                "run":ids.run,"chat":ids.group,"bot":ids.bot,"command":Id::new(),"message":ids.root,
            }),
        )
        .acting(ids.owner),
        EventDraft::new(
            EventKind::TaskCreated,
            Author::User(ids.owner),
            json!({
                "task":ids.task,"group":ids.group,"root_message":ids.root,"owner":ids.owner,
                "tags":["project"],"needs":[],"state":"ready",
            }),
        ),
    ];
    (drafts, ids)
}

#[tokio::test]
async fn sqlite_group_delete_removes_threads_but_retains_history_and_activity() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let (setup, ids) = group_setup();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:group-setup".to_owned(),
            setup,
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "proj_threads").await, 1);
    let status: String =
        sqlx::query_scalar("SELECT last_run_status FROM proj_threads WHERE thread_id = ?")
            .bind(ids.root.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "working");
    let run_thread: Option<String> =
        sqlx::query_scalar("SELECT thread_id FROM proj_runs WHERE run_id = ?")
            .bind(ids.run.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(run_thread.as_deref(), Some(ids.root.to_string().as_str()));

    projected.append(AppendRequest::new(
        Id::new(),
        "projection:thread-reply".to_owned(),
        vec![EventDraft::new(
            EventKind::MessageAdded,
            Author::User(ids.owner),
            json!({"message":Id::new(),"chat":ids.group,"text":"Another reply","reply_to":ids.root}),
        )],
    )).await.unwrap();
    let status: String =
        sqlx::query_scalar("SELECT last_run_status FROM proj_threads WHERE thread_id = ?")
            .bind(ids.root.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        status, "working",
        "a reply-only thread upsert preserves derived run status"
    );

    let handoff = Id::new();
    let scheduled = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    let second = vec![
        EventDraft::new(EventKind::MessageAdded, Author::Bot(ids.bot), json!({
            "message":handoff,"chat":ids.group,"text":"Handoff","run":ids.run,
            "runs":[Id::new()],"mentions":[ids.target_bot],
            "handoff":{"root":ids.root,"hop":1,"path":[ids.bot,ids.target_bot],"command":Id::new()},
        })).acting(ids.owner),
        EventDraft::new(EventKind::StandingWorkFired, Author::Bot(ids.bot), json!({
            "work":ids.work,"scheduled_at":scheduled,"outcome":{"kind":"started","run":ids.run},
        })).acting(ids.owner),
        EventDraft::new(EventKind::ChatCompacted, Author::Bot(ids.bot), json!({
            "chat":ids.group,"thread":ids.root,"bot":ids.bot,
            "up_to_seq":Seq::from_i64(11).unwrap(),"summary":"Group summary",
        })).acting(ids.owner),
        EventDraft::new(EventKind::RunFinished, Author::Bot(ids.bot), json!({
            "run":ids.run,"status":"failed","error":"boom","usage":null,"reply":null,
        })).acting(ids.owner),
        EventDraft::new(EventKind::GroupDeleted, Author::User(ids.owner), json!({
            "group":ids.group,"deleted_by":ids.owner,"members":[ids.owner],"was_public":false,
        })),
    ];
    for draft in &second {
        draft
            .kind
            .decode(&draft.data)
            .unwrap_or_else(|error| panic!("{:?}: {error}", draft.kind));
    }
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:group-delete".to_owned(),
            second,
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "proj_threads").await, 0);
    for (table, expected) in [
        ("proj_messages", 4),
        ("proj_runs", 1),
        ("proj_tasks", 1),
        ("proj_compactions", 1),
        ("proj_standing_firings", 1),
        ("proj_group_bot_activity", 2),
        ("proj_messages_fts", 4),
    ] {
        assert_eq!(count(&pool, table).await, expected, "{table}");
    }
    let firing = sqlx::query(
        "SELECT run_id, run_status, run_error FROM proj_standing_firings WHERE work_id = ?",
    )
    .bind(ids.work.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        firing.get::<Option<String>, _>("run_id").as_deref(),
        Some(ids.run.to_string().as_str())
    );
    assert_eq!(
        firing.get::<Option<String>, _>("run_status").as_deref(),
        Some("failed")
    );
    assert_eq!(
        firing.get::<Option<String>, _>("run_error").as_deref(),
        Some("boom")
    );
    let activity: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM proj_group_bot_activity WHERE group_id = ? AND last_message_id = ?",
    )
    .bind(ids.group.to_string())
    .bind(handoff.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(activity, 2);
    pool.close().await;
}

fn message_row(id: Id, chat: Id, text: &str) -> MessageRow {
    MessageRow {
        message_id: id.to_string(),
        chat_id: chat.to_string(),
        thread_id: None,
        run_id: None,
        author: format!("{{\"kind\":\"user\",\"id\":\"{chat}\"}}"),
        acting_id: None,
        text: text.to_owned(),
        text_folded: fold_search_text(text),
        file_id: None,
        card_json: None,
        at: 1,
        seq: 1,
        reply_to_id: None,
        handoff_json: None,
        runs_json: "[]".to_owned(),
        mentions_json: "[]".to_owned(),
        all_bots: 0,
        compacted: 0,
        compacted_summary: None,
    }
}

fn run_row(id: Id, chat: Id, thread: Id, status: &str, seq: i64) -> RunRow {
    RunRow {
        run_id: id.to_string(),
        chat_id: chat.to_string(),
        thread_id: Some(thread.to_string()),
        bot_id: Id::new().to_string(),
        acting_id: Id::new().to_string(),
        command_id: Id::new().to_string(),
        message_id: thread.to_string(),
        origin: "\"user\"".to_owned(),
        quiet: 0,
        standing_work_id: None,
        standing_scheduled_at: None,
        status: status.to_owned(),
        started_at: Some(1),
        started_seq: Some(seq),
        seq,
        usage_seq: seq,
        reply_id: None,
        error: None,
        approval_id: None,
        vault_request_id: None,
        question_id: None,
        cwd: None,
        cwd_writable: 0,
        computer_id: None,
        access_json: None,
        usage_uncached_input: 0,
        usage_cache_read: 0,
        usage_cache_write: 0,
        usage_output: 0,
        usage_reasoning: 0,
        steps_json: "[]".to_owned(),
        actions_json: "[]".to_owned(),
        plan_json: "[]".to_owned(),
        waiting_json: None,
    }
}

fn thread_row(thread: Id, group: Id) -> ThreadRow {
    ThreadRow {
        thread_id: thread.to_string(),
        group_id: group.to_string(),
        author: format!("{{\"kind\":\"user\",\"id\":\"{group}\"}}"),
        preview: "Root".to_owned(),
        card_kind: None,
        file_id: None,
        created: 1,
        created_seq: 1,
        reply_count: 0,
        latest_json: None,
        participants_json: "[]".to_owned(),
        last_activity: 1,
        last_activity_seq: 1,
        last_run_status: "idle".to_owned(),
    }
}

#[tokio::test]
async fn sqlite_fts_rowid_mirrors_updates_and_deletes_and_thread_status_is_derived() {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let mut connection = pool.acquire().await.unwrap();
    crate::schema::migrate(&mut connection).await.unwrap();
    let mut transaction = connection.begin().await.unwrap();
    let chat = Id::new();
    let message = Id::new();
    write_projections(
        &mut transaction,
        &[ProjectionMutation::MessageUpsert(Box::new(message_row(
            message, chat, "Grüße",
        )))],
    )
    .await
    .unwrap();
    let before: (i64, i64) = sqlx::query_as(
        "SELECT m.rowid, f.rowid FROM proj_messages m JOIN proj_messages_fts f ON f.rowid = m.rowid \
         WHERE m.message_id = ?",
    )
    .bind(message.to_string())
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    write_projections(
        &mut transaction,
        &[ProjectionMutation::MessageUpsert(Box::new(message_row(
            message, chat, "ΣΥΣ",
        )))],
    )
    .await
    .unwrap();
    let after: (i64, String) = sqlx::query_as(
        "SELECT m.rowid, f.text_folded FROM proj_messages m JOIN proj_messages_fts f ON f.rowid = m.rowid \
         WHERE m.message_id = ?",
    )
    .bind(message.to_string())
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    assert_eq!(before.0, after.0);
    assert_eq!(after.1, "συσ");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM proj_messages_fts")
            .fetch_one(&mut *transaction)
            .await
            .unwrap(),
        1
    );
    write_projections(
        &mut transaction,
        &[ProjectionMutation::MessageDelete(message)],
    )
    .await
    .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM proj_messages")
            .fetch_one(&mut *transaction)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM proj_messages_fts")
            .fetch_one(&mut *transaction)
            .await
            .unwrap(),
        0
    );

    let group = Id::new();
    let thread = Id::new();
    write_projections(
        &mut transaction,
        &[ProjectionMutation::ThreadUpsert(Box::new(thread_row(
            thread, group,
        )))],
    )
    .await
    .unwrap();
    for (statuses, expected) in [
        (vec![], "idle"),
        (vec!["queued"], "working"),
        (vec!["running", "waiting"], "waiting"),
        (vec!["failed"], "failed"),
        (vec!["failed", "succeeded"], "idle"),
    ] {
        sqlx::query("DELETE FROM proj_runs")
            .execute(&mut *transaction)
            .await
            .unwrap();
        let mut mutations = Vec::new();
        for (index, status) in statuses.iter().enumerate() {
            mutations.push(ProjectionMutation::RunUpsert(Box::new(run_row(
                Id::new(),
                group,
                thread,
                status,
                index as i64 + 1,
            ))));
        }
        mutations.push(ProjectionMutation::RefreshThreadRunStatus {
            chat_id: group,
            thread_id: thread,
        });
        write_projections(&mut transaction, &mutations)
            .await
            .unwrap();
        let actual: String =
            sqlx::query_scalar("SELECT last_run_status FROM proj_threads WHERE thread_id = ?")
                .bind(thread.to_string())
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
        assert_eq!(actual, expected, "statuses {statuses:?}");
    }
    transaction.commit().await.unwrap();
    drop(connection);
    pool.close().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_projection_writes_are_atomic_rls_scoped_and_chunked() {
    let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();
    let space = Id::new();
    let wrong_space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(Arc::clone(&record)).await.unwrap();
    let (drafts, ids) = private_corpus();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:pg-private".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    for (table, expected) in [
        ("proj_messages", 2),
        ("proj_files", 1),
        ("proj_runs", 1),
        ("proj_run_actions", 1),
        ("proj_approvals", 1),
        ("proj_questions", 1),
        ("proj_pages", 1),
        ("proj_page_versions", 1),
        ("proj_compactions", 1),
    ] {
        let count: i64 = crate::postgres::space_raw_query_scalar(
            space,
            &format!("SELECT COUNT(*) FROM {table}"),
        )
        .fetch_one(&*pool)
        .await
        .unwrap();
        assert_eq!(count, expected, "{table}");
    }
    let hidden: i64 =
        crate::postgres::space_raw_query_scalar(wrong_space, "SELECT COUNT(*) FROM proj_messages")
            .fetch_one(&*pool)
            .await
            .unwrap();
    assert_eq!(hidden, 0, "RLS must hide another Space's messages");
    let fts_table: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('proj_messages_fts')::TEXT")
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(fts_table, None, "PostgreSQL must not have an FTS table");
    let gin_indexes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pg_indexes WHERE schemaname = current_schema() AND tablename = 'proj_messages' AND indexdef ILIKE '%USING gin%'")
        .fetch_one(&admin).await.unwrap();
    assert_eq!(
        gin_indexes, 0,
        "PR-2c2.2 must not create a PostgreSQL GIN index"
    );

    sqlx::query("CREATE COLLATION neha_projection_en_us (provider = icu, locale = 'en-US')")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query(
        "ALTER TABLE proj_messages ALTER COLUMN message_id TYPE TEXT COLLATE neha_projection_en_us",
    )
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query("ALTER TABLE proj_messages ALTER COLUMN text_folded TYPE TEXT COLLATE neha_projection_en_us")
        .execute(&admin).await.unwrap();
    let before_state = projected.shared_state().lock().unwrap().clone();
    let before_wakeup = projected.wakeup();
    let rollback_tables = ["events", "commands", "space_entities", "proj_messages"];
    let mut before_counts = Vec::new();
    for table in rollback_tables {
        let count: i64 = crate::postgres::space_raw_query_scalar(
            space,
            &format!("SELECT COUNT(*) FROM {table}"),
        )
        .fetch_one(&*pool)
        .await
        .unwrap();
        before_counts.push((table, count));
    }
    sqlx::query("CREATE FUNCTION reject_projection_message() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected projection failure'; END; $$")
        .execute(&admin).await.unwrap();
    sqlx::query("CREATE TRIGGER reject_projection_message BEFORE INSERT ON proj_messages FOR EACH ROW EXECUTE FUNCTION reject_projection_message()")
        .execute(&admin).await.unwrap();
    let failing = AppendRequest::new(
        Id::new(),
        "projection:pg-rollback".to_owned(),
        vec![EventDraft::new(
            EventKind::MessageAdded,
            Author::User(ids.owner),
            json!({"message":Id::new(),"chat":ids.chat,"text":"rollback"}),
        )],
    );
    assert!(projected.append(failing.clone()).await.is_err());
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(21).unwrap());
    assert_eq!(projected.wakeup(), before_wakeup);
    assert_eq!(&*projected.shared_state().lock().unwrap(), &before_state);
    for (table, expected) in before_counts {
        let count: i64 = crate::postgres::space_raw_query_scalar(
            space,
            &format!("SELECT COUNT(*) FROM {table}"),
        )
        .fetch_one(&*pool)
        .await
        .unwrap();
        assert_eq!(count, expected, "{table} changed across rollback");
    }
    sqlx::query("DROP TRIGGER reject_projection_message ON proj_messages")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION reject_projection_message()")
        .execute(&admin)
        .await
        .unwrap();
    projected.append(failing).await.unwrap();

    let files = (0..120).map(|index| EventDraft::new(EventKind::FileAdded, Author::User(ids.owner), json!({
        "file":Id::new(),"chat":ids.chat,"name":format!("Grüße-{index}.csv"),"media_type":"text/csv",
        "size":index,"sha256":"a".repeat(64),
    }))).collect();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:pg-chunked".to_owned(),
            files,
        ))
        .await
        .unwrap();
    let files: i64 =
        crate::postgres::space_raw_query_scalar(space, "SELECT COUNT(*) FROM proj_files")
            .fetch_one(&*pool)
            .await
            .unwrap();
    assert_eq!(files, 121);
    let hidden_files: i64 =
        crate::postgres::space_raw_query_scalar(wrong_space, "SELECT COUNT(*) FROM proj_files")
            .fetch_one(&*pool)
            .await
            .unwrap();
    assert_eq!(hidden_files, 0);
    admin.close().await;
}
