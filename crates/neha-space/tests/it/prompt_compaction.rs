//! Prompt history boundaries and compaction against the real SQLite record.
//!
//! These tests seed a Bot's Chat through the projection writer, read the
//! prompt's canonical `messages` rows, and drive the Bot loop's compaction
//! boundary from the prompt snapshot rather than from a per-Chat cursor range.

use std::collections::HashMap;
use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::seq::Seq;
use neha_record::projection::*;
use neha_record::state::{CompactionView, MessageView, State};
use neha_record_sql::store::read::{FromDbRow, HistorySnapshot, MESSAGE_COLUMNS};
use neha_record_sql::store::{AppendRequest, ProjectedStore, Store};
use serde_json::json;
use tempfile::tempdir;

fn sqlite_db_path(directory: &tempfile::TempDir) -> std::path::PathBuf {
    let db_dir = directory.path().join("db");
    std::fs::create_dir_all(&db_dir).unwrap();
    db_dir.join("neha.sqlite3")
}

async fn sqlite_store() -> (tempfile::TempDir, Arc<Store>, Arc<ProjectedStore>) {
    let directory = tempdir().unwrap();
    let record = Arc::new(Store::open(sqlite_db_path(&directory)).await.unwrap());
    let projected = record.open_projected().await.unwrap();
    (directory, record, projected)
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

/// Appends the minimal owner, Computer, Bot, and Chat keys the prompt tests read.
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

/// Loads the prompt's `messages` rows for one Chat at a cutoff.
async fn load_prompt_messages(pool: &sqlx::SqlitePool, chat: Id, cutoff: i64) -> Vec<MessageView> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {MESSAGE_COLUMNS} FROM messages WHERE chat_id = ? AND seq <= ? ORDER BY seq"
    )))
    .bind(chat.to_string())
    .bind(cutoff)
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| {
        MessageRow::from_db_row(&neha_sql::db::DbRow::Sqlite(row))
            .unwrap()
            .into_view()
            .unwrap()
    })
    .collect()
}

fn prompt_snapshot(
    chat: Id,
    bot: Id,
    owner: Id,
    cutoff: i64,
    messages: Vec<MessageView>,
) -> HistorySnapshot {
    HistorySnapshot {
        run: Id::new(),
        chat,
        group: false,
        bot,
        acting: owner,
        cutoff: Seq::from_i64(cutoff).unwrap(),
        messages,
        files: HashMap::new(),
        compactions: Vec::new(),
        runs: HashMap::new(),
        consumed_messages: Vec::new(),
    }
}

#[tokio::test]
async fn sqlite_compaction_cut_and_recovery_follow_the_prompt_last_wins_set() {
    let (directory, record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let repeated = Id::new();
    let other = Id::new();
    let long = Id::new();
    let first_text = "a".repeat(100);
    let second_text = format!("{}2", "a".repeat(99));
    let other_text = "b".repeat(100);
    let long_text = "c".repeat(100);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:compaction-alignment-setup".to_owned(),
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
    // A5, B6, A7 and C8: one Message ID is written again before the Run
    // starts, so the prompt sees the last-wins set (B6, A7, C8).
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:compaction-alignment".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":repeated,"chat":chat,"text":first_text}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":other,"chat":chat,"text":other_text}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":repeated,"chat":chat,"text":second_text}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":long,"chat":chat,"text":long_text}),
                ),
            ],
        ))
        .await
        .unwrap();
    let load_messages = |cutoff: i64| {
        let pool = pool.clone();
        async move {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {MESSAGE_COLUMNS} FROM messages \
                 WHERE chat_id = ? AND seq <= ? ORDER BY seq"
            )))
            .bind(chat.to_string())
            .bind(cutoff)
            .fetch_all(&pool)
            .await
            .unwrap()
            .into_iter()
            .map(|row| {
                MessageRow::from_db_row(&neha_sql::db::DbRow::Sqlite(row))
                    .unwrap()
                    .into_view()
                    .unwrap()
            })
            .collect::<Vec<MessageView>>()
        }
    };
    let prompt_messages = load_messages(8).await;
    assert_eq!(
        prompt_messages
            .iter()
            .map(|message| message.seq)
            .collect::<Vec<_>>(),
        [6, 7, 8].map(|seq| Seq::from_i64(seq).unwrap()),
        "the prompt holds the last-wins rows"
    );
    let snapshot = HistorySnapshot {
        run: Id::new(),
        chat,
        group: false,
        bot,
        acting: owner,
        cutoff: Seq::from_i64(8).unwrap(),
        messages: prompt_messages.clone(),
        files: HashMap::new(),
        compactions: Vec::new(),
        runs: HashMap::new(),
        consumed_messages: Vec::new(),
    };
    // The prompt's own entries carry the cursors a compaction may name; the
    // projection is not queried again to reconstruct them.
    let visible = neha_bot::run::history_cursors_from_snapshot(&snapshot, None);
    assert_eq!(
        visible.iter().map(|entry| entry.seq).collect::<Vec<_>>(),
        [6, 7, 8].map(|seq| Seq::from_i64(seq).unwrap()),
        "the captured cursor list is the prompt's last-wins set"
    );
    let history = neha_bot::run::history_messages_from_snapshot(
        &snapshot,
        &State::default(),
        None,
        &HashMap::new(),
    );
    assert_eq!(history.len(), 3);
    let mut messages = vec![neha_loop::model::Message::system("system")];
    messages.extend(history);
    // A longer turn after the Chat history: the cut keeps it raw, so the
    // summarized prefix must end on a real Chat cursor.
    messages.push(neha_loop::model::Message::user("current ".repeat(50)));
    let (cut, summarized) =
        neha_bot::run::mid_run_cut(&messages, &visible, 0, 1).expect("a mid-run cut");
    assert_eq!(summarized, 2);
    assert_eq!(
        visible[summarized - 1].seq,
        prompt_messages[cut - 2].seq,
        "the boundary is the summarized prompt entry's own cursor"
    );
    assert_eq!(visible[summarized - 1].seq, Seq::from_i64(7).unwrap());
    assert_ne!(
        visible[summarized - 1].seq,
        Seq::from_i64(5).unwrap(),
        "the repeated ID's earlier cursor is not a boundary candidate"
    );
    // The start-of-run compaction summarizes the same last-wins prefix.
    let plan = neha_bot::run::compaction_span_from_snapshot(
        &snapshot,
        &State::default(),
        None,
        true,
        1,
        &[],
        &neha_bot::run::journal::McpCatalog::default(),
    )
    .expect("a start-of-run span");
    assert_eq!(plan.up_to_seq, Seq::from_i64(7).unwrap());

    // Record the boundary through the real append path, then add the turn the
    // cut kept raw. A resumed prompt must contain the summary once and the
    // later Messages once each.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:compaction-alignment-commit".to_owned(),
            vec![EventDraft::new(
                EventKind::ChatCompacted,
                Author::Bot(bot),
                json!({"chat":chat,"bot":bot,"up_to_seq":plan.up_to_seq,"summary":"earlier summary"}),
            )
            .acting(owner)],
        ))
        .await
        .unwrap();
    let later_text = "d".repeat(100);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:compaction-alignment-later".to_owned(),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message":Id::new(),"chat":chat,"text":later_text}),
            )],
        ))
        .await
        .unwrap();
    let cutoff = record.last_seq().await.unwrap();
    let recovered_messages = load_messages(cutoff.as_i64()).await;
    let compaction_row = sqlx::query(
        "SELECT chat_id, thread_id, thread_key, bot_id, up_to_seq, summary, seq \
         FROM compactions WHERE chat_id = ?",
    )
    .bind(chat.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    let compaction: CompactionView =
        CompactionRow::from_db_row(&neha_sql::db::DbRow::Sqlite(compaction_row))
            .unwrap()
            .into_view()
            .unwrap();
    let recovered_snapshot = HistorySnapshot {
        run: Id::new(),
        chat,
        group: false,
        bot,
        acting: owner,
        cutoff,
        messages: recovered_messages,
        files: HashMap::new(),
        compactions: vec![compaction],
        runs: HashMap::new(),
        consumed_messages: Vec::new(),
    };
    let recovered = neha_bot::run::history_messages_from_snapshot(
        &recovered_snapshot,
        &State::default(),
        None,
        &HashMap::new(),
    );
    assert_eq!(recovered.len(), 3, "summary plus the two later Messages");
    let texts = recovered
        .iter()
        .map(|message| message.content.clone().unwrap_or_default())
        .collect::<Vec<_>>();
    assert!(
        texts[0].contains("Summary of earlier messages") && texts[0].contains("through seq 7"),
        "{texts:?}"
    );
    assert_eq!(
        texts
            .iter()
            .filter(|text| {
                **text == long_text || text.starts_with(&format!("{long_text}\n\n["))
            })
            .count(),
        1,
        "the kept Message appears once"
    );
    assert_eq!(
        texts
            .iter()
            .filter(|text| {
                **text == later_text || text.starts_with(&format!("{later_text}\n\n["))
            })
            .count(),
        1,
        "the later Message appears once"
    );
    assert!(
        texts.iter().all(|text| {
            !text.starts_with(&first_text)
                && !text.starts_with(&second_text)
                && !text.starts_with(&other_text)
        }),
        "the summarized Messages do not repeat: {texts:?}"
    );
    pool.close().await;
}

/// The boundary must come from the prompt's rows, never from a per-Chat
/// range of the cursor log: a cross-Chat rewrite removes the row from this
/// Chat's prompt while its earlier cursor is still in this Chat's range.
#[tokio::test]
async fn sqlite_compaction_boundary_ignores_a_cross_chat_rewrite() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let other_chat = Id::new();
    let member = Id::new();
    let repeated = Id::new();
    appending_ready_bot(&projected, owner, bot, computer, chat).await;
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:cross-chat-chat".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name":"Member","is_admin":false}),
                ),
                EventDraft::new(
                    EventKind::BotAccessChanged,
                    Author::User(owner),
                    json!({"bot":bot,"access":{"kind":"everyone"}}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(member),
                    json!({"chat":other_chat,"owner":member,"bot":bot}),
                ),
            ],
        ))
        .await
        .unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:cross-chat-messages".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":repeated,"chat":chat,"text":"a".repeat(100)}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":Id::new(),"chat":chat,"text":"b".repeat(100)}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":Id::new(),"chat":chat,"text":"c".repeat(100)}),
                ),
                // The same Message ID is rewritten in another Chat: the
                // prompt row for this Chat disappears, its cursor row stays.
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(member),
                    json!({"message":repeated,"chat":other_chat,"text":"moved"}),
                ),
            ],
        ))
        .await
        .unwrap();
    let prompt_messages = load_prompt_messages(&pool, chat, 10).await;
    assert_eq!(
        prompt_messages
            .iter()
            .map(|message| message.seq)
            .collect::<Vec<_>>(),
        [9, 10].map(|seq| Seq::from_i64(seq).unwrap()),
        "the prompt drops the cross-Chat rewrite"
    );
    let snapshot = prompt_snapshot(chat, bot, owner, 10, prompt_messages);
    let visible = neha_bot::run::history_cursors_from_snapshot(&snapshot, None);
    assert_eq!(
        visible.iter().map(|entry| entry.seq).collect::<Vec<_>>(),
        [9, 10].map(|seq| Seq::from_i64(seq).unwrap())
    );
    let history = neha_bot::run::history_messages_from_snapshot(
        &snapshot,
        &State::default(),
        None,
        &HashMap::new(),
    );
    let mut messages = vec![neha_loop::model::Message::system("system")];
    messages.extend(history);
    messages.push(neha_loop::model::Message::user("current ".repeat(50)));
    let (cut, summarized) = neha_bot::run::mid_run_cut(&messages, &visible, 0, 1).expect("a cut");
    assert_eq!(summarized, 1);
    assert_eq!(visible[summarized - 1].seq, Seq::from_i64(9).unwrap());
    assert_eq!(visible[summarized - 1].seq, snapshot.messages[cut - 2].seq);
    pool.close().await;
}

/// The same rule inside one Chat: a rewrite after the Run's cutoff leaves the
/// prompt without that row even though an earlier cursor is in the range.
#[tokio::test]
async fn sqlite_compaction_boundary_ignores_a_rewrite_after_the_cutoff() {
    let (directory, _record, projected) = sqlite_store().await;
    let pool = pool(&directory).await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let repeated = Id::new();
    appending_ready_bot(&projected, owner, bot, computer, chat).await;
    projected
        .append(AppendRequest::new(
            Id::new(),
            "projection:cutoff-rewrite-messages".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":repeated,"chat":chat,"text":"a".repeat(100)}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":Id::new(),"chat":chat,"text":"b".repeat(100)}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":Id::new(),"chat":chat,"text":"c".repeat(100)}),
                ),
                // Burn cursors 8 and 9, then rewrite the ID at 10, after the
                // Run's cutoff of 9.
                EventDraft::new(
                    EventKind::BotRenamed,
                    Author::User(owner),
                    json!({"bot":bot,"name":"Scout"}),
                ),
                EventDraft::new(
                    EventKind::BotRenamed,
                    Author::User(owner),
                    json!({"bot":bot,"name":"Scout"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message":repeated,"chat":chat,"text":"rewritten"}),
                ),
            ],
        ))
        .await
        .unwrap();
    let prompt_messages = load_prompt_messages(&pool, chat, 9).await;
    assert_eq!(
        prompt_messages
            .iter()
            .map(|message| message.seq)
            .collect::<Vec<_>>(),
        [6, 7].map(|seq| Seq::from_i64(seq).unwrap()),
        "the prompt drops the rewrite after the cutoff"
    );
    let snapshot = prompt_snapshot(chat, bot, owner, 9, prompt_messages);
    let visible = neha_bot::run::history_cursors_from_snapshot(&snapshot, None);
    assert_eq!(
        visible.iter().map(|entry| entry.seq).collect::<Vec<_>>(),
        [6, 7].map(|seq| Seq::from_i64(seq).unwrap())
    );
    let history = neha_bot::run::history_messages_from_snapshot(
        &snapshot,
        &State::default(),
        None,
        &HashMap::new(),
    );
    let mut messages = vec![neha_loop::model::Message::system("system")];
    messages.extend(history);
    messages.push(neha_loop::model::Message::user("current ".repeat(50)));
    let (cut, summarized) = neha_bot::run::mid_run_cut(&messages, &visible, 0, 1).expect("a cut");
    assert_eq!(summarized, 1);
    assert_eq!(visible[summarized - 1].seq, Seq::from_i64(6).unwrap());
    assert_eq!(visible[summarized - 1].seq, snapshot.messages[cut - 2].seq);
    pool.close().await;
}
