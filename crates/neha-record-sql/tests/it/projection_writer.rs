//! Projection writer and rebuild contract tests.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunStatus};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::usage::{PricingStatus, ProviderScope, Usage, UsageCallKind};
use neha_record::store::rows::UsageRecordRow;
use serde_json::json;
use sqlx::Acquire as _;
use sqlx::Row;
use tempfile::tempdir;

use neha::search::fold_search_text;
use neha_record::entities::dto::RunAnswerDto;
use neha_record::state::{
    ApprovalView, Change, ChatStatus, ChatView, ColdDelta, ColdSnapshot, PageRecord, PageView,
    State, StateCollections, StateDelta, Touch,
};
use neha_record_sql::store::read::{BotReplyQuery, HandoffBudgetRequest};
use neha_record_sql::store::{AppendRequest, ProjectedStore, Store};

use neha_record::projection::*;

const PROJECTION_TABLES: [&str; 53] = [
    "messages",
    "threads",
    "files",
    "file_scopes",
    "runs",
    "run_actions",
    "approvals",
    "questions",
    "pages",
    "page_versions",
    "compactions",
    "tasks",
    "standing_firings",
    "group_bot_activity",
    "memories",
    "memory_tombstones",
    "vault_requests",
    "vault_uses",
    "bots",
    "computers",
    "computer_grants",
    "chats",
    "groups",
    "group_members",
    "boards",
    "board_grants",
    "standing_works",
    "space_settings",
    "space_users",
    "providers",
    "models",
    "approval_exceptions",
    "labs_overrides",
    "approval_rules",
    "skills",
    "mcps",
    "plugins",
    "vault_entries",
    "user_preferences",
    "notification_mutes",
    "first_use_consents",
    "script_run_consents",
    "owner_computer_consents",
    "screen_generations",
    "screen_moves",
    "active_runs",
    "active_run_entries",
    "page_public_links",
    "bot_template_links",
    "bot_usage_totals",
    "bot_usage_cost_totals",
    "bot_workspace_dir_reservations",
    "run_steers",
];

#[test]
fn the_test_table_list_matches_the_projection_authority() {
    let mut listed = PROJECTION_TABLES.to_vec();
    let mut authority: Vec<&str> = ProjectionTable::ALL
        .iter()
        .map(|table| table.name())
        .collect();
    listed.sort_unstable();
    authority.sort_unstable();
    assert_eq!(listed, authority);
}

type SubagentRunFields = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
);

fn sqlite_db_path(directory: &tempfile::TempDir) -> std::path::PathBuf {
    let db_dir = directory.path().join("db");
    std::fs::create_dir_all(&db_dir).unwrap();
    db_dir.join("neha.sqlite3")
}

async fn sqlite_store() -> (tempfile::TempDir, Arc<Store>, Arc<ProjectedStore>) {
    let directory = tempdir().unwrap();
    let record = Arc::new(
        Store::open_fast_for_test(sqlite_db_path(&directory))
            .await
            .unwrap(),
    );
    let projected = record.open_projected().await.unwrap();
    (directory, record, projected)
}

/// Rebuilds every canonical projection table from the retained record through
/// the explicit offline helper, replacing the retired runtime rebuild.
async fn rebuild_offline(record: &Store) {
    let path = record
        .database_file()
        .expect("SQLite record path")
        .to_path_buf();
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .busy_timeout(std::time::Duration::from_secs(5));
    let mut connection = <sqlx::SqliteConnection as sqlx::Connection>::connect_with(&options)
        .await
        .unwrap();
    let mut tx = sqlx::Connection::begin(&mut connection).await.unwrap();
    neha_record_sql::store::projection_metadata::rebuild_projections_in_tx(
        &mut neha_sql::db::DbExec::Sqlite(&mut tx),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn pool(directory: &tempfile::TempDir) -> sqlx::SqlitePool {
    let url = format!(
        "sqlite://{}",
        directory.path().join("db").join("neha.sqlite3").display()
    );
    sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap()
}

async fn set_sqlite_min_reader(pool: &sqlx::SqlitePool, value: Option<&str>) {
    match value {
        Some(value) => {
            sqlx::query(
                "INSERT INTO meta (key, value) VALUES ('min_reader_version', ?) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )
            .bind(value)
            .execute(pool)
            .await
            .unwrap();
        }
        None => {
            sqlx::query("DELETE FROM meta WHERE key = 'min_reader_version'")
                .execute(pool)
                .await
                .unwrap();
        }
    }
}

async fn sqlite_projection_markers(pool: &sqlx::SqlitePool) -> BTreeMap<String, String> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT key, value FROM meta WHERE key IN \
         ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter().collect()
}

fn assert_legacy_projection_markers(markers: &BTreeMap<String, String>, seq: i64) {
    assert_eq!(markers.len(), 3, "all legacy markers must be present");
    assert_eq!(
        markers.get("projection_seq").map(String::as_str),
        Some(seq.to_string().as_str())
    );
    assert_eq!(
        markers
            .get("hot_state_manifest_version")
            .map(String::as_str),
        Some(HOT_STATE_MANIFEST_VERSION)
    );
    assert_eq!(
        markers
            .get("max_authority_kind_version")
            .map(String::as_str),
        Some(MAX_AUTHORITY_KIND_VERSION.to_string().as_str())
    );
}

fn joined(user: Id, name: &str) -> EventDraft {
    EventDraft::new(
        EventKind::UserJoined,
        Author::User(user),
        json!({"display_name":name,"is_admin":false}),
    )
}

async fn count(pool: &sqlx::SqlitePool, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn thread_status(pool: &sqlx::SqlitePool, thread: Id) -> String {
    sqlx::query_scalar("SELECT last_run_status FROM threads WHERE thread_id = ?")
        .bind(thread.to_string())
        .fetch_one(pool)
        .await
        .unwrap()
}

fn state_page(id: Id, chat: Id) -> PageRecord {
    PageRecord {
        view: PageView {
            id,
            chat,
            owner: chat,
            bot: Id::new(),
            title: "history".to_owned(),
            access: neha::record::PageAccess::OwnerOnly,
            read_only: false,
            current_version: 0,
            media_type: String::new(),
            size: 0,
            sha256: String::new(),
            created: Timestamp::UNIX_EPOCH,
            updated: Timestamp::UNIX_EPOCH,
            seq: Seq::ZERO,
            public_link: None,
        },
        versions: Default::default(),
    }
}

fn approval_view(id: Id, run: Id) -> ApprovalView {
    ApprovalView {
        approval: id,
        run,
        bot: Id::new(),
        computer: Id::new(),
        transfer_from: None,
        app: None,
        chat: Id::new(),
        thread: None,
        subagent_title: None,
        acting: Id::new(),
        action: Id::new(),
        index: 0,
        step: 1,
        call: "call".to_owned(),
        tool: "shell".to_owned(),
        arguments: json!({"command":"true"}),
        summary: "shell".to_owned(),
        reason: neha::record::ApprovalReason::Rule,
        ambiguous: false,
        rule: None,
        lasting_scope: None,
        lasting_scope_display: None,
        server: None,
        skill: None,
        script: None,
        script_sha256: None,
        grant_folder: None,
        read_grant_folder: None,
        cwd: None,
        path_style: None,
        ssh_settings: None,
        transfer_from_settings: None,
        ssh_host_key_fingerprint: None,
        mcp_url_plan: None,
        cautions: Vec::new(),
        decided: None,
        expires_at: None,
        review_reason: None,
        review_context: None,
        review_unavailable: false,
        review_failed: false,
        http_fill_origin: None,
        outgoing_draft: None,
        decided_outgoing_draft: None,
        expired: false,
        handoff: false,
        seq: Seq::ZERO,
    }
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

struct RecreatedRunIds {
    owner: Id,
    user: Id,
    bot: Id,
    computer: Id,
    chat: Id,
    old_message: Id,
    new_message: Id,
    run: Id,
    old_action: Id,
    new_action: Id,
}

fn recreated_run_corpus(
    new_action_is_run: bool,
) -> (Vec<EventDraft>, Vec<EventDraft>, RecreatedRunIds) {
    let run = Id::new();
    let ids = RecreatedRunIds {
        owner: Id::new(),
        user: Id::new(),
        bot: Id::new(),
        computer: Id::new(),
        chat: Id::new(),
        old_message: Id::new(),
        new_message: Id::new(),
        run,
        old_action: Id::new(),
        new_action: if new_action_is_run { run } else { Id::new() },
    };
    let old_run = json!({
        "run":ids.run,"chat":ids.chat,"bot":ids.bot,"command":Id::new(),"message":ids.old_message,
    });
    let setup = vec![
        EventDraft::new(EventKind::UserJoined, Author::User(ids.owner), json!({"display_name":"Owner","is_admin":true})),
        EventDraft::new(EventKind::UserJoined, Author::User(ids.user), json!({"display_name":"Member","is_admin":false})),
        EventDraft::new(EventKind::ComputerCreated, Author::User(ids.owner), json!({"computer":ids.computer,"owner":ids.owner,"kind":"hosted","workspace":"/tmp/run"})),
        EventDraft::new(EventKind::BotCreated, Author::User(ids.owner), json!({"bot":ids.bot,"owner":ids.owner,"name":"Scout","computer":ids.computer,"chat":Id::new()})),
        EventDraft::new(EventKind::BotAccessChanged, Author::User(ids.owner), json!({"bot":ids.bot,"access":{"kind":"everyone"}})),
        EventDraft::new(EventKind::ChatCreated, Author::User(ids.user), json!({"chat":ids.chat,"owner":ids.user,"bot":ids.bot})),
        EventDraft::new(EventKind::MessageAdded, Author::User(ids.user), json!({"message":ids.old_message,"chat":ids.chat,"text":"old"})),
        EventDraft::new(EventKind::RunQueued, Author::Bot(ids.bot), old_run.clone()).acting(ids.user),
        EventDraft::new(EventKind::RunStarted, Author::Bot(ids.bot), old_run).acting(ids.user),
        EventDraft::new(EventKind::RunStep, Author::Bot(ids.bot), json!({"run":ids.run,"step":1,"tool_calls":1})).acting(ids.user),
        EventDraft::new(EventKind::ActionStarted, Author::Bot(ids.bot), json!({"run":ids.run,"step":1,"action":ids.old_action,"tool":"shell","arguments":{"command":"old"}})).acting(ids.user),
        EventDraft::new(EventKind::ActionFinished, Author::Bot(ids.bot), json!({"run":ids.run,"step":1,"action":ids.old_action,"tool":"shell","status":"succeeded","output":"old"})).acting(ids.user),
    ];
    let new_run = json!({
        "run":ids.run,"chat":ids.chat,"bot":ids.bot,"command":Id::new(),"message":ids.new_message,
    });
    let recreate = vec![
        EventDraft::new(EventKind::UserRemoved, Author::User(ids.user), json!({"user":ids.user,"owner":ids.owner})),
        EventDraft::new(EventKind::UserJoined, Author::User(ids.user), json!({"display_name":"Member","is_admin":false})),
        EventDraft::new(EventKind::ChatCreated, Author::User(ids.user), json!({"chat":ids.chat,"owner":ids.user,"bot":ids.bot})),
        EventDraft::new(EventKind::MessageAdded, Author::User(ids.user), json!({"message":ids.new_message,"chat":ids.chat,"text":"new"})),
        EventDraft::new(EventKind::RunQueued, Author::Bot(ids.bot), new_run.clone()).acting(ids.user),
        EventDraft::new(EventKind::RunStarted, Author::Bot(ids.bot), new_run).acting(ids.user),
        EventDraft::new(EventKind::RunStep, Author::Bot(ids.bot), json!({"run":ids.run,"step":1,"tool_calls":1})).acting(ids.user),
        EventDraft::new(EventKind::ActionStarted, Author::Bot(ids.bot), json!({"run":ids.run,"step":1,"action":ids.new_action,"tool":"shell","arguments":{"command":"new"}})).acting(ids.user),
        EventDraft::new(EventKind::ActionFinished, Author::Bot(ids.bot), json!({"run":ids.run,"step":1,"action":ids.new_action,"tool":"shell","status":"succeeded","output":"new"})).acting(ids.user),
    ];
    (setup, recreate, ids)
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
    // Keep the schema-77 rolling reader represented while exercising the
    // legacy marker's append/retry/rollback behavior.
    set_sqlite_min_reader(&pool, Some("77")).await;
    let (drafts, ids) = private_corpus();
    let request = AppendRequest::new(Id::new(), "projection:private".to_owned(), drafts);
    let appended = projected.append(request.clone()).await.unwrap();
    assert_eq!(appended.events.len(), 21);

    for (table, expected) in [
        ("messages", 2),
        ("files", 1),
        ("file_scopes", 1),
        ("runs", 1),
        ("run_actions", 1),
        ("approvals", 1),
        ("questions", 1),
        ("pages", 1),
        ("page_versions", 1),
        ("compactions", 1),
        ("threads", 0),
        ("tasks", 0),
        ("standing_firings", 0),
        ("group_bot_activity", 0),
        ("messages_fts", 2),
        ("bots", 1),
        ("computers", 1),
        ("chats", 1),
    ] {
        assert_eq!(count(&pool, table).await, expected, "{table}");
    }
    let message = sqlx::query("SELECT text_folded, compacted, compacted_summary, thread_id FROM messages WHERE message_id = ?")
        .bind(ids.root.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(message.get::<String, _>("text_folded"), "grüße σ 中文 %_\\");
    assert_eq!(message.get::<i64, _>("compacted"), 1);
    assert_eq!(message.get::<String, _>("compacted_summary"), "Summary");
    assert_eq!(message.get::<Option<String>, _>("thread_id"), None);
    let mirrored: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM messages m JOIN messages_fts f ON f.rowid = m.rowid \
         WHERE f.message_id = m.message_id AND f.chat_id = m.chat_id AND f.text_folded = m.text_folded",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(mirrored, 2);

    let run = sqlx::query("SELECT status, thread_id, started_seq, seq, usage_seq, usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, usage_reasoning, steps_json FROM runs WHERE run_id = ?")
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

    let action = sqlx::query(
        "SELECT seq, tool, finished, output, shell_json FROM run_actions WHERE action_id = ?",
    )
    .bind(ids.action.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(action.get::<i64, _>("seq"), 12);
    assert_eq!(action.get::<String, _>("tool"), "shell");
    assert_eq!(action.get::<i64, _>("finished"), 1);
    assert_eq!(action.get::<String, _>("output"), "ok");
    assert!(action.get::<Option<String>, _>("shell_json").is_some());
    let approval: String =
        sqlx::query_scalar("SELECT card_json FROM approvals WHERE approval_id = ?")
            .bind(ids.approval.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(approval.contains("\"handoff\":true"));
    let closed: i64 = sqlx::query_scalar("SELECT closed FROM questions WHERE question_id = ?")
        .bind(ids.question.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(closed, 1);
    let version: i64 =
        sqlx::query_scalar("SELECT seq FROM page_versions WHERE page_id = ? AND version = 1")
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
    assert_eq!(marker.as_deref(), Some("21"));
    let manifest: Option<String> =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'hot_state_manifest_version'")
            .fetch_optional(&pool)
            .await
            .unwrap();
    assert_eq!(manifest.as_deref(), Some(HOT_STATE_MANIFEST_VERSION));
    let authority: Option<String> =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'max_authority_kind_version'")
            .fetch_optional(&pool)
            .await
            .unwrap();
    assert_eq!(authority.as_deref(), Some("36"));

    assert!(projected.append(request).await.unwrap().existing);
    let marker_after_retry: Option<String> =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'projection_seq'")
            .fetch_optional(&pool)
            .await
            .unwrap();
    assert_eq!(marker_after_retry.as_deref(), Some("21"));
    assert_eq!(count(&pool, "messages").await, 2);
    assert_eq!(count(&pool, "messages_fts").await, 2);

    let before_state = projected.shared_state().read().unwrap().clone();
    let before_wakeup = projected.wakeup();
    let rollback_tables = ["events", "commands", "space_users", "messages"];
    let mut before_counts = Vec::new();
    for table in rollback_tables {
        before_counts.push((table, count(&pool, table).await));
    }
    // FTS5 virtual tables do not support triggers. Removing the table makes
    // the FTS insert fail after messages was written, which proves the
    // surrounding append transaction rolls the base row back as well.
    sqlx::query("DROP TABLE messages_fts")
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
    let marker_after_rollback: Option<String> =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'projection_seq'")
            .fetch_optional(&pool)
            .await
            .unwrap();
    assert_eq!(marker_after_rollback.as_deref(), Some("21"));
    assert_eq!(projected.wakeup(), before_wakeup);
    assert_eq!(&*projected.shared_state().read().unwrap(), &before_state);
    for (table, before) in before_counts {
        let after = count(&pool, table).await;
        assert_eq!(after, before, "{table} changed across rollback");
    }
    sqlx::query("CREATE VIRTUAL TABLE messages_fts USING fts5(message_id UNINDEXED, chat_id UNINDEXED, text_folded, tokenize = 'trigram case_sensitive 1')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO messages_fts(rowid, message_id, chat_id, text_folded) SELECT rowid, message_id, chat_id, text_folded FROM messages")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(count(&pool, "messages_fts").await, 2);
    let retried = projected.append(failing).await.unwrap();
    assert_eq!(retried.events[0].seq, Seq::from_i64(22).unwrap());
    let marker_after_retry: Option<String> =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'projection_seq'")
            .fetch_optional(&pool)
            .await
            .unwrap();
    assert_eq!(marker_after_retry.as_deref(), Some("22"));
    assert_eq!(count(&pool, "messages").await, 3);
    assert_eq!(count(&pool, "messages_fts").await, 3);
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
         SUM(CASE WHEN message_id = ? THEN compacted ELSE 0 END) FROM messages",
    )
    .bind(ids.root.to_string())
    .bind(ids.card_message.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(markers, (0, 1));
    assert_eq!(count(&pool, "messages_fts").await, 3);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_append_and_rebuild_follow_the_projection_marker_retirement_gate() {
    let (directory, record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let retired = MARKER_RETIREMENT_SCHEMA_VERSION.to_string();

    // A current-schema Space can still serve schema-77 readers while its
    // per-Space gate is 77; both append and rebuild must keep all markers.
    set_sqlite_min_reader(&pool, Some("77")).await;
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:marker-gate:77-append".to_owned(),
            vec![joined(Id::new(), "Rolling")],
        ))
        .await
        .unwrap();
    assert_legacy_projection_markers(&sqlite_projection_markers(&pool).await, 1);
    assert_eq!(
        record.projection_metadata().await.unwrap().trust(),
        ProjectionTrust::Trusted,
        "the schema-77 open gate must see the appended marker"
    );
    rebuild_offline(&record).await;
    assert_legacy_projection_markers(&sqlite_projection_markers(&pool).await, 1);
    assert_eq!(
        record.projection_metadata().await.unwrap().trust(),
        ProjectionTrust::Trusted,
        "the schema-77 open gate must see the rebuilt marker"
    );

    // At 78 an append may leave stale markers, but must not advance them.
    set_sqlite_min_reader(&pool, Some(&retired)).await;
    let stale = sqlite_projection_markers(&pool).await;
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:marker-gate:78-append".to_owned(),
            vec![joined(Id::new(), "Retired")],
        ))
        .await
        .unwrap();
    assert_eq!(sqlite_projection_markers(&pool).await, stale);

    // Rebuild invalidates first, then the retired writer does not recreate the
    // markers. A normal current open still hydrates at last_seq without them.
    rebuild_offline(&record).await;
    assert!(sqlite_projection_markers(&pool).await.is_empty());
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the projection released its record")
        .close()
        .await
        .unwrap();
    let record = Arc::new(
        Store::open_fast_for_test(sqlite_db_path(&directory))
            .await
            .unwrap(),
    );
    let projected = record.open_projected().await.unwrap();
    assert_eq!(projected.seq(), Seq::from_i64(2).unwrap());
    assert_eq!(projected.shared_state().read().unwrap().users.len(), 2);

    // Missing and malformed gates fail safe by retaining the legacy writes.
    for (index, gate) in [None, Some("broken")].into_iter().enumerate() {
        set_sqlite_min_reader(&pool, gate).await;
        projected
            .append(AppendRequest::new(
                Id::new(),
                format!("projection:marker-gate:fallback-{index}"),
                vec![joined(Id::new(), "Fallback")],
            ))
            .await
            .unwrap();
        assert_legacy_projection_markers(
            &sqlite_projection_markers(&pool).await,
            i64::try_from(index).unwrap() + 3,
        );
    }
    pool.close().await;
}

#[tokio::test]
async fn sqlite_page_delete_recreate_save_replaces_old_versions_in_one_batch() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let (drafts, ids) = private_corpus();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:page-versions-setup".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:page-v2".to_owned(),
            vec![EventDraft::new(
                EventKind::PageSaved,
                Author::Bot(ids.bot),
                json!({"page":ids.page,"version":2,"media_type":"text/html","size":5,"sha256":"d".repeat(64)}),
            )
            .acting(ids.owner)],
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "page_versions").await, 2);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:page-recreate".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::PageDeleted,
                    Author::User(ids.owner),
                    json!({"page":ids.page,"access":{"kind":"owner_only"}}),
                ),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(ids.bot),
                    json!({"page":ids.page,"owner":ids.owner,"bot":ids.bot,"source_chat":ids.chat,"title":"Recreated"}),
                )
                .acting(ids.owner),
                EventDraft::new(
                    EventKind::PageSaved,
                    Author::Bot(ids.bot),
                    json!({"page":ids.page,"version":1,"media_type":"text/html","size":5,"sha256":"e".repeat(64)}),
                )
                .acting(ids.owner),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "page_versions").await, 1);
    let version: (i64, String) =
        sqlx::query_as("SELECT version, sha256 FROM page_versions WHERE page_id = ?")
            .bind(ids.page.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(version.0, 1);
    assert_eq!(version.1, "e".repeat(64));
    let page: (i64, String) =
        sqlx::query_as("SELECT current_version, title FROM pages WHERE page_id = ?")
            .bind(ids.page.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(page, (1, "Recreated".to_owned()));
    pool.close().await;
}

#[tokio::test]
async fn sqlite_recreated_run_id_replaces_old_actions_and_finished_history_remains() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let (setup, recreate, ids) = recreated_run_corpus(false);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:run-recreate-setup".to_owned(),
            setup,
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "run_actions").await, 1);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:run-recreate".to_owned(),
            recreate,
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "run_actions").await, 1);
    let action: String = sqlx::query_scalar("SELECT action_id FROM run_actions WHERE run_id = ?")
        .bind(ids.run.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(action, ids.new_action.to_string());
    // The scoped delete runs before the upserts, so the recreated Run's own
    // `active_runs` row survives while its actions live authoritatively in
    // `runs` / `run_actions` (and `space_entities` receives 0 writes).
    let active_run_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM active_runs WHERE run_id = ?")
            .bind(ids.run.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(active_run_rows, 1);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:run-recreate-finish".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(ids.bot),
                    json!({"run":ids.run,"status":"succeeded","usage":null,"reply":null}),
                )
                .acting(ids.user),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "run_actions").await, 1);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_action_id_equal_to_run_id_does_not_collide_with_reconcile_key() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let (setup, recreate, ids) = recreated_run_corpus(true);
    assert_eq!(ids.new_action, ids.run);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:collision-setup".to_owned(),
            setup,
        ))
        .await
        .unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:collision-recreate".to_owned(),
            recreate,
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "run_actions").await, 1);
    let action: String = sqlx::query_scalar("SELECT action_id FROM run_actions WHERE run_id = ?")
        .bind(ids.run.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(action, ids.run.to_string());
    let old: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM run_actions WHERE action_id = ?")
        .bind(ids.old_action.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(old, 0);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:collision-finish".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(ids.bot),
                    json!({"run":ids.run,"status":"succeeded","usage":null,"reply":null}),
                )
                .acting(ids.user),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "run_actions").await, 1);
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
    let limit = neha_record_sql::projection::writer::chunk_row_limit(
        neha_sql::db::Dialect::Sqlite,
        ProjectionTable::Files,
        11,
    );
    assert!(
        limit * 11 <= 999,
        "every file chunk stays below the bind budget"
    );
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:chunked".to_owned(),
            files,
        ))
        .await
        .unwrap();
    let pool = pool(&directory).await;
    assert_eq!(count(&pool, "files").await, 120);
    let folded: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM files WHERE name_folded LIKE 'grüße-%'")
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
        "messages",
        "files",
        "file_scopes",
        "runs",
        "run_actions",
        "approvals",
        "pages",
        "page_versions",
        "compactions",
        "messages_fts",
        "bots",
        "chats",
    ] {
        assert_eq!(count(&pool, table).await, 0, "{table}");
    }
    assert_eq!(
        count(&pool, "questions").await,
        1,
        "question history is retained"
    );
    pool.close().await;
}

#[tokio::test]
async fn sqlite_bot_scope_delete_leaves_unrelated_runs() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let (setup, ids) = group_setup();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:scope-decoy-setup".to_owned(),
            setup,
        ))
        .await
        .unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:scope-decoy-finish".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(ids.bot),
                    json!({
                        "run":ids.run,"status":"cancelled","usage":null,"reply":null,
                    }),
                )
                .acting(ids.owner),
            ],
        ))
        .await
        .unwrap();
    // A per-Run delete would have to name each of these; the scope predicate
    // must leave every unrelated row in place. A few thousand rows already
    // make a leak impossible to miss without paying for a five-figure fixture.
    sqlx::query(
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 2000) \
         INSERT INTO runs (\
           run_id, chat_id, thread_id, bot_id, acting_id, command_id, message_id, \
           origin, quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
            usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
            usage_web_search_requests, \
           steps_json, plan_json\
         ) \
         SELECT 'unrelated-' || x, 'unrelated-chat', NULL, 'unrelated-bot', \
           'unrelated-acting', 'unrelated-command', 'unrelated-message', 'user', 0, \
            'succeeded', x, 0, 0, 0, 0, 0, 0, 0, 0, '[]', '[]' \
         FROM n",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(count(&pool, "runs").await, 2_001);
    // The scope delete must reach the Bot's Runs and the Chat's Runs through
    // their indexes instead of scanning the table. This text mirrors
    // `push_run_scope_predicate`.
    let plan =
        sqlx::query("EXPLAIN QUERY PLAN DELETE FROM runs WHERE bot_id = ? OR chat_id IN (?)")
            .bind(ids.bot.to_string())
            .bind(ids.group.to_string())
            .fetch_all(&pool)
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.get::<String, _>("detail"))
            .collect::<Vec<_>>();
    assert!(
        plan.iter()
            .any(|detail| detail.contains("runs_bot_started")),
        "the scope delete reads the Bot index: {plan:?}"
    );
    assert!(
        plan.iter().any(|detail| detail.contains("runs_chat_seq")),
        "the scope delete reads the Chat index: {plan:?}"
    );
    assert!(
        !plan.iter().any(|detail| detail.contains("SCAN runs")),
        "the scope delete must not scan every Run: {plan:?}"
    );
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:scope-decoy-delete".to_owned(),
            vec![EventDraft::new(
                EventKind::BotDeleted,
                Author::User(ids.owner),
                json!({"bot":ids.bot,"deleted_by":ids.owner,"groups":[ids.group]}),
            )],
        ))
        .await
        .unwrap();
    let unrelated: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE bot_id = 'unrelated-bot'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(unrelated, 2_000);
    assert_eq!(count(&pool, "runs").await, 2_000);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_bot_delete_scopes_foreign_run_in_owned_chat_and_refreshes_thread() {
    let (directory, record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let owner = Id::new();
    let computer = Id::new();
    let survivor_computer = Id::new();
    let deleted_bot = Id::new();
    let survivor_bot = Id::new();
    let owned_chat = Id::new();
    let chat_message = Id::new();
    let foreign_run = Id::new();
    let foreign_command = Id::new();
    let foreign_action = Id::new();
    let group = Id::new();
    let group_root = Id::new();
    let group_run = Id::new();
    let group_command = Id::new();
    let group_action = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:scope-foreign-setup".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name":"Owner","is_admin":true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/scope"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot":deleted_bot,"owner":owner,"name":"Deleted","computer":computer,"chat":Id::new()}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer":survivor_computer,"owner":owner,"kind":"hosted","workspace":"/tmp/survivor"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot":survivor_bot,"owner":owner,"name":"Survivor","computer":survivor_computer,"chat":Id::new()}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat":owned_chat,"owner":owner,"bot":deleted_bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":chat_message,"chat":owned_chat,"text":"Foreign run anchor"}),
                ),
                // A record written before runs were queued: the Started Run
                // names a Bot that differs from its Chat's Bot.
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(survivor_bot),
                    json!({
                        "run":foreign_run,"chat":owned_chat,"bot":survivor_bot,
                        "command":foreign_command,"message":chat_message,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStep,
                    Author::Bot(survivor_bot),
                    json!({"run":foreign_run,"step":1,"tool_calls":1}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(survivor_bot),
                    json!({
                        "run":foreign_run,"step":1,"action":foreign_action,
                        "tool":"screenshot","arguments":{},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group":group,"owner":owner,"name":"Team"}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({"group":group,"member":{"kind":"bot","id":deleted_bot},"added_by":owner}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":group_root,"chat":group,"text":"Root"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(deleted_bot),
                    json!({
                        "run":group_run,"chat":group,"bot":deleted_bot,
                        "command":group_command,"message":group_root,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(deleted_bot),
                    json!({
                        "run":group_run,"chat":group,"bot":deleted_bot,
                        "command":group_command,"message":group_root,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStep,
                    Author::Bot(deleted_bot),
                    json!({"run":group_run,"step":1,"tool_calls":1}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(deleted_bot),
                    json!({
                        "run":group_run,"step":1,"action":group_action,
                        "tool":"screenshot","arguments":{},
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    let foreign: (String, String) =
        sqlx::query_as("SELECT bot_id, chat_id FROM runs WHERE run_id = ?")
            .bind(foreign_run.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        foreign,
        (survivor_bot.to_string(), owned_chat.to_string()),
        "the fixture must keep the Run's Bot different from its Chat's Bot"
    );
    assert_eq!(count(&pool, "runs").await, 2);
    assert_eq!(count(&pool, "run_actions").await, 2);
    assert_eq!(thread_status(&pool, group_root).await, "working");
    assert_eq!(count(&pool, "active_runs").await, 2);

    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:scope-foreign-delete".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(deleted_bot),
                    json!({"run":group_run,"status":"failed","usage":null,"reply":null}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::BotDeleted,
                    Author::User(owner),
                    json!({"bot":deleted_bot,"deleted_by":owner,"groups":[group]}),
                ),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "runs").await, 0);
    assert_eq!(count(&pool, "run_actions").await, 0);
    assert_eq!(thread_status(&pool, group_root).await, "idle");
    for run in [foreign_run, group_run] {
        let active_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM active_runs WHERE run_id = ?")
                .bind(run.to_string())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(active_rows, 0, "Run {run} kept an active_runs row");
        let entry_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM active_run_entries WHERE run_id = ?")
                .bind(run.to_string())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(entry_rows, 0, "Run {run} kept an active_run_entries row");
    }
    let survivor: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bots WHERE bot_id = ?")
        .bind(survivor_bot.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(survivor, 1, "the surviving Bot row must stay");

    drop(projected);
    rebuild_offline(&record).await;
    assert_eq!(count(&pool, "runs").await, 0);
    assert_eq!(count(&pool, "run_actions").await, 0);
    assert_eq!(thread_status(&pool, group_root).await, "idle");
    pool.close().await;
}

#[tokio::test]
async fn sqlite_bot_delete_in_one_batch_leaves_no_foreign_run_rows() {
    let (directory, record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let owner = Id::new();
    let computer = Id::new();
    let survivor_computer = Id::new();
    let deleted_bot = Id::new();
    let survivor_bot = Id::new();
    let owned_chat = Id::new();
    let chat_message = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:same-batch-setup".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name":"Owner","is_admin":true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/scope"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot":deleted_bot,"owner":owner,"name":"Deleted","computer":computer,"chat":Id::new()}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer":survivor_computer,"owner":owner,"kind":"hosted","workspace":"/tmp/survivor"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot":survivor_bot,"owner":owner,"name":"Survivor","computer":survivor_computer,"chat":Id::new()}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat":owned_chat,"owner":owner,"bot":deleted_bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":chat_message,"chat":owned_chat,"text":"Anchor"}),
                ),
            ],
        ))
        .await
        .unwrap();
    let foreign_run = Id::new();
    let foreign_action = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:same-batch-create-delete".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(survivor_bot),
                    json!({
                        "run":foreign_run,"chat":owned_chat,"bot":survivor_bot,
                        "command":Id::new(),"message":chat_message,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStep,
                    Author::Bot(survivor_bot),
                    json!({"run":foreign_run,"step":1,"tool_calls":1}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(survivor_bot),
                    json!({
                        "run":foreign_run,"step":1,"action":foreign_action,
                        "tool":"screenshot","arguments":{},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::BotDeleted,
                    Author::User(owner),
                    json!({"bot":deleted_bot,"deleted_by":owner,"groups":[]}),
                ),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "runs").await, 0);
    assert_eq!(count(&pool, "run_actions").await, 0);
    assert_eq!(count(&pool, "active_runs").await, 0);
    assert_eq!(count(&pool, "active_run_entries").await, 0);

    drop(projected);
    rebuild_offline(&record).await;
    assert_eq!(count(&pool, "runs").await, 0);
    assert_eq!(count(&pool, "run_actions").await, 0);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_user_removed_scopes_run_in_chat_reused_from_deleted_group() {
    let (directory, record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let owner = Id::new();
    let user = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let root = Id::new();
    let run = Id::new();
    let command = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:reused-group-setup".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name":"Owner","is_admin":true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    json!({"display_name":"Member","is_admin":false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/scope"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot":bot,"owner":owner,"name":"Shared","computer":computer,"chat":Id::new()}),
                ),
                EventDraft::new(
                    EventKind::BotAccessChanged,
                    Author::User(owner),
                    json!({"bot":bot,"access":{"kind":"everyone"}}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group":group,"owner":owner,"name":"Team"}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({"group":group,"member":{"kind":"bot","id":bot},"added_by":owner}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":root,"chat":group,"text":"Root"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run":run,"chat":group,"bot":bot,"command":command,"message":root,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run":run,"chat":group,"bot":bot,"command":command,"message":root,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run":run,"status":"succeeded","usage":null,"reply":null}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::GroupDeleted,
                    Author::User(owner),
                    json!({
                        "group":group,"deleted_by":owner,"members":[owner],"was_public":false,
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "runs").await, 1);

    // The Group id is reused as this User's Chat id in the same batch that
    // removes the User. The reducer deletes the Run in that Chat, so the
    // projection scope must follow the Chat map the events build, not the
    // batch-start map.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:reused-group-user-removed".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(user),
                    json!({"chat":group,"owner":user,"bot":bot}),
                ),
                EventDraft::new(
                    EventKind::UserRemoved,
                    Author::User(user),
                    json!({"user":user,"owner":owner}),
                ),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(
        count(&pool, "runs").await,
        0,
        "the Run in the Chat created earlier in the batch must leave the projection"
    );

    drop(projected);
    rebuild_offline(&record).await;
    assert_eq!(count(&pool, "runs").await, 0);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_bot_delete_retains_archived_read_only_pages_and_versions() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let owner = Id::new();
    let member = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let owner_chat = Id::new();
    let member_chat = Id::new();
    let page = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:read-only-page".to_owned(),
            vec![
                EventDraft::new(EventKind::UserJoined, Author::User(owner), json!({"display_name":"Owner","is_admin":true})),
                EventDraft::new(EventKind::UserJoined, Author::User(member), json!({"display_name":"Member","is_admin":false})),
                EventDraft::new(EventKind::ComputerCreated, Author::User(owner), json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/run"})),
                EventDraft::new(EventKind::BotCreated, Author::User(owner), json!({"bot":bot,"owner":owner,"name":"Scout","computer":computer,"chat":owner_chat})),
                EventDraft::new(EventKind::BotAccessChanged, Author::User(owner), json!({"bot":bot,"access":{"kind":"everyone"}})),
                EventDraft::new(EventKind::ChatCreated, Author::User(owner), json!({"chat":owner_chat,"owner":owner,"bot":bot})),
                EventDraft::new(EventKind::ChatCreated, Author::User(member), json!({"chat":member_chat,"owner":member,"bot":bot})),
                EventDraft::new(EventKind::PageCreated, Author::Bot(bot), json!({"page":page,"owner":member,"bot":bot,"source_chat":member_chat,"title":"Archive"})).acting(member),
                EventDraft::new(EventKind::PageSaved, Author::Bot(bot), json!({"page":page,"version":1,"media_type":"text/html","size":5,"sha256":"2".repeat(64)})).acting(member),
                EventDraft::new(EventKind::PageArchived, Author::User(owner), json!({"page":page,"bot":bot,"archived_by":owner})),
                EventDraft::new(EventKind::BotDeleted, Author::User(owner), json!({"bot":bot,"deleted_by":owner,"groups":[]})),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "pages").await, 1);
    assert_eq!(count(&pool, "page_versions").await, 1);
    let read_only: i64 = sqlx::query_scalar("SELECT read_only FROM pages WHERE page_id = ?")
        .bind(page.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(read_only, 1);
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
    let shared_page = Id::new();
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
        EventDraft::new(EventKind::RunStep, Author::Bot(bot), json!({"run":run,"step":1,"tool_calls":1})).acting(user),
        EventDraft::new(EventKind::ActionStarted, Author::Bot(bot), json!({"run":run,"step":1,"action":Id::new(),"tool":"shell","arguments":{"command":"true"}})).acting(user),
        EventDraft::new(EventKind::PageCreated, Author::Bot(bot), json!({"page":page,"owner":user,"bot":bot,"source_chat":chat,"title":"Private"})).acting(user),
        EventDraft::new(EventKind::PageSaved, Author::Bot(bot), json!({"page":page,"version":1,"media_type":"text/html","size":5,"sha256":"f".repeat(64)})).acting(user),
        EventDraft::new(EventKind::PageCreated, Author::Bot(bot), json!({"page":shared_page,"owner":user,"bot":bot,"source_chat":chat,"title":"Shared"})).acting(user),
        EventDraft::new(EventKind::PageSaved, Author::Bot(bot), json!({"page":shared_page,"version":1,"media_type":"text/html","size":5,"sha256":"1".repeat(64)})).acting(user),
        EventDraft::new(EventKind::PageAccessChanged, Author::User(user), json!({"page":shared_page,"previous":{"kind":"owner_only"},"access":{"kind":"space"}})),
        EventDraft::new(EventKind::UserRemoved, Author::User(user), json!({"user":user,"owner":owner})),
    ])).await.unwrap();
    for table in [
        "messages",
        "files",
        "file_scopes",
        "runs",
        "run_actions",
        "messages_fts",
    ] {
        assert_eq!(count(&pool, table).await, 0, "{table}");
    }
    assert_eq!(count(&pool, "pages").await, 1);
    assert_eq!(count(&pool, "page_versions").await, 1);
    let transferred: (String, i64) =
        sqlx::query_as("SELECT owner_id, read_only FROM pages WHERE page_id = ?")
            .bind(shared_page.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(transferred, (owner.to_string(), 1));
    let user_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_users WHERE user_id = ?")
        .bind(user.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(user_rows, 0);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_repeated_message_id_in_one_batch_keeps_the_last_row() {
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
    // The record accepts a retried write under one identifier. Hot history
    // keeps both cursors; the single-row projection follows the latest one.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:duplicate".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":message,"chat":chat,"text":"first"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":message,"chat":chat,"text":"second"}),
                ),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(6).unwrap());
    let pool = pool(&directory).await;
    assert_eq!(count(&pool, "messages").await, 1);
    assert_eq!(count(&pool, "messages_fts").await, 1);
    let (text, stored_seq): (String, i64) =
        sqlx::query_as("SELECT text, seq FROM messages WHERE message_id = ?")
            .bind(message.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(text, "second");
    assert_eq!(stored_seq, 6);
    assert_eq!(count(&pool, "events").await, 6);
    pool.close().await;
}

async fn appending_ready_bot(
    projected: &ProjectedStore,
    owner: Id,
    bot: Id,
    computer: Id,
    chat: Id,
) {
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:prompt-boundary-setup".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name":"Owner","is_admin":true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/run"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot":bot,"owner":owner,"name":"Scout","computer":computer,"chat":chat}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat":chat,"owner":owner,"bot":bot}),
                ),
            ],
        ))
        .await
        .unwrap();
}

fn late_projection_batch(private: &PrivateIds, group: &GroupIds) -> Vec<EventDraft> {
    let action = Id::new();
    let approval = Id::new();
    let question = Id::new();
    let card = Id::new();
    vec![
        EventDraft::new(EventKind::FileAdded, Author::User(private.owner), json!({
            "file":Id::new(),"chat":private.chat,"name":"late.csv","media_type":"text/csv",
            "size":1,"sha256":"3".repeat(64),
        })),
        EventDraft::new(EventKind::PageSaved, Author::Bot(private.bot), json!({
            "page":private.page,"version":2,"media_type":"text/html","size":5,"sha256":"4".repeat(64),
        })).acting(private.owner),
        EventDraft::new(EventKind::RunStep, Author::Bot(group.bot), json!({"run":group.run,"step":1,"tool_calls":1})).acting(group.owner),
        EventDraft::new(EventKind::ActionStarted, Author::Bot(group.bot), json!({
            "run":group.run,"step":1,"action":action,"tool":"shell","arguments":{"command":"true"},
        })).acting(group.owner),
        EventDraft::new(EventKind::ActionFinished, Author::Bot(group.bot), json!({
            "run":group.run,"step":1,"action":action,"tool":"shell","status":"succeeded","output":"ok",
        })).acting(group.owner),
        EventDraft::new(EventKind::ApprovalRequested, Author::Bot(group.bot), json!({
            "approval":approval,"run":group.run,"bot":group.bot,"computer":group.computer,
            "chat":group.group,"acting":group.owner,"action":action,"index":0,"step":1,
            "call":"call-1","tool":"shell","arguments":{"command":"true"},
            "summary":"shell: true","reason":"first_use_local","lasting_scope":null,
            "cautions":["not_undoable"],"handoff":false,
        })).acting(group.owner),
        EventDraft::new(EventKind::ApprovalDecided, Author::User(group.owner), json!({
            "approval":approval,"run":group.run,"allow":true,"lasting":false,"user":group.owner,
        })).acting(group.owner),
        EventDraft::new(EventKind::MessageAdded, Author::Bot(group.bot), json!({
            "message":card,"chat":group.group,"text":"Continue?","run":group.run,
            "card":{"kind":"question","question":question,"input":{"text":"Continue?"}},
        })).acting(group.owner),
        EventDraft::new(EventKind::QuestionRequested, Author::Bot(group.bot), json!({
            "question":question,"message":card,"run":group.run,"chat":group.group,
            "bot":group.bot,"acting":group.owner,"step":1,"index":0,"call":"call-1",
            "input":{"text":"Continue?"},"expires_at":null,
        })).acting(group.owner),
        EventDraft::new(EventKind::ChatCompacted, Author::Bot(private.bot), json!({
            "chat":private.chat,"bot":private.bot,
            "up_to_seq":Seq::from_i64(16).unwrap(),"summary":"Late summary",
        })).acting(private.owner),
        EventDraft::new(EventKind::TaskUpdated, Author::User(group.owner), json!({
            "task":group.task,"tags":["late"],
        })),
        EventDraft::new(EventKind::AutomationFired, Author::Bot(group.bot), json!({
            "work":group.work,
            "scheduled_at":Timestamp::from_microseconds(1_700_000_900_000_000).unwrap(),
            "outcome":{"kind":"started","run":group.run},
        })).acting(group.owner),
        EventDraft::new(EventKind::MessageAdded, Author::Bot(group.bot), json!({
            "message":Id::new(),"chat":group.group,"text":"bot activity",
        })).acting(group.owner),
        EventDraft::new(EventKind::MessageAdded, Author::User(group.owner), json!({
            "message":Id::new(),"chat":group.group,"text":"late reply","reply_to":group.root,
        })),
    ]
}

#[tokio::test]
async fn sqlite_repeated_group_message_keeps_activity_and_thread_batched_or_split() {
    let (batch_directory, batch_record, batch_store) = sqlite_store().await;
    let (split_directory, split_record, split_store) = sqlite_store().await;
    let (setup, ids) = group_setup();
    for store in [&batch_store, &split_store] {
        store
            .append(AppendRequest::new(
                Id::new(),
                "projection:repeat-group-setup".to_owned(),
                setup.clone(),
            ))
            .await
            .unwrap();
    }
    let reply = Id::new();
    let first = EventDraft::new(
        EventKind::MessageAdded,
        Author::Bot(ids.bot),
        json!({
            "message":reply,"chat":ids.group,"text":"first reply","reply_to":ids.root,
        }),
    )
    .acting(ids.owner);
    let second = EventDraft::new(
        EventKind::MessageAdded,
        Author::Bot(ids.bot),
        json!({
            "message":reply,"chat":ids.group,"text":"second reply","reply_to":ids.root,
        }),
    )
    .acting(ids.owner);
    batch_store
        .append(AppendRequest::new(
            Id::new(),
            "projection:repeat-group-batch".to_owned(),
            vec![first.clone(), second.clone()],
        ))
        .await
        .unwrap();
    for (id, draft) in [
        ("projection:repeat-group-split-1", first),
        ("projection:repeat-group-split-2", second),
    ] {
        split_store
            .append(AppendRequest::new(Id::new(), id.to_owned(), vec![draft]))
            .await
            .unwrap();
    }

    let mut rows = Vec::new();
    for (directory, record) in [
        (&batch_directory, &batch_record),
        (&split_directory, &split_record),
    ] {
        let pool = pool(directory).await;
        let last_seq = record.last_seq().await.unwrap().as_i64();
        let (text, seq): (String, i64) =
            sqlx::query_as("SELECT text, seq FROM messages WHERE message_id = ?")
                .bind(reply.to_string())
                .fetch_one(&pool)
                .await
                .unwrap();
        let (last_message, last_activity): (String, i64) = sqlx::query_as(
            "SELECT last_message_id, last_seq FROM group_bot_activity \
             WHERE group_id = ? AND bot_id = ?",
        )
        .bind(ids.group.to_string())
        .bind(ids.bot.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
        let (reply_count, latest_json, last_thread_seq): (i64, Option<String>, i64) =
            sqlx::query_as(
                "SELECT reply_count, latest_json, last_activity_seq FROM threads \
                 WHERE thread_id = ?",
            )
            .bind(ids.root.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
        // The append assigns its own wall-clock time per store, so compare the
        // record-derived preview and cursor instead of the whole latest row.
        let latest = latest_json.map(|json| {
            let value: serde_json::Value = serde_json::from_str(&json).unwrap();
            (
                value["preview"].as_str().unwrap().to_owned(),
                value["seq"].as_str().unwrap().to_owned(),
            )
        });
        rows.push((
            text,
            seq,
            last_message,
            last_activity,
            reply_count,
            latest,
            last_thread_seq,
            last_seq,
        ));
        pool.close().await;
    }
    assert_eq!(
        rows[0], rows[1],
        "one batch and two split batches write the same rows"
    );
    let (text, seq, last_message, last_activity, reply_count, latest, last_thread_seq, last_seq) =
        &rows[0];
    assert_eq!(text, "second reply");
    assert_eq!(*seq, *last_seq);
    assert_eq!(last_message, &reply.to_string());
    assert_eq!(*last_activity, *last_seq);
    assert_eq!(*reply_count, 3, "each MessageAdded counts as one reply");
    assert_eq!(
        latest,
        &Some(("second reply".to_owned(), last_seq.to_string()))
    );
    assert_eq!(*last_thread_seq, *last_seq);
}

#[tokio::test]
async fn sqlite_cascade_delete_clears_only_the_removed_chats_cursors() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let owner = Id::new();
    let user = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let removed_chat = Id::new();
    let kept_chat = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:cursor-cascade-setup".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name":"Owner","is_admin":true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    json!({"display_name":"Member","is_admin":false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/run"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot":bot,"owner":owner,"name":"Scout","computer":computer,"chat":kept_chat}),
                ),
                EventDraft::new(
                    EventKind::BotAccessChanged,
                    Author::User(owner),
                    json!({"bot":bot,"access":{"kind":"everyone"}}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat":kept_chat,"owner":owner,"bot":bot}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(user),
                    json!({"chat":removed_chat,"owner":user,"bot":bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(user),
                    json!({"message":Id::new(),"chat":removed_chat,"text":"removed"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":Id::new(),"chat":kept_chat,"text":"kept"}),
                ),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "messages").await, 2);

    // A later batch removes the User and with it the private Chat it owned.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:cursor-cascade".to_owned(),
            vec![EventDraft::new(
                EventKind::UserRemoved,
                Author::User(user),
                json!({"user":user,"owner":owner}),
            )],
        ))
        .await
        .unwrap();
    let remaining: Vec<(String, String)> =
        sqlx::query_as("SELECT chat_id, text FROM messages ORDER BY chat_id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        remaining,
        [(kept_chat.to_string(), "kept".to_owned())],
        "only the removed Chat's message rows go"
    );
    pool.close().await;
}

#[tokio::test]
async fn sqlite_handoff_budget_counts_the_thread_s_automatic_handoffs() {
    let (directory, record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let (setup, ids) = group_setup();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:handoff-budget-setup".to_owned(),
            setup,
        ))
        .await
        .unwrap();
    let bot_handoff = |message: Id, text: &str| {
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(ids.bot),
            json!({
                "message":message,"chat":ids.group,"text":text,
                "reply_to":ids.root,
                "run":ids.run,
                "runs":[Id::new()],
                "mentions":[ids.target_bot],
                "handoff":{"root":ids.root,"hop":1,"path":[ids.bot, ids.target_bot],"command":Id::new()},
            }),
        )
        .acting(ids.owner)
    };
    let first = Id::new();
    let second = Id::new();
    let late_first = Id::new();
    let late_second = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:handoff-budget".to_owned(),
            vec![
                bot_handoff(first, "first hop"),
                bot_handoff(second, "second hop"),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(ids.owner),
                    json!({"message":Id::new(),"chat":ids.group,"text":"human","reply_to":ids.root}),
                ),
                bot_handoff(late_first, "third hop"),
                bot_handoff(late_second, "fourth hop"),
            ],
        ))
        .await
        .unwrap();
    let budget = record
        .reader()
        .handoff_count(HandoffBudgetRequest {
            chat: ids.group,
            thread: Some(ids.root),
        })
        .await
        .unwrap();
    assert_eq!(budget, 2, "two handoffs follow the latest human Message");
    let other_thread = record
        .reader()
        .handoff_count(HandoffBudgetRequest {
            chat: ids.group,
            thread: Some(Id::new()),
        })
        .await
        .unwrap();
    assert_eq!(other_thread, 0, "the budget is scoped to one Thread");
    pool.close().await;
}

#[tokio::test]
async fn sqlite_bot_reply_gate_reads_messages_bot_id() {
    let (directory, record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let bot_msg = Id::new();
    let user_msg = Id::new();
    appending_ready_bot(&projected, owner, bot, computer, chat).await;
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:bot-reply-messages".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({"message":bot_msg,"chat":chat,"text":"bot"}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":user_msg,"chat":chat,"text":"plain user"}),
                ),
            ],
        ))
        .await
        .unwrap();
    let bot_id_col: Option<String> =
        sqlx::query_scalar("SELECT bot_id FROM messages WHERE message_id = ?")
            .bind(bot_msg.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(bot_id_col.as_deref(), Some(bot.to_string().as_str()));
    let user_bot_id_col: Option<String> =
        sqlx::query_scalar("SELECT bot_id FROM messages WHERE message_id = ?")
            .bind(user_msg.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(user_bot_id_col, None);
    let gate = |after: i64, upto: i64| BotReplyQuery {
        chat,
        thread: None,
        after: Seq::from_i64(after).unwrap(),
        upto: Seq::from_i64(upto).unwrap(),
    };
    assert!(
        record.reader().bot_replied_since(gate(4, 6)).await.unwrap(),
        "the Bot Message at seq 5 counts via messages.bot_id"
    );
    assert!(
        !record.reader().bot_replied_since(gate(5, 6)).await.unwrap(),
        "a window after the Bot write holds only User writes"
    );
    pool.close().await;
}

#[tokio::test]
async fn sqlite_handoff_budget_uses_the_thread_index_and_ignores_other_threads() {
    let (directory, record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let (setup, ids) = group_setup();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:handoff-index-setup".to_owned(),
            setup,
        ))
        .await
        .unwrap();
    let budget_sql = "SELECT COUNT(*) FROM messages \
         WHERE chat_id = ? AND thread_id = ? AND handoff_json IS NOT NULL \
           AND seq > (SELECT COALESCE(MAX(seq), 0) FROM messages \
                      WHERE chat_id = ? AND thread_id = ? AND bot_id IS NULL)";
    let plan = || {
        let pool = pool.clone();
        async move {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "EXPLAIN QUERY PLAN {budget_sql}"
            )))
            .bind(ids.group.to_string())
            .bind(ids.root.to_string())
            .bind(ids.group.to_string())
            .bind(ids.root.to_string())
            .fetch_all(&pool)
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.get::<String, _>("detail"))
            .collect::<Vec<_>>()
        }
    };
    let before = plan().await;
    assert!(
        before
            .iter()
            .any(|detail| detail.contains("messages_chat_thread_seq")),
        "the handoff budget reads the Thread index: {before:?}"
    );

    // A sibling Thread in the same Chat grows without touching this plan or
    // the budget answer.
    let mut transaction = pool.begin().await.unwrap();
    for chunk in 0..200 {
        let mut sql = String::from(
            "INSERT INTO messages \
             (message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
              runs_json, mentions_json, all_bots, compacted, bot_id) VALUES ",
        );
        for row in 0..50 {
            if row > 0 {
                sql.push(',');
            }
            sql.push_str(
                "(?,?,'sibling-thread','{\"kind\":\"user\",\"id\":\"x\"}','x','x',1,?,'[]','[]',0,0,NULL)",
            );
        }
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        for row in 0..50 {
            let value = chunk * 50 + row + 1;
            query = query
                .bind(format!("sib-{value}"))
                .bind(ids.group.to_string())
                .bind(i64::from(value) + 1_000);
        }
        query.execute(&mut *transaction).await.unwrap();
    }
    transaction.commit().await.unwrap();
    let after = plan().await;
    assert_eq!(before, after, "the sibling Thread changed the query plan");

    // One handoff follows the latest human Message in this Thread; the one
    // before it does not count.
    for (seq, handoff) in [(100_i64, Some("{}")), (101, None), (102, Some("{}"))] {
        sqlx::query(
            "INSERT INTO messages \
             (message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
              handoff_json, runs_json, mentions_json, all_bots, compacted, bot_id) \
             VALUES (?, ?, ?, '{\"kind\":\"user\",\"id\":\"x\"}', 'x', 'x', 1, ?, ?, '[]', '[]', 0, 0, ?)",
        )
        .bind(format!("budget-{seq}"))
        .bind(ids.group.to_string())
        .bind(ids.root.to_string())
        .bind(seq)
        .bind(handoff.map(str::to_owned))
        .bind(if handoff.is_some() {
            Some(ids.bot.to_string())
        } else {
            None
        })
        .execute(&pool)
        .await
        .unwrap();
    }
    let budget = record
        .reader()
        .handoff_count(HandoffBudgetRequest {
            chat: ids.group,
            thread: Some(ids.root),
        })
        .await
        .unwrap();
    assert_eq!(budget, 1);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_bot_reply_range_ignores_unrelated_rows() {
    let (directory, record, projected) = sqlite_store().await;
    let (setup, ids) = private_corpus();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:cursor-range-setup".to_owned(),
            setup,
        ))
        .await
        .unwrap();
    for index in 0..3 {
        let draft = EventDraft::new(
            EventKind::MessageAdded,
            Author::User(ids.owner),
            json!({"message":Id::new(),"chat":ids.chat,"text":format!("message {index}")}),
        );
        projected
            .append(AppendRequest::new(
                Id::new(),
                format!("projection:cursor-range-{index}"),
                vec![draft],
            ))
            .await
            .unwrap();
    }
    // A second Conversation's history is large but never part of this read.
    let pool = pool(&directory).await;
    sqlx::query(
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 2000) \
         INSERT INTO messages \
         (message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
          runs_json, mentions_json, all_bots, compacted, bot_id) \
         SELECT 'm' || printf('%08d', x), 'unrelated', NULL, \
                '{\"kind\":\"user\",\"id\":\"x\"}', 'text', 'text', 1, x, \
                '[]', '[]', 0, 0, NULL FROM n",
    )
    .execute(&pool)
    .await
    .unwrap();
    // The fixture's volume no longer has to model index cost, so assert the
    // plan directly. This text mirrors `read_bot_replied_since`; the test still
    // asks the real reader below.
    let plan = sqlx::query(
        "EXPLAIN QUERY PLAN SELECT EXISTS(SELECT 1 FROM messages \
         WHERE chat_id = ? AND thread_id IS NULL AND seq > ? AND seq <= ? \
           AND bot_id IS NOT NULL)",
    )
    .bind("chat")
    .bind(0_i64)
    .bind(1_i64)
    .fetch_all(&pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| row.get::<String, _>("detail"))
    .collect::<Vec<_>>();
    assert!(
        plan.iter()
            .any(|detail| detail.contains("messages_chat_thread_seq")),
        "the Bot reply range reads the Chat index: {plan:?}"
    );
    assert!(
        !plan.iter().any(|detail| detail.contains("SCAN messages")),
        "the Bot reply range must not scan every Chat: {plan:?}"
    );
    let last = record.last_seq().await.unwrap();
    assert!(
        record
            .reader()
            .bot_replied_since(BotReplyQuery {
                chat: ids.chat,
                thread: None,
                after: Seq::ZERO,
                upto: last,
            })
            .await
            .unwrap(),
        "the unrelated Conversation is excluded"
    );
    assert!(
        !record
            .reader()
            .bot_replied_since(BotReplyQuery {
                chat: ids.chat,
                thread: None,
                after: last,
                upto: last,
            })
            .await
            .unwrap(),
        "an empty window has no Bot write"
    );
    pool.close().await;
}
struct CountingBase<'a> {
    state: &'a State,
    reads: Cell<usize>,
    run_reads: Cell<usize>,
}

impl ProjectionBase for CountingBase<'_> {
    fn state(&self) -> &State {
        self.state
    }

    fn run(&self, id: &Id) -> Option<&neha_record::state::RunView> {
        self.reads.set(self.reads.get() + 1);
        self.run_reads.set(self.run_reads.get() + 1);
        self.state.runs.get(id)
    }

    fn screenshot_generation(&self, id: &Id) -> Option<&u64> {
        self.reads.set(self.reads.get() + 1);
        self.state.screenshot_generations.get(id)
    }

    fn is_threaded_container(&self, group: &Id) -> bool {
        self.reads.set(self.reads.get() + 1);
        neha_record::state::StateAccess::is_threaded_container(self.state, *group)
    }

    fn chat(&self, id: &Id) -> Option<&neha_record::state::ChatView> {
        self.reads.set(self.reads.get() + 1);
        self.state.chats.get(id)
    }

    fn group(&self, id: &Id) -> Option<&neha_record::state::GroupView> {
        self.reads.set(self.reads.get() + 1);
        self.state.groups.get(id)
    }

    fn board(&self, id: &Id) -> Option<&neha_record::state::BoardView> {
        self.reads.set(self.reads.get() + 1);
        self.state.boards.get(id)
    }

    fn chat_run_failed(&self, id: &Id) -> bool {
        self.reads.set(self.reads.get() + 1);
        self.state.chat_runs.get(id).is_some_and(|runs| runs.failed)
    }
}

#[test]
fn projection_planner_uses_constant_point_reads_with_large_base_history() {
    let chat = Id::new();
    let base = State::default();
    let cold_base = ColdSnapshot {
        pages: (0..5_000)
            .map(|_| {
                let page = Id::new();
                (page, state_page(page, chat))
            })
            .collect(),
        ..ColdSnapshot::default()
    };
    let counted = CountingBase {
        state: &base,
        reads: Cell::new(0),
        run_reads: Cell::new(0),
    };
    let mutations = ProjectionPlanner::mutations(
        &counted,
        &StateDelta::default(),
        &cold_base,
        &ColdDelta::default(),
        &[],
        &[],
    )
    .unwrap();
    assert!(mutations.is_empty());
    assert_eq!(
        counted.reads.get(),
        0,
        "an untouched batch needs no base reads"
    );
}

fn recorded_event(kind: EventKind, sequence: Seq, data: serde_json::Value) -> neha::record::Event {
    neha::record::Event {
        seq: sequence,
        kind,
        version: neha::record::KIND_VERSION,
        at: Timestamp::UNIX_EPOCH,
        author: Author::User(Id::new()),
        acting: None,
        command: Some(Id::new()),
        data,
    }
}

fn owned_chat(id: Id, owner: Id) -> ChatView {
    ChatView {
        id,
        owner,
        bot: Id::new(),
        status: ChatStatus::Idle,
        active_run: None,
        plan: None,
        waiting: None,
        background: None,
        last_message_preview: None,
        work_plan: None,
        work_plan_summary: None,
    }
}

#[test]
fn run_scopes_follow_chat_ownership_in_event_order() {
    let owner = Id::new();
    let user = Id::new();
    let bot = Id::new();
    let user_chat = Id::new();
    let bot_chat = Id::new();
    let created_bot_chat = Id::new();
    // The reused Group id is a Chat only once this batch creates it.
    let reused = Id::new();
    let mut chats = std::collections::HashMap::new();
    chats.insert(user_chat, owned_chat(user_chat, user));
    let mut owned_by_bot = owned_chat(bot_chat, owner);
    owned_by_bot.bot = bot;
    chats.insert(bot_chat, owned_by_bot);
    let events = [
        recorded_event(
            EventKind::ChatCreated,
            Seq::from_i64(1).unwrap(),
            json!({"chat":reused,"owner":user,"bot":bot}),
        ),
        recorded_event(
            EventKind::ChatCreated,
            Seq::from_i64(2).unwrap(),
            json!({"chat":created_bot_chat,"owner":owner,"bot":bot}),
        ),
        // The reducer removes every Chat the User owns at this point,
        // including the one this batch created under a reused Group id.
        recorded_event(
            EventKind::UserRemoved,
            Seq::from_i64(3).unwrap(),
            json!({"user":user,"owner":owner}),
        ),
        // The Bot keeps the Chats that still exist at this point: its own
        // existing Chat and the one this batch created. The removed User
        // Chats are already gone from the reducer's map.
        recorded_event(
            EventKind::BotDeleted,
            Seq::from_i64(4).unwrap(),
            json!({"bot":bot,"deleted_by":owner,"groups":[]}),
        ),
    ];
    let mut removed = vec![user_chat, reused];
    removed.sort_unstable();
    let mut bot_owned = vec![bot_chat, created_bot_chat];
    bot_owned.sort_unstable();
    assert_eq!(
        run_scopes(&chats, &events).unwrap(),
        vec![
            RunScope::Chats(removed),
            RunScope::Bot {
                bot,
                chats: bot_owned,
            },
        ]
    );
}

#[test]
fn projection_planner_coalesces_a_bot_cascade_into_one_scope_delete() {
    let bot = Id::new();
    let owned = Id::new();
    let mut base = State::default();
    let mut chat = owned_chat(owned, Id::new());
    chat.bot = bot;
    base.chats.insert(owned, chat);
    base.chats
        .insert(Id::new(), owned_chat(Id::new(), Id::new()));
    let events = [recorded_event(
        EventKind::BotDeleted,
        Seq::from_i64(9).unwrap(),
        json!({"bot":bot,"deleted_by":Id::new(),"groups":[]}),
    )];
    let scopes = run_scopes(&base.chats, &events).unwrap();
    let mut delta = StateDelta::default();
    // The reducer still emits one tombstone per Run; the derived scope must
    // replace all of them with a single predicate and no Run view reads.
    for _ in 0..100_000 {
        delta.runs.changes.push((
            Id::new(),
            Change::Delete {
                seq: Seq::from_i64(9).unwrap(),
            },
        ));
    }
    let counted = CountingBase {
        state: &base,
        reads: Cell::new(0),
        run_reads: Cell::new(0),
    };
    let mutations = ProjectionPlanner::mutations(
        &counted,
        &delta,
        &ColdSnapshot::default(),
        &ColdDelta::default(),
        &events,
        &scopes,
    )
    .unwrap();
    assert_eq!(
        counted.run_reads.get(),
        0,
        "a Bot scope needs no base Run view"
    );
    assert_eq!(counted.reads.get(), 0);
    assert!(
        mutations.iter().any(|mutation| matches!(
            mutation,
            ProjectionMutation::RunScopeDelete { scope }
                if *scope == RunScope::Bot { bot, chats: vec![owned] }
        )),
        "{mutations:?}"
    );
    assert!(
        mutations.iter().any(|mutation| matches!(
            mutation,
            ProjectionMutation::MessageScopeDelete { chat_id } if *chat_id == owned
        )),
        "the cascade must clear the Chat's cursor log by scope: {mutations:?}"
    );
}

#[test]
fn projection_planner_scopes_a_user_cascade_to_owned_chats() {
    let owner = Id::new();
    let user = Id::new();
    let owned = Id::new();
    let shared = Id::new();
    let mut base = State::default();
    base.chats.insert(owned, owned_chat(owned, user));
    base.chats.insert(shared, owned_chat(shared, owner));
    let events = [recorded_event(
        EventKind::UserRemoved,
        Seq::from_i64(9).unwrap(),
        json!({"user":user,"owner":owner}),
    )];
    let scopes = run_scopes(&base.chats, &events).unwrap();
    let mut delta = StateDelta::default();
    delta.runs.changes.push((
        Id::new(),
        Change::Delete {
            seq: Seq::from_i64(9).unwrap(),
        },
    ));
    let counted = CountingBase {
        state: &base,
        reads: Cell::new(0),
        run_reads: Cell::new(0),
    };
    let mutations = ProjectionPlanner::mutations(
        &counted,
        &delta,
        &ColdSnapshot::default(),
        &ColdDelta::default(),
        &events,
        &scopes,
    )
    .unwrap();
    assert_eq!(
        counted.run_reads.get(),
        0,
        "a User scope needs no base Run view"
    );
    assert_eq!(counted.reads.get(), 0);
    assert!(
        mutations.iter().any(|mutation| matches!(
            mutation,
            ProjectionMutation::RunScopeDelete { scope }
                if *scope == RunScope::Chats(vec![owned])
        )),
        "{mutations:?}"
    );
    assert!(
        mutations.iter().any(|mutation| matches!(
            mutation,
            ProjectionMutation::MessageScopeDelete { chat_id } if *chat_id == owned
        )),
        "the cascade must clear the Chat's cursor log by scope: {mutations:?}"
    );
}

#[test]
fn approval_cards_have_no_vec_ordinal_after_cold_delete_and_replacement() {
    let run = Id::new();
    let first = Id::new();
    let replaced = Id::new();
    let last = Id::new();
    let mut cold_base = ColdSnapshot::default();
    cold_base.approvals.insert(first, approval_view(first, run));
    cold_base
        .approvals
        .insert(replaced, approval_view(replaced, run));
    cold_base.approvals.insert(last, approval_view(last, run));
    let mut cold_delta = ColdDelta::default();
    cold_delta.approvals.changes.extend([
        (
            first,
            Change::Delete {
                seq: Seq::from_i64(10).unwrap(),
            },
        ),
        (
            last,
            Change::Upsert(Touch {
                value: approval_view(last, run),
                seq: Seq::from_i64(10).unwrap(),
            }),
        ),
        (
            replaced,
            Change::Upsert(Touch {
                value: approval_view(replaced, run),
                seq: Seq::from_i64(11).unwrap(),
            }),
        ),
    ]);
    let mutations = ProjectionPlanner::mutations(
        &State::default(),
        &StateDelta::default(),
        &cold_base,
        &cold_delta,
        &[],
        &[],
    )
    .unwrap();
    let mut cards = BTreeMap::new();
    let mut deleted = BTreeSet::new();
    for mutation in mutations {
        match mutation {
            ProjectionMutation::ApprovalUpsert(row) => {
                let card: serde_json::Value = serde_json::from_str(&row.card_json).unwrap();
                assert!(card.get("ordinal").is_none());
                cards.insert(row.approval_id, card);
            }
            ProjectionMutation::ApprovalDelete(id) => {
                deleted.insert(id);
            }
            _ => {}
        }
    }
    assert_eq!(deleted, BTreeSet::from([first]));
    assert_eq!(cards.len(), 2);
    assert!(cards.contains_key(&last.to_string()));
    assert!(cards.contains_key(&replaced.to_string()));
    assert!(!cards.contains_key(&first.to_string()));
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

#[tokio::test]
async fn sqlite_group_created_and_deleted_in_one_batch_keeps_only_message_history() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let owner = Id::new();
    let group = Id::new();
    let root = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:group-create-delete".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name":"Owner","is_admin":true}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group":group,"owner":owner,"name":"Temporary"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":root,"chat":group,"text":"retained"}),
                ),
                EventDraft::new(
                    EventKind::GroupDeleted,
                    Author::User(owner),
                    json!({"group":group,"deleted_by":owner,"members":[owner],"was_public":false}),
                ),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "messages").await, 1);
    assert_eq!(count(&pool, "messages_fts").await, 1);
    assert_eq!(count(&pool, "threads").await, 0);
    pool.close().await;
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
        "message":ids.root,"origin":"automation","automation":ids.work,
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
            EventKind::AutomationAdded,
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
async fn sqlite_standing_run_writer_roundtrips_baseline_identity() {
    let (directory, record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let (setup, ids) = group_setup();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:automation-writer-setup".to_owned(),
            setup,
        ))
        .await
        .unwrap();
    let run = Id::new();
    let first = Id::new();
    let last = Id::new();
    let command = Id::new();
    let scheduled_at = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    let queued = json!({
        "run": run, "chat": ids.group, "bot": ids.bot, "command": command,
        "message": ids.root, "origin": "automation", "automation": ids.work,
        "quiet": true, "automation_command": "check", "automation_interval": 300,
        "automation_generation": 0, "automation_scheduled_at": scheduled_at,
        "automation_manual": false,
    });
    let events = vec![
        EventDraft::new(EventKind::RunQueued, Author::Bot(ids.bot), queued.clone())
            .acting(ids.owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(ids.bot),
            json!({"run":run,"chat":ids.group,"bot":ids.bot,"command":command,"message":ids.root}),
        )
        .acting(ids.owner),
        EventDraft::new(
            EventKind::RunStep,
            Author::Bot(ids.bot),
            json!({"run":run,"step":1,"tool_calls":1}),
        )
        .acting(ids.owner),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(ids.bot),
            json!({"run":run,"step":1,"action":first,"tool":"shell","arguments":{"command":"check"}}),
        )
        .acting(ids.owner),
        EventDraft::new(
            EventKind::ActionFinished,
            Author::Bot(ids.bot),
            json!({"run":run,"step":1,"action":first,"tool":"shell","status":"succeeded","output":"first","shell":{"exit_code":0,"stdout_sha256":"a".repeat(64),"stdout":"first","stdout_truncated":false,"stdout_complete":true}}),
        )
        .acting(ids.owner),
        EventDraft::new(
            EventKind::RunStep,
            Author::Bot(ids.bot),
            json!({"run":run,"step":2,"tool_calls":1}),
        )
        .acting(ids.owner),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(ids.bot),
            json!({"run":run,"step":2,"action":last,"tool":"shell","arguments":{"command":"check"}}),
        )
        .acting(ids.owner),
        EventDraft::new(
            EventKind::ActionFinished,
            Author::Bot(ids.bot),
            json!({"run":run,"step":2,"action":last,"tool":"shell","status":"succeeded","output":"last","shell":{"exit_code":0,"stdout_sha256":"b".repeat(64),"stdout":"last","stdout_truncated":false,"stdout_complete":true}}),
        )
        .acting(ids.owner),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(ids.bot),
            json!({"run":run,"status":"succeeded","usage":null,"reply":null}),
        )
        .acting(ids.owner),
        EventDraft::new(
            EventKind::AutomationFired,
            Author::Bot(ids.bot),
            json!({"work":ids.work,"scheduled_at":scheduled_at,"outcome":{"kind":"checked","run":run}}),
        )
        .acting(ids.owner),
    ];
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:automation-writer".to_owned(),
            events,
        ))
        .await
        .unwrap();

    let row: (Option<String>, Option<i64>, Option<i64>, i64) = sqlx::query_as(
        "SELECT standing_command, standing_interval, standing_generation, standing_manual \
         FROM runs WHERE run_id = ?",
    )
    .bind(run.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row, (Some("check".to_owned()), Some(300), Some(0), 0));
    let stored = record
        .reader()
        .run_by_id(run)
        .await
        .unwrap()
        .expect("the projected quiet Run");
    assert_eq!(stored.automation_command.as_deref(), Some("check"));
    assert_eq!(stored.automation_interval, Some(300));
    assert_eq!(stored.automation_generation, Some(0));
    assert!(!stored.automation_manual);
    assert_eq!(stored.actions.len(), 2);
    pool.close().await;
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
    assert_eq!(count(&pool, "threads").await, 1);
    let status: String =
        sqlx::query_scalar("SELECT last_run_status FROM threads WHERE thread_id = ?")
            .bind(ids.root.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "working");
    let run_thread: Option<String> =
        sqlx::query_scalar("SELECT thread_id FROM runs WHERE run_id = ?")
            .bind(ids.run.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(run_thread.as_deref(), Some(ids.root.to_string().as_str()));

    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:real-wait".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunWaiting,
                    Author::Bot(ids.bot),
                    json!({"run":ids.run,"reason":"control"}),
                )
                .acting(ids.owner),
            ],
        ))
        .await
        .unwrap();
    let status: String =
        sqlx::query_scalar("SELECT last_run_status FROM threads WHERE thread_id = ?")
            .bind(ids.root.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "waiting");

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
        sqlx::query_scalar("SELECT last_run_status FROM threads WHERE thread_id = ?")
            .bind(ids.root.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        status, "waiting",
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
        EventDraft::new(EventKind::AutomationFired, Author::Bot(ids.bot), json!({
            "work":ids.work,"scheduled_at":scheduled,"outcome":{"kind":"started","run":ids.run},
        })).acting(ids.owner),
        EventDraft::new(EventKind::ChatCompacted, Author::Bot(ids.bot), json!({
            "chat":ids.group,"thread":ids.root,"bot":ids.bot,
            "up_to_seq":Seq::from_i64(11).unwrap(),"summary":"Group summary",
        })).acting(ids.owner),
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
            "projection:group-history".to_owned(),
            second,
        ))
        .await
        .unwrap();
    let firing_status: Option<String> =
        sqlx::query_scalar("SELECT run_status FROM standing_firings WHERE work_id = ?")
            .bind(ids.work.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(firing_status.as_deref(), Some("waiting"));

    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:group-run-finish".to_owned(),
            vec![EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(ids.bot),
                json!({"run":ids.run,"status":"failed","error":"boom","usage":null,"reply":null}),
            )
            .acting(ids.owner)],
        ))
        .await
        .unwrap();
    let firing_status: Option<String> =
        sqlx::query_scalar("SELECT run_status FROM standing_firings WHERE work_id = ?")
            .bind(ids.work.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(firing_status.as_deref(), Some("failed"));
    let status: String =
        sqlx::query_scalar("SELECT last_run_status FROM threads WHERE thread_id = ?")
            .bind(ids.root.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "failed");

    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:group-delete".to_owned(),
            vec![EventDraft::new(
                EventKind::GroupDeleted,
                Author::User(ids.owner),
                json!({"group":ids.group,"deleted_by":ids.owner,"members":[ids.owner],"was_public":false}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "threads").await, 0);
    for (table, expected) in [
        ("messages", 4),
        ("runs", 1),
        ("tasks", 1),
        ("compactions", 1),
        ("standing_firings", 1),
        ("group_bot_activity", 2),
        ("messages_fts", 4),
    ] {
        assert_eq!(count(&pool, table).await, expected, "{table}");
    }
    let firing =
        sqlx::query("SELECT run_id, run_status, run_error FROM standing_firings WHERE work_id = ?")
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
        "SELECT COUNT(*) FROM group_bot_activity WHERE group_id = ? AND last_message_id = ?",
    )
    .bind(ids.group.to_string())
    .bind(handoff.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(activity, 2);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_run_delete_refreshes_group_thread_status() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let (setup, ids) = group_setup();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:run-delete-setup".to_owned(),
            setup,
        ))
        .await
        .unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:run-delete-prepare".to_owned(),
            vec![EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(ids.bot),
                json!({"run":ids.run,"status":"failed","error":"done","usage":null,"reply":null}),
            )
            .acting(ids.owner)],
        ))
        .await
        .unwrap();
    assert_eq!(thread_status(&pool, ids.root).await, "failed");
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:run-delete".to_owned(),
            vec![EventDraft::new(
                EventKind::BotDeleted,
                Author::User(ids.owner),
                json!({"bot":ids.bot,"deleted_by":ids.owner,"groups":[ids.group]}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "runs").await, 0);
    assert_eq!(count(&pool, "threads").await, 1);
    let status: String =
        sqlx::query_scalar("SELECT last_run_status FROM threads WHERE thread_id = ?")
            .bind(ids.root.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "idle");
    pool.close().await;
}

#[tokio::test]
async fn sqlite_subagent_and_delivery_runs_keep_reducer_thread_status_semantics() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let (setup, ids) = group_setup();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:subagent-setup".to_owned(),
            setup,
        ))
        .await
        .unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:parent-success".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(ids.bot),
                    json!({"run":ids.run,"status":"succeeded","usage":null,"reply":null}),
                )
                .acting(ids.owner),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(thread_status(&pool, ids.root).await, "idle");

    let child = Id::new();
    let subagent = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:child-waiting".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(ids.bot),
                    json!({
                        "run":child,"chat":ids.group,"bot":ids.bot,"command":child,
                        "message":ids.root,"origin":"subagent","subagent":subagent,
                        "subagent_parent":ids.run,"input":"delegated",
                    }),
                )
                .acting(ids.owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(ids.bot),
                    json!({"run":child,"chat":ids.group,"bot":ids.bot,"command":child,"message":ids.root}),
                )
                .acting(ids.owner),
                EventDraft::new(
                    EventKind::RunWaiting,
                    Author::Bot(ids.bot),
                    json!({"run":child,"reason":"control"}),
                )
                .acting(ids.owner),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(
        thread_status(&pool, ids.root).await,
        "idle",
        "child waiting is excluded"
    );
    let child_thread: Option<String> =
        sqlx::query_scalar("SELECT thread_id FROM runs WHERE run_id = ?")
            .bind(child.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(child_thread.as_deref(), Some(ids.root.to_string().as_str()));

    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:child-failed".to_owned(),
            vec![EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(ids.bot),
                json!({"run":child,"status":"failed","error":"child failed","usage":null,"reply":null}),
            )
            .acting(ids.owner)],
        ))
        .await
        .unwrap();
    assert_eq!(
        thread_status(&pool, ids.root).await,
        "idle",
        "child failure is excluded"
    );

    let delivery = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:delivery-waiting".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(ids.bot),
                    json!({
                        "run":delivery,"chat":ids.group,"bot":ids.bot,"command":delivery,
                        "message":ids.root,"origin":"subagent_delivery",
                    }),
                )
                .acting(ids.owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(ids.bot),
                    json!({"run":delivery,"chat":ids.group,"bot":ids.bot,"command":delivery,"message":ids.root}),
                )
                .acting(ids.owner),
                EventDraft::new(
                    EventKind::RunWaiting,
                    Author::Bot(ids.bot),
                    json!({"run":delivery,"reason":"control"}),
                )
                .acting(ids.owner),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(
        thread_status(&pool, ids.root).await,
        "waiting",
        "delivery remains visible"
    );

    let missing_anchor = Id::new();
    let missing_message = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:missing-anchor".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(ids.bot),
                    json!({
                        "run":missing_anchor,"chat":ids.group,"bot":ids.bot,
                        "command":missing_anchor,"message":missing_message,
                    }),
                )
                .acting(ids.owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(ids.bot),
                    json!({
                        "run":missing_anchor,"chat":ids.group,"bot":ids.bot,
                        "command":missing_anchor,"message":missing_message,
                    }),
                )
                .acting(ids.owner),
            ],
        ))
        .await
        .unwrap();
    let missing_thread: Option<String> =
        sqlx::query_scalar("SELECT thread_id FROM runs WHERE run_id = ?")
            .bind(missing_anchor.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(missing_thread, None);
    assert_eq!(
        thread_status(&pool, ids.root).await,
        "waiting",
        "missing anchor is not in the thread"
    );
    pool.close().await;
}

#[tokio::test]
async fn sqlite_subagent_answer_and_finished_fields_survive_a_cold_reopen() {
    let (directory, record, projected) = sqlite_store().await;
    let (setup, ids) = group_setup();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:subagent-roundtrip-setup".to_owned(),
            setup,
        ))
        .await
        .unwrap();

    let child = Id::new();
    let subagent = Id::new();
    let answer = "child result".to_owned();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:subagent-roundtrip".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(ids.bot),
                    json!({
                        "run":child,"chat":ids.group,"bot":ids.bot,"command":child,
                        "message":ids.root,"origin":"subagent","subagent":subagent,
                        "subagent_title":"Research","subagent_parent":ids.run,
                        "input":"delegated input",
                    }),
                )
                .acting(ids.owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(ids.bot),
                    json!({
                        "run":child,"chat":ids.group,"bot":ids.bot,"command":child,
                        "message":ids.root,"subagent":subagent,
                    }),
                )
                .acting(ids.owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(ids.bot),
                    json!({"run":child,"status":"succeeded","usage":null,"reply":null}),
                )
                .acting(ids.owner),
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(ids.bot),
                    json!({
                        "run":child,"step":1,"content":answer,"calls":[],"usage":null,
                    }),
                )
                .acting(ids.owner),
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(ids.bot),
                    json!({
                        "run":ids.run,"step":1,"content":"received","calls":[],
                        "consumed_deliveries":[child],"usage":null,
                    }),
                )
                .acting(ids.owner),
                EventDraft::new(
                    EventKind::SubagentAnswered,
                    Author::Bot(ids.bot),
                    json!({"run":ids.run,"step":1,"call":"call-subagent","answer":answer}),
                )
                .acting(ids.owner),
            ],
        ))
        .await
        .unwrap();

    let entry_key = neha_record::projection::ActiveRunEntryRow::answer_key(1, "call-subagent");
    let entity_pool = pool(&directory).await;
    let data_json: String = sqlx::query_scalar(
        "SELECT data_json FROM active_run_entries \
         WHERE run_id = ? AND entry_kind = ? AND entry_key = ?",
    )
    .bind(ids.run.to_string())
    .bind(neha_record::projection::ActiveRunEntryRow::KIND_ANSWER)
    .bind(&entry_key)
    .fetch_one(&entity_pool)
    .await
    .unwrap();
    let answer_row: RunAnswerDto = serde_json::from_str(&data_json).unwrap();
    assert_eq!(answer_row.run, ids.run);
    assert_eq!(answer_row.step, 1);
    assert_eq!(answer_row.call, "call-subagent");
    assert_eq!(
        serde_json::to_value(answer_row.kind).unwrap(),
        json!("subagent")
    );
    assert_eq!(answer_row.value, json!(answer));
    entity_pool.close().await;
    drop(projected);
    drop(record);

    let record = Arc::new(
        Store::open_fast_for_test(sqlite_db_path(&directory))
            .await
            .unwrap(),
    );
    let reloaded = record.open_projected().await.unwrap();
    {
        let shared = reloaded.shared_state();
        let state = shared.read().unwrap();
        assert_eq!(
            state
                .subagent_answer(&(ids.run, 1, "call-subagent".to_owned()))
                .map(String::as_str),
            Some(answer.as_str())
        );
        assert!(
            !state.runs.contains_key(&child),
            "terminal child Runs stay evicted from Hot state on cold open"
        );
    }
    let child_run = reloaded.reader().run_by_id(child).await.unwrap().unwrap();
    assert_eq!(child_run.status, RunStatus::Succeeded);
    assert_eq!(child_run.subagent, Some(subagent));
    assert_eq!(child_run.subagent_title.as_deref(), Some("Research"));
    assert_eq!(child_run.subagent_parent, Some(ids.run));
    assert_eq!(child_run.input.as_deref(), Some("delegated input"));
    assert_eq!(child_run.result.as_deref(), Some(answer.as_str()));
    assert!(child_run.delivered);

    let reloaded_pool = pool(&directory).await;
    let row: SubagentRunFields = sqlx::query_as(
        "SELECT subagent, subagent_title, subagent_parent, input, result, delivered \
             FROM runs WHERE run_id = ?",
    )
    .bind(child.to_string())
    .fetch_one(&reloaded_pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            Some(subagent.to_string()),
            Some("Research".to_owned()),
            Some(ids.run.to_string()),
            Some("delegated input".to_owned()),
            Some(answer.clone()),
            1,
        )
    );
    reloaded_pool.close().await;
}

fn warmup_cost_usage_row(owner: Id, bot: Id) -> UsageRecordRow {
    UsageRecordRow {
        id: Id::new(),
        idempotency_key: format!("projection:late-cost:{}", Id::new()),
        created_at: 1_700_000_000_000_000,
        month_key: "2023-11".to_owned(),
        day_key: "2023-11-14".to_owned(),
        acting_user_id: owner,
        bot_id: Some(bot),
        bot_name: Some("Warmup".to_owned()),
        run_id: None,
        call_kind: UsageCallKind::Chat,
        provider_scope: ProviderScope::Space,
        provider_id: Id::new(),
        provider_name: "Provider".to_owned(),
        model_name: "model".to_owned(),
        usage: Usage::default(),
        cost_micro_usd: 1,
        cache_savings_micro_usd: 0,
        pricing_status: PricingStatus::Priced,
        deployment_synced: true,
    }
}

fn late_warmup_drafts(private: &PrivateIds, group: &GroupIds) -> Vec<EventDraft> {
    let warmup_entry = Id::new();
    let warmup_request = Id::new();
    let warmup_local_computer = Id::new();
    let warmup_board = Id::new();
    let warmup_provider = Id::new();
    let warmup_model = Id::new();
    let warmup_rule = Id::new();
    let warmup_skill = Id::new();
    let warmup_mcp = Id::new();
    let warmup_plugin = Id::new();
    let warmup_origin_computer = Id::new();
    let warmup_local_bot = Id::new();
    let warmup_local_chat = Id::new();
    let warmup_local_msg = Id::new();
    let warmup_local_run = Id::new();
    let warmup_local_approval = Id::new();
    let warmup_local_action = Id::new();
    let warmup_steer_msg = Id::new();
    let removed_memory = Id::new();
    let note = |memory: Id, text: &str| {
        EventDraft::new(
            EventKind::MemoryAdded,
            Author::Bot(group.bot),
            json!({
                "memory": memory, "bot": group.bot, "kind": "note", "scope": "owner",
                "author": group.bot, "author_bot": true, "acting": group.owner,
                "source": group.run, "source_kind": "run", "text": text,
            }),
        )
        .acting(group.owner)
    };
    vec![
        EventDraft::new(
            EventKind::ApprovalExceptionAdded,
            Author::User(group.owner),
            json!({
                "user": group.owner,
                "id": "warmup-exception",
                "effect": "ask",
                "text": "warmup exception",
                "enabled": true,
                "created_at": 1_700_000_000_000_000i64,
            }),
        ),
        EventDraft::new(
            EventKind::LabsFlagSet,
            Author::User(private.owner),
            json!({
                "scope": "space",
                "key": "warmup_space_lab",
                "enabled": true,
            }),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(group.bot),
            json!({"message":Id::new(),"chat":group.group,"text":"bot"}),
        )
        .acting(group.owner),
        EventDraft::new(
            EventKind::AutomationFired,
            Author::Bot(group.bot),
            json!({
                "work":group.work,
                "scheduled_at":Timestamp::from_microseconds(1_700_000_000_000_000).unwrap(),
                "outcome":{"kind":"started","run":group.run},
            }),
        )
        .acting(group.owner),
        note(Id::new(), "warmup memory"),
        note(removed_memory, "removed warmup memory"),
        EventDraft::new(
            EventKind::MemoryRemoved,
            Author::User(group.owner),
            json!({"memory": removed_memory}),
        ),
        EventDraft::new(
            EventKind::VaultSaved,
            Author::User(group.owner),
            json!({
                "entry": warmup_entry,
                "owner": group.owner,
                "kind": "secret",
                "name": "warmup-key",
                "label": "Warmup",
                "hint": "Warmup hint",
                "bots": "all",
                "request": null,
                "replaced": null,
            }),
        )
        .acting(group.owner),
        EventDraft::new(
            EventKind::VaultUsed,
            Author::Bot(group.bot),
            json!({
                "entry": warmup_entry,
                "bot": group.bot,
                "computer": group.computer,
            }),
        )
        .acting(group.owner),
        EventDraft::new(
            EventKind::VaultRequested,
            Author::Bot(group.bot),
            json!({
                "request": warmup_request,
                "run": group.run,
                "chat": group.group,
                "bot": group.bot,
                "acting": group.owner,
                "index": 0,
                "step": 1,
                "call": "warmup-vault",
                "kind": "secret",
                "name": "warmup-req",
                "label": "Warmup Request",
                "purpose": "test",
                "replace": null,
            }),
        )
        .acting(group.owner),
        EventDraft::new(
            EventKind::VaultDeclined,
            Author::User(group.owner),
            json!({"request": warmup_request, "run": group.run, "user": group.owner}),
        )
        .acting(group.owner),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(group.owner),
            json!({
                "computer": warmup_local_computer,
                "owner": group.owner,
                "kind": "local",
                "workspace": "/tmp/local",
            }),
        ),
        EventDraft::new(
            EventKind::ComputerGrantAdded,
            Author::User(group.owner),
            json!({"computer": warmup_local_computer, "bot": group.bot}),
        ),
        EventDraft::new(
            EventKind::BoardCreated,
            Author::User(group.owner),
            json!({
                "board": warmup_board,
                "owner": group.owner,
                "name": "Warmup Board",
                "claimants": [group.bot],
                "tags": ["warmup"],
                "standalone": true,
            }),
        ),
        EventDraft::new(
            EventKind::ProviderAdded,
            Author::User(private.owner),
            json!({
                "provider": warmup_provider,
                "protocol": "chat_completions",
                "base_url": "http://127.0.0.1:9000/v1",
                "models": [{
                    "id": warmup_model,
                    "name": "warmup-model",
                    "context_limit": 32_000,
                    "max_output": 4_096,
                    "reads_images": false,
                    "thinks": false,
                    "thinking_levels": [],
                }],
                "default_model": warmup_model,
            }),
        ),
        EventDraft::new(
            EventKind::RuleAdded,
            Author::User(private.owner),
            json!({
                "rule": warmup_rule,
                "bot": private.bot,
                "user": private.owner,
                "effect": "allow",
                "tool": "search",
            }),
        )
        .acting(private.owner),
        EventDraft::new(
            EventKind::SkillAdded,
            Author::User(private.owner),
            json!({
                "skill": warmup_skill,
                "library": "space",
                "name": "warmup-skill",
                "description": "Warmup skill",
                "body": "body",
                "scripts": [{"name": "run.sh", "sha256": "b".repeat(64)}],
            }),
        ),
        EventDraft::new(
            EventKind::McpServerAdded,
            Author::User(private.owner),
            json!({
                "server": warmup_mcp,
                "name": "warmup-mcp",
                "url": "https://example.com/mcp",
                "scope": "space",
                "by": private.owner,
            }),
        ),
        EventDraft::new(
            EventKind::PluginInstalled,
            Author::User(private.owner),
            json!({
                "plugin": warmup_plugin,
                "name": "warmup-plugin",
                "version": "1.0.0",
                "digest": "a".repeat(64),
                "source": "https://example.com/warmup-plugin",
                "servers": [],
                "skills": [],
            }),
        ),
        EventDraft::new(
            EventKind::UserInFlightMode,
            Author::User(group.owner),
            json!({"user": group.owner, "in_flight_mode": "queue"}),
        ),
        EventDraft::new(
            EventKind::NotificationMuted,
            Author::User(group.owner),
            json!({"user": group.owner, "scope": {"kind": "space"}, "muted": true}),
        ),
        EventDraft::new(
            EventKind::ScreenControl,
            Author::User(group.owner),
            json!({
                "session": "warmup-session",
                "bot": group.bot,
                "controller": group.owner,
                "action": "claimed",
            }),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(group.owner),
            json!({
                "computer": warmup_origin_computer,
                "owner": group.owner,
                "kind": "hosted",
                "workspace": "/tmp/warmup-origin",
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(group.owner),
            json!({
                "bot": warmup_local_bot,
                "owner": group.owner,
                "name": "LocalWarmup",
                "computer": warmup_origin_computer,
                "chat": warmup_local_chat,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(group.owner),
            json!({"chat": warmup_local_chat, "owner": group.owner, "bot": warmup_local_bot}),
        ),
        EventDraft::new(
            EventKind::BotMoved,
            Author::User(group.owner),
            json!({
                "bot": warmup_local_bot,
                "from": warmup_origin_computer,
                "to": warmup_local_computer,
            }),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(group.owner),
            json!({"message": warmup_local_msg, "chat": warmup_local_chat, "text": "run local"}),
        ),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(warmup_local_bot),
            json!({
                "run": warmup_local_run,
                "chat": warmup_local_chat,
                "bot": warmup_local_bot,
                "command": Id::new(),
                "message": warmup_local_msg,
            }),
        )
        .acting(group.owner),
        EventDraft::new(
            EventKind::ApprovalRequested,
            Author::Bot(warmup_local_bot),
            json!({
                "approval": warmup_local_approval,
                "run": warmup_local_run,
                "bot": warmup_local_bot,
                "computer": warmup_local_computer,
                "chat": warmup_local_chat,
                "acting": group.owner,
                "action": warmup_local_action,
                "index": 0,
                "step": 1,
                "call": "warmup-local-call",
                "tool": "shell",
                "arguments": {"command": "true"},
                "summary": "shell: true",
                "reason": "first_use_local",
                "lasting_scope": {"local_computer": {"computer": warmup_local_computer}},
                "lasting_scope_display": {"local_computer": {"computer": warmup_local_computer}},
                "cautions": [],
                "handoff": true,
            }),
        )
        .acting(group.owner),
        EventDraft::new(
            EventKind::ApprovalDecided,
            Author::User(group.owner),
            json!({
                "approval": warmup_local_approval,
                "run": warmup_local_run,
                "allow": true,
                "lasting": true,
                "user": group.owner,
            }),
        )
        .acting(group.owner),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(warmup_local_bot),
            json!({
                "run": warmup_local_run,
                "step": 1,
                "action": warmup_local_action,
                "tool": "run_skill_script",
                "arguments": {"skill": warmup_skill, "script": "run.sh"},
                "skill": warmup_skill,
                "script": "run.sh",
            }),
        )
        .acting(group.owner),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(group.owner),
            json!({"message": warmup_steer_msg, "chat": warmup_local_chat, "text": "steer"}),
        ),
        EventDraft::new(
            EventKind::RunSteered,
            Author::User(group.owner),
            json!({"run": warmup_local_run, "message": warmup_steer_msg}),
        ),
        EventDraft::new(
            EventKind::PagePublicLinkEnabled,
            Author::User(private.owner),
            json!({"page": private.page, "token_hash": "a".repeat(64)}),
        ),
        EventDraft::new(
            EventKind::BotTemplateLinkPublished,
            Author::User(private.owner),
            json!({"bot": private.bot, "token_hash": "c".repeat(64)}),
        ),
    ]
}

#[tokio::test]
async fn sqlite_late_before_commit_failure_rolls_back_all_tables_fts_entities_and_wakeup() {
    let (directory, record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let (private_setup, private) = private_corpus();
    let (mut group_setup, group) = group_setup();
    for draft in &mut group_setup {
        if draft.kind == EventKind::UserJoined {
            draft.data["is_admin"] = json!(false);
        }
    }
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:late-private-setup".to_owned(),
            private_setup,
        ))
        .await
        .unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:late-group-setup".to_owned(),
            group_setup,
        ))
        .await
        .unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:late-warmup".to_owned(),
            late_warmup_drafts(&private, &group),
        ))
        .await
        .unwrap();
    projected
        .usage()
        .record_usage(warmup_cost_usage_row(group.owner, group.bot))
        .await
        .unwrap();
    for table in PROJECTION_TABLES {
        assert!(count(&pool, table).await > 0, "{table} must be populated");
    }
    let mut tables = PROJECTION_TABLES.to_vec();
    tables.extend(["messages_fts", "space_users", "events", "commands"]);
    let mut before = Vec::new();
    for table in &tables {
        before.push((*table, count(&pool, table).await));
    }
    let fts_before: Vec<(String, i64)> =
        sqlx::query_as("SELECT message_id, rowid FROM messages_fts ORDER BY message_id")
            .fetch_all(&pool)
            .await
            .unwrap();
    let before_state = projected.shared_state().read().unwrap().clone();
    let before_wakeup = projected.wakeup();
    let before_seq = record.last_seq().await.unwrap();
    let failing = AppendRequest::new(
        Id::new(),
        "projection:late-rollback".to_owned(),
        late_projection_batch(&private, &group),
    );
    record.refuse_next_append_before_commit_for_test("projection:late-rollback");
    assert!(projected.append(failing.clone()).await.is_err());
    assert_eq!(record.last_seq().await.unwrap(), before_seq);
    assert_eq!(projected.wakeup(), before_wakeup);
    assert_eq!(&*projected.shared_state().read().unwrap(), &before_state);
    for (table, expected) in before {
        assert_eq!(count(&pool, table).await, expected, "{table} changed");
    }
    let fts_after: Vec<(String, i64)> =
        sqlx::query_as("SELECT message_id, rowid FROM messages_fts ORDER BY message_id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(fts_after, fts_before, "FTS rowids changed across rollback");
    projected.append(failing).await.unwrap();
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
        automation_json: None,
        bot_id: None,
        files_json: None,
        source_channel: None,
    }
}

fn task_row(id: Id, group: Id) -> TaskRow {
    TaskRow {
        task_id: id.to_string(),
        group_id: group.to_string(),
        root_message_id: Id::new().to_string(),
        thread_id: Id::new().to_string(),
        owner_id: Id::new().to_string(),
        assignee_id: None,
        state: "ready".to_owned(),
        active_run_id: None,
        claimed_by_id: None,
        created: 1,
        changed_seq: 1,
        tags_json: "[]".to_owned(),
        needs_json: "[]".to_owned(),
        title: None,
        external_taint: None,
        origin_message_id: None,
        state_reason: None,
        state_history_json: None,
        archived_at: None,
        state_changed_at: None,
    }
}

fn run_row(id: Id, chat: Id, thread: Id, status: &str, seq: i64) -> RunRow {
    run_row_with_origin(id, chat, thread, status, seq, "user")
}

fn run_row_with_origin(
    id: Id,
    chat: Id,
    thread: Id,
    status: &str,
    seq: i64,
    origin: &str,
) -> RunRow {
    RunRow {
        run_id: id.to_string(),
        chat_id: chat.to_string(),
        thread_id: Some(thread.to_string()),
        bot_id: Id::new().to_string(),
        acting_id: Id::new().to_string(),
        command_id: Id::new().to_string(),
        message_id: thread.to_string(),
        origin: origin.to_owned(),
        quiet: 0,
        automation_id: None,
        automation_scheduled_at: None,
        automation_command: None,
        automation_interval: None,
        automation_generation: None,
        automation_manual: 0,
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
        usage_web_search_requests: 0,
        steps_json: "[]".to_owned(),
        plan_json: "[]".to_owned(),
        waiting_json: None,
        subagent: None,
        subagent_title: None,
        subagent_parent: None,
        input: None,
        result: None,
        delivered: 0,
        taint_code: None,
        finished_at: None,
        origin_automation_id: None,
        queued_at: None,
        locale: None,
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
        archived_at: None,
        plan_json: None,
        plan_updated_at: None,
        plan_updated_by: None,
    }
}

#[tokio::test]
async fn sqlite_new_event_fact_columns_survive_later_task_and_run_upserts() {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let mut connection = pool.acquire().await.unwrap();
    neha_record_sql::schema::migrate(&mut connection)
        .await
        .unwrap();
    let mut transaction = connection.begin().await.unwrap();

    let task = Id::new();
    let group = Id::new();
    let origin = Id::new();
    let mut created = task_row(task, group);
    created.external_taint = Some(1);
    created.origin_message_id = Some(origin.to_string());
    neha_record_sql::projection::writer::write_projections(
        &mut neha_sql::db::DbExec::Sqlite(&mut transaction),
        &[ProjectionMutation::TaskUpsert(Box::new(created))],
    )
    .await
    .unwrap();
    let mut updated = task_row(task, group);
    updated.state = "completed".to_owned();
    neha_record_sql::projection::writer::write_projections(
        &mut neha_sql::db::DbExec::Sqlite(&mut transaction),
        &[ProjectionMutation::TaskUpsert(Box::new(updated))],
    )
    .await
    .unwrap();
    let row =
        sqlx::query("SELECT state, external_taint, origin_message_id FROM tasks WHERE task_id = ?")
            .bind(task.to_string())
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
    assert_eq!(row.get::<String, _>("state"), "completed");
    assert_eq!(row.get::<Option<i64>, _>("external_taint"), Some(1));
    assert_eq!(
        row.get::<Option<String>, _>("origin_message_id"),
        Some(origin.to_string())
    );

    let run = Id::new();
    let chat = Id::new();
    let thread = Id::new();
    let automation = Id::new();
    let mut queued = run_row(run, chat, thread, "queued", 1);
    queued.origin_automation_id = Some(automation.to_string());
    queued.queued_at = Some(4_242);
    queued.locale = Some("zh-CN".to_owned());
    neha_record_sql::projection::writer::write_projections(
        &mut neha_sql::db::DbExec::Sqlite(&mut transaction),
        &[ProjectionMutation::RunUpsert(Box::new(queued))],
    )
    .await
    .unwrap();
    let started = run_row(run, chat, thread, "running", 2);
    neha_record_sql::projection::writer::write_projections(
        &mut neha_sql::db::DbExec::Sqlite(&mut transaction),
        &[ProjectionMutation::RunUpsert(Box::new(started))],
    )
    .await
    .unwrap();
    let row = sqlx::query(
        "SELECT status, origin_automation_id, queued_at, locale FROM runs WHERE run_id = ?",
    )
    .bind(run.to_string())
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    assert_eq!(row.get::<String, _>("status"), "running");
    assert_eq!(
        row.get::<Option<String>, _>("origin_automation_id"),
        Some(automation.to_string())
    );
    assert_eq!(row.get::<Option<i64>, _>("queued_at"), Some(4_242));
    assert_eq!(
        row.get::<Option<String>, _>("locale"),
        Some("zh-CN".to_owned())
    );

    transaction.commit().await.unwrap();
    drop(connection);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_fts_rowid_mirrors_updates_and_deletes_and_thread_status_is_derived() {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let mut connection = pool.acquire().await.unwrap();
    neha_record_sql::schema::migrate(&mut connection)
        .await
        .unwrap();
    let mut transaction = connection.begin().await.unwrap();
    let chat = Id::new();
    let message = Id::new();
    neha_record_sql::projection::writer::write_projections(
        &mut neha_sql::db::DbExec::Sqlite(&mut transaction),
        &[ProjectionMutation::MessageUpsert(Box::new(message_row(
            message, chat, "Grüße",
        )))],
    )
    .await
    .unwrap();
    let before: (i64, i64) = sqlx::query_as(
        "SELECT m.rowid, f.rowid FROM messages m JOIN messages_fts f ON f.rowid = m.rowid \
         WHERE m.message_id = ?",
    )
    .bind(message.to_string())
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    neha_record_sql::projection::writer::write_projections(
        &mut neha_sql::db::DbExec::Sqlite(&mut transaction),
        &[ProjectionMutation::MessageUpsert(Box::new(message_row(
            message, chat, "ΣΥΣ",
        )))],
    )
    .await
    .unwrap();
    let after: (i64, String) = sqlx::query_as(
        "SELECT m.rowid, f.text_folded FROM messages m JOIN messages_fts f ON f.rowid = m.rowid \
         WHERE m.message_id = ?",
    )
    .bind(message.to_string())
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    assert_eq!(before.0, after.0);
    assert_eq!(after.1, "συσ");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM messages_fts")
            .fetch_one(&mut *transaction)
            .await
            .unwrap(),
        1
    );
    neha_record_sql::projection::writer::write_projections(
        &mut neha_sql::db::DbExec::Sqlite(&mut transaction),
        &[ProjectionMutation::MessageDelete(message)],
    )
    .await
    .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM messages")
            .fetch_one(&mut *transaction)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM messages_fts")
            .fetch_one(&mut *transaction)
            .await
            .unwrap(),
        0
    );

    let group = Id::new();
    let thread = Id::new();
    neha_record_sql::projection::writer::write_projections(
        &mut neha_sql::db::DbExec::Sqlite(&mut transaction),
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
        sqlx::query("DELETE FROM runs")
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
        neha_record_sql::projection::writer::write_projections(
            &mut neha_sql::db::DbExec::Sqlite(&mut transaction),
            &mutations,
        )
        .await
        .unwrap();
        let actual: String =
            sqlx::query_scalar("SELECT last_run_status FROM threads WHERE thread_id = ?")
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

#[tokio::test]
async fn sqlite_file_projection_log_matches_batched_and_split_add_delete() {
    let owner = Id::new();
    let file = Id::new();
    let (chat_a, chat_b) = (Id::new(), Id::new());
    let (bot_a, bot_b) = (Id::new(), Id::new());
    let (computer_a, computer_b) = (Id::new(), Id::new());
    let setup = || {
        vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name":"Owner","is_admin":true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({"computer":computer_a,"owner":owner,"kind":"hosted","workspace":"/tmp/a"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot":bot_a,"owner":owner,"name":"A","computer":computer_a,"chat":chat_a}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat":chat_a,"owner":owner,"bot":bot_a}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({"computer":computer_b,"owner":owner,"kind":"hosted","workspace":"/tmp/b"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot":bot_b,"owner":owner,"name":"B","computer":computer_b,"chat":chat_b}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat":chat_b,"owner":owner,"bot":bot_b}),
            ),
            EventDraft::new(
                EventKind::FileAdded,
                Author::User(owner),
                json!({"file":file,"chat":chat_a,"name":"A.csv","media_type":"text/csv","size":1,"sha256":"a".repeat(64)}),
            ),
        ]
    };
    let file_b = || {
        EventDraft::new(
            EventKind::FileAdded,
            Author::User(owner),
            json!({"file":file,"chat":chat_b,"name":"B.csv","media_type":"text/csv","size":1,"sha256":"b".repeat(64)}),
        )
    };
    let delete_b = || {
        EventDraft::new(
            EventKind::BotDeleted,
            Author::User(owner),
            json!({"bot":bot_b,"deleted_by":owner,"groups":[]}),
        )
    };

    let (batch_dir, _, batch) = sqlite_store().await;
    let (split_dir, _, split) = sqlite_store().await;
    for projected in [&batch, &split] {
        projected
            .append(AppendRequest::new(
                Id::new(),
                "projection:file-log-setup".to_owned(),
                setup(),
            ))
            .await
            .unwrap();
    }
    let batch_pool = pool(&batch_dir).await;
    let split_pool = pool(&split_dir).await;
    assert_eq!(count(&batch_pool, "files").await, 1);
    assert_eq!(count(&split_pool, "files").await, 1);
    assert_eq!(count(&batch_pool, "file_scopes").await, 1);
    assert_eq!(count(&split_pool, "file_scopes").await, 1);

    batch
        .append(AppendRequest::new(
            Id::new(),
            "projection:file-log-batch".to_owned(),
            vec![file_b(), delete_b()],
        ))
        .await
        .unwrap();
    split
        .append(AppendRequest::new(
            Id::new(),
            "projection:file-log-split-add".to_owned(),
            vec![file_b()],
        ))
        .await
        .unwrap();
    split
        .append(AppendRequest::new(
            Id::new(),
            "projection:file-log-split-delete".to_owned(),
            vec![delete_b()],
        ))
        .await
        .unwrap();

    assert_eq!(count(&batch_pool, "files").await, 0);
    assert_eq!(count(&split_pool, "files").await, 0);
    // Deleting Chat B removes only B's row from the keyed projection; File
    // F still belongs to Chat A even though the single-row download table lost
    // its only row when the second write displaced the first.
    for pool in [&batch_pool, &split_pool] {
        let scopes: Vec<(String, String)> =
            sqlx::query_as("SELECT chat_id, file_id FROM file_scopes")
                .fetch_all(pool)
                .await
                .unwrap();
        assert_eq!(scopes, vec![(chat_a.to_string(), file.to_string())]);
    }
    for projected in [&batch, &split] {
        assert!(
            projected
                .reader()
                .files_in_scope(chat_a, vec![file])
                .await
                .unwrap()
                .contains_key(&file)
        );
        assert!(
            !projected
                .reader()
                .files_in_scope(chat_b, vec![file])
                .await
                .unwrap()
                .contains_key(&file)
        );
    }
}

#[tokio::test]
async fn sqlite_file_scopes_follow_recreated_and_moved_files() {
    let owner = Id::new();
    let file = Id::new();
    let (chat_a, chat_b) = (Id::new(), Id::new());
    let (bot_a, bot_b) = (Id::new(), Id::new());
    let (computer_a, computer_b) = (Id::new(), Id::new());
    let setup = || {
        vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name":"Owner","is_admin":true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({"computer":computer_a,"owner":owner,"kind":"hosted","workspace":"/tmp/a"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot":bot_a,"owner":owner,"name":"A","computer":computer_a,"chat":chat_a}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat":chat_a,"owner":owner,"bot":bot_a}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({"computer":computer_b,"owner":owner,"kind":"hosted","workspace":"/tmp/b"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot":bot_b,"owner":owner,"name":"B","computer":computer_b,"chat":chat_b}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat":chat_b,"owner":owner,"bot":bot_b}),
            ),
            EventDraft::new(
                EventKind::FileAdded,
                Author::User(owner),
                json!({"file":file,"chat":chat_a,"name":"A.csv","media_type":"text/csv","size":1,"sha256":"a".repeat(64)}),
            ),
        ]
    };
    let file_b = || {
        EventDraft::new(
            EventKind::FileAdded,
            Author::User(owner),
            json!({"file":file,"chat":chat_b,"name":"B.csv","media_type":"text/csv","size":1,"sha256":"b".repeat(64)}),
        )
    };
    let delete_a = || {
        EventDraft::new(
            EventKind::BotDeleted,
            Author::User(owner),
            json!({"bot":bot_a,"deleted_by":owner,"groups":[]}),
        )
    };
    let recreate_a = || {
        vec![
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot":bot_a,"owner":owner,"name":"A","computer":computer_a,"chat":chat_a}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat":chat_a,"owner":owner,"bot":bot_a}),
            ),
            EventDraft::new(
                EventKind::FileAdded,
                Author::User(owner),
                json!({"file":file,"chat":chat_a,"name":"A2.csv","media_type":"text/csv","size":2,"sha256":"c".repeat(64)}),
            ),
        ]
    };

    let (batch_dir, _, batch) = sqlite_store().await;
    let (split_dir, _, split) = sqlite_store().await;
    for projected in [&batch, &split] {
        projected
            .append(AppendRequest::new(
                Id::new(),
                "projection:file-scope-setup".to_owned(),
                setup(),
            ))
            .await
            .unwrap();
    }
    batch
        .append(AppendRequest::new(
            Id::new(),
            "projection:file-scope-move".to_owned(),
            vec![file_b(), delete_a()],
        ))
        .await
        .unwrap();
    batch
        .append(AppendRequest::new(
            Id::new(),
            "projection:file-scope-recreate".to_owned(),
            recreate_a(),
        ))
        .await
        .unwrap();
    for (index, draft) in [file_b(), delete_a()].into_iter().enumerate() {
        split
            .append(AppendRequest::new(
                Id::new(),
                format!("projection:file-scope-split-{index}"),
                vec![draft],
            ))
            .await
            .unwrap();
    }
    for (index, draft) in recreate_a().into_iter().enumerate() {
        split
            .append(AppendRequest::new(
                Id::new(),
                format!("projection:file-scope-recreate-split-{index}"),
                vec![draft],
            ))
            .await
            .unwrap();
    }

    let batch_pool = pool(&batch_dir).await;
    let split_pool = pool(&split_dir).await;
    async fn rows(pool: &sqlx::SqlitePool) -> Vec<(String, String, String)> {
        sqlx::query_as::<_, (String, String, String)>(
            "SELECT chat_id, file_id, name FROM file_scopes ORDER BY chat_id",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    }
    let expected = vec![
        (chat_a.to_string(), file.to_string(), "A2.csv".to_owned()),
        (chat_b.to_string(), file.to_string(), "B.csv".to_owned()),
    ];
    assert_eq!(rows(&batch_pool).await, expected);
    assert_eq!(rows(&split_pool).await, expected);
    // The single-row download projection keeps the last File ID write, which
    // is Chat A's recreated File.
    for pool in [&batch_pool, &split_pool] {
        let download: (String, String) =
            sqlx::query_as("SELECT chat_id, name FROM files WHERE file_id = ?")
                .bind(file.to_string())
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(download, (chat_a.to_string(), "A2.csv".to_owned()));
    }
}

#[tokio::test]
async fn sqlite_repeated_scope_cleanup_does_not_erase_a_later_file_write() {
    let owner = Id::new();
    let file = Id::new();
    let (chat_a, chat_b) = (Id::new(), Id::new());
    let (bot_a, bot_b) = (Id::new(), Id::new());
    let (computer_a, computer_b) = (Id::new(), Id::new());
    let setup = || {
        vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name":"Owner","is_admin":true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({"computer":computer_a,"owner":owner,"kind":"hosted","workspace":"/tmp/a"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot":bot_a,"owner":owner,"name":"A","computer":computer_a,"chat":chat_a}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat":chat_a,"owner":owner,"bot":bot_a}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({"computer":computer_b,"owner":owner,"kind":"hosted","workspace":"/tmp/b"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot":bot_b,"owner":owner,"name":"B","computer":computer_b,"chat":chat_b}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat":chat_b,"owner":owner,"bot":bot_b}),
            ),
            EventDraft::new(
                EventKind::FileAdded,
                Author::User(owner),
                json!({"file":file,"chat":chat_a,"name":"A.csv","media_type":"text/csv","size":1,"sha256":"a".repeat(64)}),
            ),
        ]
    };
    let delete_a = || {
        EventDraft::new(
            EventKind::BotDeleted,
            Author::User(owner),
            json!({"bot":bot_a,"deleted_by":owner,"groups":[]}),
        )
    };
    let events = || {
        vec![
            delete_a(),
            EventDraft::new(
                EventKind::FileAdded,
                Author::User(owner),
                json!({"file":file,"chat":chat_b,"name":"B.csv","media_type":"text/csv","size":1,"sha256":"b".repeat(64)}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot":bot_a,"owner":owner,"name":"A","computer":computer_a,"chat":chat_a}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat":chat_a,"owner":owner,"bot":bot_a}),
            ),
            delete_a(),
        ]
    };

    let (batch_dir, _, batch) = sqlite_store().await;
    let (split_dir, _, split) = sqlite_store().await;
    for projected in [&batch, &split] {
        projected
            .append(AppendRequest::new(
                Id::new(),
                "projection:repeat-cleanup-setup".to_owned(),
                setup(),
            ))
            .await
            .unwrap();
    }
    batch
        .append(AppendRequest::new(
            Id::new(),
            "projection:repeat-cleanup-batch".to_owned(),
            events(),
        ))
        .await
        .unwrap();
    for (index, event) in events().into_iter().enumerate() {
        split
            .append(AppendRequest::new(
                Id::new(),
                format!("projection:repeat-cleanup-split-{index}"),
                vec![event],
            ))
            .await
            .unwrap();
    }

    for (directory, projected) in [(&batch_dir, &batch), (&split_dir, &split)] {
        let pool = pool(directory).await;
        assert_eq!(count(&pool, "files").await, 1);
        let row = sqlx::query("SELECT chat_id, name FROM files WHERE file_id = ?")
            .bind(file.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(row.get::<String, _>("chat_id"), chat_b.to_string());
        assert_eq!(row.get::<String, _>("name"), "B.csv");
        assert!(
            !projected
                .reader()
                .files_in_scope(chat_a, vec![file])
                .await
                .unwrap()
                .contains_key(&file)
        );
        assert!(
            projected
                .reader()
                .files_in_scope(chat_b, vec![file])
                .await
                .unwrap()
                .contains_key(&file)
        );
    }
}

/// The append-only cursor writer and its bounded reader agree across backends.
#[tokio::test]
async fn bot_deleted_removes_group_compactions_from_compactions() {
    let dir = tempfile::tempdir().unwrap();
    let record = Arc::new(
        Store::open_fast_for_test(sqlite_db_path(&dir))
            .await
            .unwrap(),
    );
    let projected = record.open_projected().await.unwrap();

    let owner = Id::new();
    let computer_a = Id::new();
    let computer_b = Id::new();
    let bot_a = Id::new();
    let chat_a = Id::new();
    let bot_b = Id::new();
    let chat_b = Id::new();
    let group = Id::new();
    let root = Id::new();
    let reply = Id::new();

    let setup = projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:bot-deleted-group-compaction-setup".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name":"Owner","is_admin":true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer":computer_a,"owner":owner,"kind":"hosted","workspace":"/w"}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer":computer_b,"owner":owner,"kind":"hosted","workspace":"/w2"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot":bot_a,"owner":owner,"name":"Alpha","computer":computer_a,"chat":chat_a}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot":bot_b,"owner":owner,"name":"Beta","computer":computer_b,"chat":chat_b}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group":group,"owner":owner,"name":"Team"}),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(owner),
                    json!({"group":group,"principal":{"kind":"bot","id":bot_a},"role":"post"}),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(owner),
                    json!({"group":group,"principal":{"kind":"bot","id":bot_b},"role":"post"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":root,"chat":group,"text":"root"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":reply,"chat":group,"text":"reply","reply_to":root}),
                ),
            ],
        ))
        .await
        .unwrap();
    let reply_seq = setup.events.last().unwrap().seq;
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:bot-deleted-group-compaction-compact".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::ChatCompacted,
                    Author::Bot(bot_a),
                    json!({
                        "chat": group,
                        "thread": root,
                        "bot": bot_a,
                        "up_to_seq": reply_seq,
                        "summary": "Alpha summary",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ChatCompacted,
                    Author::Bot(bot_b),
                    json!({
                        "chat": group,
                        "thread": root,
                        "bot": bot_b,
                        "up_to_seq": reply_seq,
                        "summary": "Beta summary",
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    assert!(
        record
            .reader()
            .compaction(group, Some(root), bot_a)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        record
            .reader()
            .compaction(group, Some(root), bot_b)
            .await
            .unwrap()
            .is_some()
    );

    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:bot-deleted-group-compaction-delete".to_owned(),
            vec![EventDraft::new(
                EventKind::BotDeleted,
                Author::User(owner),
                json!({"bot": bot_a, "deleted_by": owner, "groups": [group]}),
            )],
        ))
        .await
        .unwrap();

    assert!(
        record
            .reader()
            .compaction(group, Some(root), bot_a)
            .await
            .unwrap()
            .is_none(),
        "BotDeleted must delete the deleted Bot's Group compactions from compactions"
    );
    assert_eq!(
        record
            .reader()
            .compaction(group, Some(root), bot_b)
            .await
            .unwrap()
            .expect("Beta's compaction must stay")
            .summary,
        "Beta summary"
    );
}

#[tokio::test]
async fn sqlite_run_steers_survive_finish_rebuild_and_event_pruning() {
    let (directory, record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let root = Id::new();
    let steer = Id::new();
    let run = Id::new();
    let command = Id::new();
    let started_at = Timestamp::now();
    let later_at =
        Timestamp::from_microseconds(started_at.as_microseconds() + 20 * 86_400 * 1_000_000)
            .unwrap();
    let run_data = json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": command,
        "message": root,
    });
    let appended = projected
        .append(
            AppendRequest::new(
                Id::new(),
                "projection:run-steers:start".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Owner", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/run-steers",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": root, "chat": chat, "text": "start"}),
                    ),
                    EventDraft::new(EventKind::RunQueued, Author::Bot(bot), run_data.clone())
                        .acting(owner),
                    EventDraft::new(EventKind::RunStarted, Author::Bot(bot), run_data)
                        .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": steer, "chat": chat, "text": "steer"}),
                    ),
                    EventDraft::new(
                        EventKind::RunSteered,
                        Author::User(owner),
                        json!({"run": run, "message": steer}),
                    ),
                ],
            )
            .with_at(started_at),
        )
        .await
        .unwrap();
    let steer_seq = appended
        .events
        .iter()
        .find(|event| event.kind == EventKind::RunSteered)
        .expect("the batch appended its RunSteered event")
        .seq;
    let expected = vec![(run.to_string(), steer.to_string(), steer_seq.as_i64())];
    let stored = sqlx::query_as::<_, (String, String, i64)>(
        "SELECT run_id, message_id, seq FROM run_steers ORDER BY run_id, message_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        stored, expected,
        "the RunSteered event stores its Run, Message, and event sequence"
    );

    // Finishing the Run moves it out of Hot state and removes its hot steer
    // entry, while the durable steer fact stays.
    projected
        .append(
            AppendRequest::new(
                Id::new(),
                "projection:run-steers:finish".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "status": "succeeded",
                            "reply": null,
                            "usage": null,
                            "error": null,
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(started_at),
        )
        .await
        .unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM runs WHERE run_id = ?")
        .bind(run.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "succeeded");
    assert_eq!(
        count(&pool, "active_run_entries").await,
        0,
        "a finished Run must drop its hot steer entry"
    );
    let stored = sqlx::query_as::<_, (String, String, i64)>(
        "SELECT run_id, message_id, seq FROM run_steers ORDER BY run_id, message_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(stored, expected, "the steer fact outlives Run eviction");

    // A later event lets retention pruning remove the RunSteered event; a
    // full replay first recreates the same single row without duplication.
    projected
        .append(
            AppendRequest::new(
                Id::new(),
                "projection:run-steers:tail".to_owned(),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": Id::new(), "chat": chat, "text": "later"}),
                )],
            )
            .with_at(later_at),
        )
        .await
        .unwrap();
    drop(projected);
    rebuild_offline(&record).await;
    let replayed = sqlx::query_as::<_, (String, String, i64)>(
        "SELECT run_id, message_id, seq FROM run_steers ORDER BY run_id, message_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        replayed, expected,
        "replaying the record recreates one steer row per (run, message)"
    );

    let pruned = record.prune_events(7, 1, later_at).await.unwrap();
    assert!(
        pruned.floor_seq >= steer_seq,
        "expected floor_seq ({:?}) to advance past the steer sequence ({:?})",
        pruned.floor_seq,
        steer_seq
    );
    assert!(pruned.deleted_events > 0, "pruning deletes the steer event");
    let remaining_events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE kind = ?")
        .bind(EventKind::RunSteered.as_str())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(remaining_events, 0, "the RunSteered event was pruned");
    let stored = sqlx::query_as::<_, (String, String, i64)>(
        "SELECT run_id, message_id, seq FROM run_steers ORDER BY run_id, message_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(stored, expected, "the steer fact outlives event pruning");
    pool.close().await;
}

#[tokio::test]
async fn sqlite_run_steer_upsert_keeps_one_row_per_run_and_message() {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let mut connection = pool.acquire().await.unwrap();
    neha_record_sql::schema::migrate(&mut connection)
        .await
        .unwrap();
    let mut transaction = connection.begin().await.unwrap();
    let run = Id::new();
    let message = Id::new();
    let upsert = || {
        ProjectionMutation::RunSteerUpsert(Box::new(RunSteerRow {
            run_id: run.to_string(),
            message_id: message.to_string(),
            seq: 7,
        }))
    };
    for _ in 0..2 {
        neha_record_sql::projection::writer::write_projections(
            &mut neha_sql::db::DbExec::Sqlite(&mut transaction),
            &[upsert()],
        )
        .await
        .unwrap();
    }
    let stored = sqlx::query_as::<_, (String, String, i64)>(
        "SELECT run_id, message_id, seq FROM run_steers ORDER BY run_id, message_id",
    )
    .fetch_all(&mut *transaction)
    .await
    .unwrap();
    assert_eq!(
        stored,
        vec![(run.to_string(), message.to_string(), 7)],
        "writing the same (run, message) twice keeps one row"
    );
    transaction.commit().await.unwrap();
    drop(connection);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_run_steers_cascade_with_a_permanently_deleted_bot() {
    let (directory, record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let root = Id::new();
    let steer = Id::new();
    let run = Id::new();
    let command = Id::new();
    let run_data = json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": command,
        "message": root,
    });
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:run-steers-delete:start".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Owner", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/run-steers-delete",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": root, "chat": chat, "text": "start"}),
                ),
                EventDraft::new(EventKind::RunQueued, Author::Bot(bot), run_data.clone())
                    .acting(owner),
                EventDraft::new(EventKind::RunStarted, Author::Bot(bot), run_data).acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": steer, "chat": chat, "text": "steer"}),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(owner),
                    json!({"run": run, "message": steer}),
                ),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "run_steers").await, 1);

    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:run-steers-delete:bot".to_owned(),
            vec![EventDraft::new(
                EventKind::BotDeleted,
                Author::User(owner),
                json!({"bot": bot, "deleted_by": owner, "groups": []}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(count(&pool, "runs").await, 0);
    assert_eq!(
        count(&pool, "run_steers").await,
        0,
        "deleting a Bot cascades its Runs' steer facts"
    );

    drop(projected);
    rebuild_offline(&record).await;
    assert_eq!(count(&pool, "runs").await, 0);
    assert_eq!(
        count(&pool, "run_steers").await,
        0,
        "a rebuild drops a same-batch steer write for a deleted Bot's Run"
    );
    pool.close().await;
}

#[tokio::test]
async fn sqlite_backfill_run_steers_replays_retained_events_and_skips_deleted_runs() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let owner = Id::new();
    let live_computer = Id::new();
    let deleted_computer = Id::new();
    let live_bot = Id::new();
    let deleted_bot = Id::new();
    let live_chat = Id::new();
    let deleted_chat = Id::new();
    let live_root = Id::new();
    let deleted_root = Id::new();
    let live_steer = Id::new();
    let deleted_steer = Id::new();
    let live_run = Id::new();
    let deleted_run = Id::new();
    let live_command = Id::new();
    let deleted_command = Id::new();
    let live_data = json!({
        "run": live_run,
        "chat": live_chat,
        "bot": live_bot,
        "command": live_command,
        "message": live_root,
    });
    let deleted_data = json!({
        "run": deleted_run,
        "chat": deleted_chat,
        "bot": deleted_bot,
        "command": deleted_command,
        "message": deleted_root,
    });
    let appended = projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:run-steers-backfill".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Owner", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": live_computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/run-steers-live",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": deleted_computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/run-steers-deleted",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": live_bot,
                        "owner": owner,
                        "name": "Live",
                        "computer": live_computer,
                        "chat": live_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": deleted_bot,
                        "owner": owner,
                        "name": "Deleted",
                        "computer": deleted_computer,
                        "chat": deleted_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": live_chat, "owner": owner, "bot": live_bot}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": deleted_chat, "owner": owner, "bot": deleted_bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": live_root, "chat": live_chat, "text": "live"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": deleted_root, "chat": deleted_chat, "text": "deleted"}),
                ),
                EventDraft::new(EventKind::RunQueued, Author::Bot(live_bot), live_data.clone())
                    .acting(owner),
                EventDraft::new(EventKind::RunStarted, Author::Bot(live_bot), live_data)
                    .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": live_steer, "chat": live_chat, "text": "live steer"}),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(owner),
                    json!({"run": live_run, "message": live_steer}),
                ),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(live_bot),
                    json!({
                        "run": live_run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(deleted_bot),
                    deleted_data.clone(),
                )
                .acting(owner),
                EventDraft::new(EventKind::RunStarted, Author::Bot(deleted_bot), deleted_data)
                    .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": deleted_steer, "chat": deleted_chat, "text": "deleted steer"}),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(owner),
                    json!({"run": deleted_run, "message": deleted_steer}),
                ),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(deleted_bot),
                    json!({
                        "run": deleted_run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    let live_steer_seq = appended
        .events
        .iter()
        .find(|event| {
            event.kind == EventKind::RunSteered
                && event.data.get("message") == Some(&json!(live_steer))
        })
        .expect("the batch appended the live RunSteered event")
        .seq
        .as_i64();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:run-steers-backfill:delete".to_owned(),
            vec![EventDraft::new(
                EventKind::BotDeleted,
                Author::User(owner),
                json!({"bot": deleted_bot, "deleted_by": owner, "groups": []}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_as::<_, (String, String, i64)>(
            "SELECT run_id, message_id, seq FROM run_steers ORDER BY run_id, message_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap(),
        vec![(live_run.to_string(), live_steer.to_string(), live_steer_seq)]
    );

    // Simulate a pre-77 Space: the retained events exist but the table is
    // empty. The backfill recreates the live Run's row and leaves the deleted
    // Bot's Run out even though its RunSteered event is still retained.
    sqlx::query("DELETE FROM run_steers")
        .execute(&pool)
        .await
        .unwrap();
    let mut transaction = pool.begin().await.unwrap();
    neha_record_sql::projection::backfill_run_steers(&mut neha_sql::db::DbExec::Sqlite(
        &mut transaction,
    ))
    .await
    .unwrap();
    transaction.commit().await.unwrap();
    assert_eq!(
        sqlx::query_as::<_, (String, String, i64)>(
            "SELECT run_id, message_id, seq FROM run_steers ORDER BY run_id, message_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap(),
        vec![(live_run.to_string(), live_steer.to_string(), live_steer_seq)],
        "backfill restores retained steers and drops a deleted Run's steer"
    );

    // Running the backfill again is idempotent.
    let mut transaction = pool.begin().await.unwrap();
    neha_record_sql::projection::backfill_run_steers(&mut neha_sql::db::DbExec::Sqlite(
        &mut transaction,
    ))
    .await
    .unwrap();
    transaction.commit().await.unwrap();
    assert_eq!(count(&pool, "run_steers").await, 1);
    pool.close().await;
}

#[cfg(feature = "postgres")]
mod postgres_tests {
    use super::*;
    async fn set_postgres_min_reader(pool: &sqlx::PgPool, space: Id, value: Option<&str>) {
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(pool, space)
            .await
            .unwrap();
        match value {
            Some(value) => {
                sqlx::query(
                    "INSERT INTO meta (space_id, key, value) VALUES ($1, 'min_reader_version', $2) \
                 ON CONFLICT(space_id, key) DO UPDATE SET value = excluded.value",
                )
                .bind(*space.as_uuid())
                .bind(value)
                .execute(tx.conn_mut())
                .await
                .unwrap();
            }
            None => {
                sqlx::query("DELETE FROM meta WHERE space_id = $1 AND key = 'min_reader_version'")
                    .bind(*space.as_uuid())
                    .execute(tx.conn_mut())
                    .await
                    .unwrap();
            }
        }
        tx.commit().await.unwrap();
    }

    async fn postgres_projection_markers(
        pool: &sqlx::PgPool,
        space: Id,
    ) -> BTreeMap<String, String> {
        let mut tx = neha_sql::db::ScopedPgTx::begin_read(pool, space)
            .await
            .unwrap();
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT key, value FROM meta WHERE space_id = $1 AND key IN \
         ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')",
        )
        .bind(*space.as_uuid())
        .fetch_all(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
        rows.into_iter().collect()
    }

    fn projection_file_row(id: Id, chat: Id, index: usize) -> FileRow {
        FileRow {
            file_id: id.to_string(),
            chat_id: chat.to_string(),
            name: format!("Grüße-{index}.csv"),
            name_folded: fold_search_text(&format!("Grüße-{index}.csv")),
            media_type: "text/csv".to_owned(),
            sha256: "a".repeat(64),
            size: index as i64,
            author: format!("{{\"kind\":\"user\",\"id\":\"{chat}\"}}"),
            acting_id: None,
            at: 1,
            seq: index as i64 + 1,
        }
    }

    #[tokio::test]
    async fn postgres_append_and_rebuild_follow_the_space_projection_marker_retirement_gate() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = neha_record_sql::postgres::test_pool_shared_space(&url)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        let retired = MARKER_RETIREMENT_SCHEMA_VERSION.to_string();

        // The database-wide gate is already 78; only this Space's gate controls its
        // legacy marker writes, proving the PostgreSQL path is Space-scoped.
        set_postgres_min_reader(&pool, space, Some("77")).await;
        projected
            .append(AppendRequest::new(
                Id::new(),
                "projection:pg-marker-gate:77-append".to_owned(),
                vec![joined(Id::new(), "Rolling")],
            ))
            .await
            .unwrap();
        assert_legacy_projection_markers(&postgres_projection_markers(&pool, space).await, 1);
        assert_eq!(
            record.projection_metadata().await.unwrap().trust(),
            ProjectionTrust::Trusted,
            "the schema-77 open gate must see the appended marker"
        );
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        neha_record_sql::store::projection_metadata::rebuild_projections_in_tx(&mut tx.exec())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_legacy_projection_markers(&postgres_projection_markers(&pool, space).await, 1);
        assert_eq!(
            record.projection_metadata().await.unwrap().trust(),
            ProjectionTrust::Trusted,
            "the schema-77 open gate must see the rebuilt marker"
        );

        set_postgres_min_reader(&pool, space, Some(&retired)).await;
        let stale = postgres_projection_markers(&pool, space).await;
        projected
            .append(AppendRequest::new(
                Id::new(),
                "projection:pg-marker-gate:78-append".to_owned(),
                vec![joined(Id::new(), "Retired")],
            ))
            .await
            .unwrap();
        assert_eq!(postgres_projection_markers(&pool, space).await, stale);

        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        neha_record_sql::store::projection_metadata::rebuild_projections_in_tx(&mut tx.exec())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(postgres_projection_markers(&pool, space).await.is_empty());
        drop(projected);
        Arc::try_unwrap(record)
            .ok()
            .expect("the projection released its record")
            .close()
            .await
            .unwrap();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        assert_eq!(projected.seq(), Seq::from_i64(2).unwrap());
        assert_eq!(projected.shared_state().read().unwrap().users.len(), 2);

        for (index, gate) in [None, Some("broken")].into_iter().enumerate() {
            set_postgres_min_reader(&pool, space, gate).await;
            projected
                .append(AppendRequest::new(
                    Id::new(),
                    format!("projection:pg-marker-gate:fallback-{index}"),
                    vec![joined(Id::new(), "Fallback")],
                ))
                .await
                .unwrap();
            assert_legacy_projection_markers(
                &postgres_projection_markers(&pool, space).await,
                i64::try_from(index).unwrap() + 3,
            );
        }
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_thread_status_uses_subagent_identity_and_keeps_delivery_runs() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = neha_record_sql::postgres::test_pool_shared_space(&url)
            .await
            .unwrap();
        let space = Id::new();
        let group = Id::new();
        let thread = Id::new();
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        neha_record_sql::projection::writer::write_projections(
            &mut tx.exec(),
            &[
                ProjectionMutation::ThreadUpsert(Box::new(thread_row(thread, group))),
                ProjectionMutation::RunUpsert(Box::new(run_row_with_origin(
                    Id::new(),
                    group,
                    thread,
                    "failed",
                    1,
                    "user",
                ))),
                ProjectionMutation::RefreshThreadRunStatus {
                    chat_id: group,
                    thread_id: thread,
                },
            ],
        )
        .await
        .unwrap();
        let status: String = sqlx::query_scalar(
            "SELECT last_run_status FROM threads WHERE space_id = $1 AND thread_id = $2",
        )
        .bind(*space.as_uuid())
        .bind(thread.to_string())
        .fetch_one(tx.conn_mut())
        .await
        .unwrap();
        assert_eq!(status, "failed");

        neha_record_sql::projection::writer::write_projections(
            &mut tx.exec(),
            &[
                ProjectionMutation::RunUpsert(Box::new(run_row_with_origin(
                    Id::new(),
                    group,
                    thread,
                    "running",
                    2,
                    "subagent",
                ))),
                ProjectionMutation::RefreshThreadRunStatus {
                    chat_id: group,
                    thread_id: thread,
                },
            ],
        )
        .await
        .unwrap();
        let status: String = sqlx::query_scalar(
            "SELECT last_run_status FROM threads WHERE space_id = $1 AND thread_id = $2",
        )
        .bind(*space.as_uuid())
        .bind(thread.to_string())
        .fetch_one(tx.conn_mut())
        .await
        .unwrap();
        assert_eq!(
            status, "working",
            "legacy origin without a Subagent identity stays visible"
        );

        neha_record_sql::projection::writer::write_projections(
            &mut tx.exec(),
            &[
                ProjectionMutation::RunUpsert(Box::new(run_row_with_origin(
                    Id::new(),
                    group,
                    thread,
                    "running",
                    3,
                    "subagent_delivery",
                ))),
                ProjectionMutation::RefreshThreadRunStatus {
                    chat_id: group,
                    thread_id: thread,
                },
            ],
        )
        .await
        .unwrap();
        let status: String = sqlx::query_scalar(
            "SELECT last_run_status FROM threads WHERE space_id = $1 AND thread_id = $2",
        )
        .bind(*space.as_uuid())
        .bind(thread.to_string())
        .fetch_one(tx.conn_mut())
        .await
        .unwrap();
        assert_eq!(status, "working");
        tx.commit().await.unwrap();
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_store_and_reader_keep_the_space_semaphore_alive() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = neha_record_sql::postgres::test_pool_shared_space(&url)
            .await
            .unwrap();
        let space = Id::new();
        let store = neha_record_sql::store::postgres::PostgresStore::open((*pool).clone(), space)
            .await
            .unwrap();

        let weak = {
            let semaphore = neha_record_sql::postgres::space_semaphore(space);
            Arc::downgrade(&semaphore)
        };
        let held = weak
            .upgrade()
            .expect("the store must keep the Space semaphore alive between transactions");
        assert!(
            Arc::ptr_eq(&held, &neha_record_sql::postgres::space_semaphore(space)),
            "transactions must reuse the store's Space semaphore"
        );
        drop(held);

        use neha_record_sql::store::RecordBackend as _;
        let reader = store.reader();
        store.close().await.unwrap();
        drop(store);
        let held = weak
            .upgrade()
            .expect("a reader must keep the Space semaphore alive after its store drops");
        assert!(Arc::ptr_eq(
            &held,
            &neha_record_sql::postgres::space_semaphore(space)
        ));
        drop(held);
        drop(reader);
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_recreated_run_id_reconciles_old_actions() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = neha_record_sql::postgres::test_pool_shared_space(&url)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        let (setup, recreate, ids) = recreated_run_corpus(true);
        projected
            .append(AppendRequest::new(
                Id::new(),
                "projection:pg-run-recreate-setup".to_owned(),
                setup,
            ))
            .await
            .unwrap();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "projection:pg-run-recreate".to_owned(),
                recreate,
            ))
            .await
            .unwrap();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            let actions: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM run_actions WHERE run_id = $1")
                    .bind(ids.run.to_string())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            assert_eq!(actions, 1);
            let action: String =
                sqlx::query_scalar("SELECT action_id FROM run_actions WHERE run_id = $1")
                    .bind(ids.run.to_string())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            assert_eq!(action, ids.new_action.to_string());
            tx.commit().await.unwrap();
        }
        projected
            .append(AppendRequest::new(
                Id::new(),
                "projection:pg-run-recreate-finish".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(ids.bot),
                        json!({"run":ids.run,"status":"succeeded","usage":null,"reply":null}),
                    )
                    .acting(ids.user),
                ],
            ))
            .await
            .unwrap();
        let actions: i64 = {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            let count = sqlx::query_scalar("SELECT COUNT(*) FROM run_actions WHERE run_id = $1")
                .bind(ids.run.to_string())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
            count
        };
        assert_eq!(actions, 1);
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_late_before_commit_failure_rolls_back_projections_and_wakeup() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = neha_record_sql::postgres::test_pool_shared_space(&url)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        let (private_setup, private) = private_corpus();
        let (mut group_setup, group) = group_setup();
        for draft in &mut group_setup {
            if draft.kind == EventKind::UserJoined {
                draft.data["is_admin"] = json!(false);
            }
        }
        projected
            .append(AppendRequest::new(
                Id::new(),
                "projection:pg-late-private".to_owned(),
                private_setup,
            ))
            .await
            .unwrap();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "projection:pg-late-group".to_owned(),
                group_setup,
            ))
            .await
            .unwrap();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "projection:pg-late-warmup".to_owned(),
                late_warmup_drafts(&private, &group),
            ))
            .await
            .unwrap();
        projected
            .usage()
            .record_usage(warmup_cost_usage_row(group.owner, group.bot))
            .await
            .unwrap();
        let mut tables = PROJECTION_TABLES.to_vec();
        tables.extend(["space_users", "events", "commands"]);
        let mut before = Vec::new();
        let wakeup_before: Option<i64> = {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            for table in &tables {
                let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT COUNT(*) FROM {table}"
                )))
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
                if PROJECTION_TABLES.contains(table) {
                    assert!(count > 0, "{table} must be populated");
                }
                before.push((*table, count));
            }
            let wakeup = sqlx::query_scalar::<_, Option<i64>>(
                "SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1",
            )
            .bind(*space.as_uuid())
            .fetch_optional(tx.conn_mut())
            .await
            .unwrap()
            .flatten();
            tx.commit().await.unwrap();
            wakeup
        };
        let before_state = projected.shared_state().read().unwrap().clone();
        let before_wakeup = projected.wakeup();
        let before_seq = record.last_seq().await.unwrap();
        let failing = AppendRequest::new(
            Id::new(),
            "projection:pg-late-rollback".to_owned(),
            late_projection_batch(&private, &group),
        );
        record.refuse_next_append_before_commit_for_test("projection:pg-late-rollback");
        assert!(projected.append(failing.clone()).await.is_err());
        assert_eq!(record.last_seq().await.unwrap(), before_seq);
        assert_eq!(projected.wakeup(), before_wakeup);
        assert_eq!(&*projected.shared_state().read().unwrap(), &before_state);
        let wakeup_after: Option<i64> = {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            for (table, expected) in before {
                let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT COUNT(*) FROM {table}"
                )))
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
                assert_eq!(count, expected, "{table} changed");
            }
            let wakeup = sqlx::query_scalar::<_, Option<i64>>(
                "SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1",
            )
            .bind(*space.as_uuid())
            .fetch_optional(tx.conn_mut())
            .await
            .unwrap()
            .flatten();
            tx.commit().await.unwrap();
            wakeup
        };
        assert_eq!(wakeup_after, wakeup_before);
        projected.append(failing).await.unwrap();
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_projection_writes_are_atomic_rls_scoped_and_chunked() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = neha_record_sql::postgres::test_pool(&url).await.unwrap();
        let admin = neha_record_sql::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();
        let wrong_space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        let (drafts, ids) = private_corpus();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "projection:pg-private".to_owned(),
                drafts,
            ))
            .await
            .unwrap();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            for (table, expected) in [
                ("messages", 2),
                ("files", 1),
                ("file_scopes", 1),
                ("runs", 1),
                ("run_actions", 1),
                ("approvals", 1),
                ("questions", 1),
                ("pages", 1),
                ("page_versions", 1),
                ("compactions", 1),
            ] {
                let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT COUNT(*) FROM {table}"
                )))
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
                assert_eq!(count, expected, "{table}");
            }
            tx.commit().await.unwrap();
        }
        let hidden: i64 = {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pool, wrong_space)
                .await
                .unwrap();
            let count = sqlx::query_scalar("SELECT COUNT(*) FROM messages")
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
            count
        };
        assert_eq!(hidden, 0, "RLS must hide another Space's messages");
        let fts_table: Option<String> =
            sqlx::query_scalar("SELECT to_regclass('messages_fts')::TEXT")
                .fetch_one(&admin)
                .await
                .unwrap();
        assert_eq!(fts_table, None, "PostgreSQL must not have an FTS table");
        // Materialize after the schema/table filter so `pg_get_indexdef` never
        // opens an index from another test schema that is concurrently dropping.
        let gin_indexes: i64 = sqlx::query_scalar(
            "WITH indexes AS MATERIALIZED ( \
             SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND tablename = 'messages' \
         ) SELECT COUNT(*) FROM indexes WHERE indexdef ILIKE '%USING gin%'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert_eq!(
            gin_indexes, 1,
            "PostgreSQL creates the composite pg_trgm GIN index on messages"
        );

        sqlx::query("CREATE COLLATION neha_projection_en_us (provider = icu, locale = 'en-US')")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query(
            "ALTER TABLE messages ALTER COLUMN message_id TYPE TEXT COLLATE neha_projection_en_us",
        )
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(
            "ALTER TABLE messages ALTER COLUMN text_folded TYPE TEXT COLLATE neha_projection_en_us",
        )
        .execute(&admin)
        .await
        .unwrap();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&pool, space)
                .await
                .unwrap();
            neha_record_sql::projection::writer::write_projections(
                &mut tx.exec(),
                &[ProjectionMutation::MessageUpsert(Box::new(message_row(
                    ids.root,
                    ids.chat,
                    "conflict update",
                )))],
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        let updated: String = {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            let text = sqlx::query_scalar("SELECT text FROM messages WHERE message_id = $1")
                .bind(ids.root.to_string())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
            text
        };
        assert_eq!(updated, "conflict update");
        let before_state = projected.shared_state().read().unwrap().clone();
        let before_wakeup = projected.wakeup();
        let rollback_tables = ["events", "commands", "space_users", "messages"];
        let mut before_counts = Vec::new();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            for table in rollback_tables {
                let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT COUNT(*) FROM {table}"
                )))
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
                before_counts.push((table, count));
            }
            tx.commit().await.unwrap();
        }
        sqlx::query("CREATE FUNCTION reject_projection_message() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected projection failure'; END; $$")
        .execute(&admin).await.unwrap();
        sqlx::query("CREATE TRIGGER reject_projection_message BEFORE INSERT ON messages FOR EACH ROW EXECUTE FUNCTION reject_projection_message()")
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
        assert_eq!(&*projected.shared_state().read().unwrap(), &before_state);
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            for (table, expected) in before_counts {
                let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT COUNT(*) FROM {table}"
                )))
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
                assert_eq!(count, expected, "{table} changed across rollback");
            }
            tx.commit().await.unwrap();
        }
        sqlx::query("DROP TRIGGER reject_projection_message ON messages")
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
        let files: i64 = {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            let count = sqlx::query_scalar("SELECT COUNT(*) FROM files")
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
            count
        };
        assert_eq!(files, 121);
        let hidden_files: i64 = {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pool, wrong_space)
                .await
                .unwrap();
            let count = sqlx::query_scalar("SELECT COUNT(*) FROM files")
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
            count
        };
        assert_eq!(hidden_files, 0);

        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&pool, space)
                .await
                .unwrap();
            let chunk_rows = (0..6_000)
                .map(|index| {
                    ProjectionMutation::FileUpsert(Box::new(projection_file_row(
                        Id::new(),
                        ids.chat,
                        index,
                    )))
                })
                .collect::<Vec<_>>();
            // 6000 rows × 11 binds + space_id = 66001, above PostgreSQL's 65535 limit.
            neha_record_sql::projection::writer::write_projections(&mut tx.exec(), &chunk_rows)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        let chunked: i64 = {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            let count = sqlx::query_scalar("SELECT COUNT(*) FROM files")
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
            count
        };
        assert_eq!(chunked, 6_121);

        // These direct writer rows are not part of State and therefore are not
        // cascade inputs. Remove them before exercising the real BotDeleted delta.
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&pool, space)
                .await
                .unwrap();
            sqlx::query("DELETE FROM files")
                .execute(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }

        projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:pg-page-v2".to_owned(),
            vec![EventDraft::new(
                EventKind::PageSaved,
                Author::Bot(ids.bot),
                json!({"page":ids.page,"version":2,"media_type":"text/html","size":5,"sha256":"d".repeat(64)}),
            )
            .acting(ids.owner)],
        ))
        .await
        .unwrap();
        projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:pg-page-recreate".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::PageDeleted,
                    Author::User(ids.owner),
                    json!({"page":ids.page,"access":{"kind":"owner_only"}}),
                ),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(ids.bot),
                    json!({"page":ids.page,"owner":ids.owner,"bot":ids.bot,"source_chat":ids.chat,"title":"Recreated"}),
                )
                .acting(ids.owner),
                EventDraft::new(
                    EventKind::PageSaved,
                    Author::Bot(ids.bot),
                    json!({"page":ids.page,"version":1,"media_type":"text/html","size":5,"sha256":"e".repeat(64)}),
                )
                .acting(ids.owner),
            ],
        ))
        .await
        .unwrap();
        let versions: i64 = {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            let count = sqlx::query_scalar("SELECT COUNT(*) FROM page_versions")
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
            count
        };
        assert_eq!(versions, 1);

        projected
            .append(AppendRequest::new(
                Id::new(),
                "projection:pg-cascade".to_owned(),
                vec![EventDraft::new(
                    EventKind::BotDeleted,
                    Author::User(ids.owner),
                    json!({"bot":ids.bot,"deleted_by":ids.owner,"groups":[]}),
                )],
            ))
            .await
            .unwrap();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            for table in [
                "messages",
                "files",
                "runs",
                "run_actions",
                "pages",
                "page_versions",
                "compactions",
            ] {
                let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT COUNT(*) FROM {table}"
                )))
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
                assert_eq!(count, 0, "{table}");
            }
            tx.commit().await.unwrap();
        }
        admin.close().await;
        pool.close().await;
        neha_record_sql::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn postgres_and_sqlite_write_the_same_message_cursors() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            return;
        };
        let (pg_pool, _schema) = neha_record_sql::postgres::test_pool_shared_space(&url)
            .await
            .unwrap();
        let space = Id::new();
        let pg_record = Arc::new(
            Store::open_postgres((*pg_pool).clone(), space)
                .await
                .unwrap(),
        );
        let pg_projected = pg_record.open_projected().await.unwrap();
        let (directory, sqlite_record, sqlite_projected) = sqlite_store().await;
        let owner = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let message = Id::new();
        let setup = vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name":"Owner","is_admin":true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/run"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot":bot,"owner":owner,"name":"Scout","computer":computer,"chat":chat}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat":chat,"owner":owner,"bot":bot}),
            ),
        ];
        let duplicate = || {
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":message,"chat":chat,"text":"first"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":message,"chat":chat,"text":"second"}),
                ),
            ]
        };
        for (projected, prefix) in [
            (&sqlite_projected, "projection:cursor-parity-setup"),
            (&pg_projected, "projection:cursor-parity-setup"),
        ] {
            projected
                .append(AppendRequest::new(
                    Id::new(),
                    prefix.to_owned(),
                    setup.clone(),
                ))
                .await
                .unwrap();
            projected
                .append(AppendRequest::new(
                    Id::new(),
                    "projection:cursor-parity".to_owned(),
                    duplicate(),
                ))
                .await
                .unwrap();
        }

        let pg_rows: Vec<(String, i64, Option<String>)> = {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&pg_pool, space)
                .await
                .unwrap();
            let rows = sqlx::query(
                "SELECT text, seq, bot_id FROM messages \
             WHERE space_id = $1 ORDER BY seq",
            )
            .bind(*space.as_uuid())
            .fetch_all(tx.conn_mut())
            .await
            .unwrap()
            .into_iter()
            .map(|row| {
                (
                    row.get::<String, _>("text"),
                    row.get::<i64, _>("seq"),
                    row.get::<Option<String>, _>("bot_id"),
                )
            })
            .collect();
            tx.commit().await.unwrap();
            rows
        };
        let sqlite_pool = pool(&directory).await;
        let sqlite_rows: Vec<(String, i64, Option<String>)> =
            sqlx::query_as("SELECT text, seq, bot_id FROM messages WHERE chat_id = ? ORDER BY seq")
                .bind(chat.to_string())
                .fetch_all(&sqlite_pool)
                .await
                .unwrap();
        assert_eq!(pg_rows, sqlite_rows);
        assert_eq!(pg_rows.len(), 1);

        // The Bot-reply gate reads the same cursor rows on both backends.
        let window = || BotReplyQuery {
            chat,
            thread: None,
            after: Seq::from_i64(4).unwrap(),
            upto: Seq::from_i64(6).unwrap(),
        };
        assert_eq!(
            pg_record
                .reader()
                .bot_replied_since(window())
                .await
                .unwrap(),
            sqlite_record
                .reader()
                .bot_replied_since(window())
                .await
                .unwrap()
        );
        for (projected, prefix) in [
            (&sqlite_projected, "projection:cursor-parity-bot"),
            (&pg_projected, "projection:cursor-parity-bot"),
        ] {
            projected
                .append(AppendRequest::new(
                    Id::new(),
                    prefix.to_owned(),
                    vec![
                        EventDraft::new(
                            EventKind::MessageAdded,
                            Author::Bot(bot),
                            json!({"message":message,"chat":chat,"text":"bot"}),
                        )
                        .acting(owner),
                    ],
                ))
                .await
                .unwrap();
        }
        let bot_window = || BotReplyQuery {
            chat,
            thread: None,
            after: Seq::from_i64(4).unwrap(),
            upto: Seq::from_i64(7).unwrap(),
        };
        assert!(
            pg_record
                .reader()
                .bot_replied_since(bot_window())
                .await
                .unwrap()
        );
        assert_eq!(
            pg_record
                .reader()
                .bot_replied_since(bot_window())
                .await
                .unwrap(),
            sqlite_record
                .reader()
                .bot_replied_since(bot_window())
                .await
                .unwrap()
        );
        sqlite_pool.close().await;
        pg_pool.close().await;
    }
}
