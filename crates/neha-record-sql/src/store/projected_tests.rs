//! SQLite and PostgreSQL integration tests for the projected store.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use sqlx::Row;

use neha::id::Id;
use neha::record::{Author, AutomationAdded, AutomationTrigger, Event, EventDraft, EventKind};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_record::state::{BotView, ChatView, State, UserView};
use serde_json::json;
use tempfile::tempdir;

use crate::store::*;
use crate::store::{ContinuationWrite, Store, StoreError, VaultValueWrite};

fn sqlite_db_path(directory: &Path) -> PathBuf {
    directory.join("space.db")
}

async fn meta_value(pool: &sqlx::SqlitePool, key: &str) -> Option<String> {
    sqlx::query_scalar("SELECT value FROM meta WHERE key = ?")
        .bind(key)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn sqlite_store() -> (tempfile::TempDir, Arc<Store>, Arc<ProjectedStore>) {
    let directory = tempdir().unwrap();
    let db = sqlite_db_path(directory.path());
    let record = Arc::new(Store::open_fast_for_test(&db).await.unwrap());
    let projected = record.open_projected().await.unwrap();
    (directory, record, projected)
}

#[tokio::test]
async fn injected_clock_sets_append_timestamps() {
    let directory = tempdir().unwrap();
    let db = sqlite_db_path(directory.path());
    let record = Arc::new(Store::open_fast_for_test(&db).await.unwrap());
    let manual = Arc::new(neha_record::clock::ManualClock::default());
    let expected = neha_record::clock::Clock::now(manual.as_ref());
    let clock: Arc<dyn neha_record::clock::Clock> = manual;
    let projected = record.open_projected_with_clock(clock).await.unwrap();
    let appended = projected
        .append(AppendRequest::new(
            Id::new(),
            "injected-clock-at".to_owned(),
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(Id::new()),
                json!({"display_name": "Ada", "is_admin": true}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(
        appended.events[0].at, expected,
        "an append without an explicit timestamp uses the injected clock"
    );
}

/// Rebuilds every canonical projection table from the retained record through
/// the explicit offline helper, replacing the retired runtime rebuild.
async fn rebuild_sqlite_offline(record: &Store) {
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
    crate::store::projection_metadata::rebuild_projections_in_tx(&mut crate::db::DbExec::Sqlite(
        &mut tx,
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn an_automation_attribution_survives_a_cold_open() {
    let (directory, _record, projected) = sqlite_store().await;
    let (chat, message, bot, user, computer, automation) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    projected
        .append(AppendRequest::new(
            Id::new(),
            "automation-message".to_owned(),
            vec![
                joined(user, "Ada"),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(user),
                    json!({"computer": computer, "owner": user, "kind": "hosted",
                           "workspace": "/tmp/stretch"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(user),
                    json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer,
                           "chat": chat}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(user),
                    json!({"chat": chat, "owner": user, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": message,
                        "chat": chat,
                        "text": "Time to stretch",
                        "automation": {"id": automation, "name": "Stretch break"},
                    }),
                )
                .acting(user)
                .at_version(4),
            ],
        ))
        .await
        .unwrap();
    drop(projected);

    let db = sqlite_db_path(directory.path());
    let record = Arc::new(Store::open_fast_for_test(&db).await.unwrap());
    let reopened = record.open_projected().await.unwrap();
    let messages = reopened
        .reader()
        .messages_after(chat, None, Seq::ZERO, None)
        .await
        .unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0]
            .automation
            .as_ref()
            .map(|attribution| (attribution.id, attribution.name.as_str())),
        Some((automation, "Stretch break")),
        "the projection row keeps the attribution after a reopen"
    );
}

fn joined(user: Id, name: &str) -> EventDraft {
    EventDraft::new(
        EventKind::UserJoined,
        Author::User(user),
        json!({"display_name": name, "is_admin": false}),
    )
}

type PublishedRoutings = Arc<
    std::sync::Mutex<
        Vec<(
            Vec<Seq>,
            Option<Arc<neha_record::commit::CommitRoutingMeta>>,
        )>,
    >,
>;

struct TestPublisher {
    internal: tokio::sync::broadcast::Sender<Event>,
    routings: PublishedRoutings,
}

impl EventPublisher for TestPublisher {
    fn publish(
        &self,
        events: &[Event],
        routing: Option<&Arc<neha_record::commit::CommitRoutingMeta>>,
    ) {
        self.routings.lock().unwrap().push((
            events.iter().map(|event| event.seq).collect(),
            routing.cloned(),
        ));
        for event in events {
            let _ = self.internal.send(event.clone());
        }
    }
}

fn publisher(projected: &ProjectedStore) -> tokio::sync::broadcast::Receiver<Event> {
    let (events, receiver) = tokio::sync::broadcast::channel(64);
    projected.set_publisher(Arc::new(TestPublisher {
        internal: events,
        routings: Arc::default(),
    }));
    receiver
}

#[tokio::test]
async fn a_poisoned_hot_state_closes_the_space_through_the_store_handler() {
    let (_directory, _record, projected) = sqlite_store().await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    projected.set_fatal_handler(Arc::new(move || {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));
    let shared = projected.shared_state();
    let poisoner = shared.clone();
    std::thread::spawn(move || {
        let _guard = poisoner.write().expect("an unpoisoned state");
        panic!("poison the Hot state");
    })
    .join()
    .expect_err("the writer panicked while holding the lock");

    assert!(shared.read().is_err());
    assert!(projected.shared_state().read().is_err());
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the store and the Hot state share one fatal-close path"
    );
}

#[tokio::test]
async fn sqlite_append_applies_once_and_a_retry_does_not_publish_twice() {
    let (_directory, record, projected) = sqlite_store().await;
    let mut events = publisher(&projected);
    let user = Id::new();
    let request = AppendRequest::new(Id::new(), "join".to_owned(), vec![joined(user, "Ada")]);

    let appended = projected.append(request.clone()).await.unwrap();
    assert!(!appended.existing);
    assert_eq!(appended.events[0].seq, Seq::from_i64(1).unwrap());
    assert_eq!(projected.seq(), Seq::from_i64(1).unwrap());
    assert_eq!(
        projected.shared_state().read().unwrap().user_order,
        vec![user]
    );
    assert_eq!(events.recv().await.unwrap().seq, appended.events[0].seq);

    let repeated = projected.append(request).await.unwrap();
    assert!(repeated.existing);
    assert!(repeated.events.is_empty());
    assert_eq!(repeated.last_seq, appended.last_seq);
    projected.publish_recorded(&repeated.events);
    assert_eq!(
        projected.shared_state().read().unwrap().user_order,
        vec![user]
    );
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
    assert!(events.try_recv().is_err());
}

fn chat_setup(owner: Id, computer: Id, bot: Id, chat: Id, message: Id) -> Vec<EventDraft> {
    vec![
        joined(owner, "Ada"),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({"computer": computer, "owner": owner, "kind": "local", "workspace": "/tmp"}),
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
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": message, "chat": chat, "text": "ready"}),
        ),
    ]
}

#[tokio::test]
async fn a_prebuilt_plan_never_rejects_an_idempotent_run_replay() {
    let (_directory, _record, projected) = sqlite_store().await;
    let (owner, computer, bot, chat, message, run) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    projected
        .append(AppendRequest::new(
            Id::new(),
            "plan:chat-setup".to_owned(),
            chat_setup(owner, computer, bot, chat, message),
        ))
        .await
        .unwrap();
    let command = Id::new();
    let request = AppendRequest::new(
        command,
        "plan:run-start".to_owned(),
        vec![
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({"run": run, "chat": chat, "bot": bot, "command": run, "message": message}),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({"run": run, "chat": chat, "bot": bot, "command": run, "message": message}),
            )
            .acting(owner),
        ],
    );
    let first = projected.append(request.clone()).await.unwrap();
    assert!(!first.existing);
    let before_state = serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();
    let before_seq = projected.seq();

    // Re-applying RunQueued to the live State would now fail planning because
    // the Run already exists. The prebuilt plan must still be deferred past the
    // backend's idempotency check so the retry returns the stored receipt.
    let replay = projected.append(request).await.unwrap();
    assert!(replay.existing);
    assert!(replay.events.is_empty());
    assert_eq!(replay.last_seq, first.last_seq);
    assert_eq!(replay.result, first.result);
    assert_eq!(projected.seq(), before_seq);
    assert_eq!(
        serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap(),
        before_state
    );
}

#[tokio::test]
async fn a_prebuilt_plan_rejects_a_record_cursor_moved_behind_its_back() {
    let (directory, record, projected) = sqlite_store().await;
    let first = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "plan:cursor-first".to_owned(),
            vec![joined(first, "Ada")],
        ))
        .await
        .unwrap();
    let url = format!("sqlite://{}", sqlite_db_path(directory.path()).display());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '2' WHERE key = 'last_seq'")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let before_state = serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();

    let error = projected
        .append(AppendRequest::new(
            Id::new(),
            "plan:cursor-second".to_owned(),
            vec![joined(Id::new(), "Grace")],
        ))
        .await
        .unwrap_err();
    assert!(matches!(error, StoreError::ProjectionRejected(_)));
    assert!(
        error
            .to_string()
            .contains("the record cursor is 2 but the projection is at 1"),
        "{error}"
    );
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(2).unwrap());
    assert_eq!(projected.seq(), Seq::from_i64(1).unwrap());
    assert_eq!(
        serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap(),
        before_state
    );
}

#[tokio::test]
async fn sqlite_append_writes_entities_atomically_and_retries_are_noops() {
    let (directory, record, projected) = sqlite_store().await;
    let url = format!("sqlite://{}", sqlite_db_path(directory.path()).display());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let user = Id::new();
    let request = AppendRequest::new(
        Id::new(),
        "entity:join".to_owned(),
        vec![joined(user, "Ada")],
    );
    projected.append(request.clone()).await.unwrap();

    let user_rows = sqlx::query(
        "SELECT user_id, display_name, role, updated_seq FROM space_users ORDER BY user_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(user_rows.len(), 1);
    assert_eq!(user_rows[0].get::<String, _>("user_id"), user.to_string());
    assert_eq!(user_rows[0].get::<String, _>("display_name"), "Ada");
    assert_eq!(user_rows[0].get::<i64, _>("updated_seq"), 1);
    let settings_singleton: String =
        sqlx::query_scalar("SELECT singleton FROM space_settings WHERE singleton = 'singleton'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(settings_singleton, "singleton");
    let has_legacy_entities: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'space_entities'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        has_legacy_entities, 0,
        "schema 53 SQLite must not create space_entities"
    );

    let repeated = projected.append(request).await.unwrap();
    assert!(repeated.existing);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);

    let before_state = serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_entity_write BEFORE INSERT ON space_users \
             BEGIN SELECT RAISE(ABORT, 'injected entity failure'); END",
    )
    .execute(&pool)
    .await
    .unwrap();
    let failing = AppendRequest::new(
        Id::new(),
        "entity:rollback".to_owned(),
        vec![joined(Id::new(), "Grace")],
    );
    assert!(projected.append(failing.clone()).await.is_err());
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
    assert_eq!(
        serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap(),
        before_state
    );
    for table in ["events", "commands", "space_users", "space_settings"] {
        let count: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count, 1, "{table} changed across rollback");
    }
    sqlx::query("DROP TRIGGER reject_entity_write")
        .execute(&pool)
        .await
        .unwrap();
    let appended = projected.append(failing).await.unwrap();
    assert_eq!(appended.events[0].seq, Seq::from_i64(2).unwrap());
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
    pool.close().await;
}

#[tokio::test]
async fn trusted_open_leaves_pages_cold_and_fails_closed_on_corrupt_sql_page_row() {
    let (directory, _record, projected) = sqlite_store().await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let page = Id::new();
    let drafts = vec![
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
                "kind": "hosted",
                "workspace": "/tmp/workspace",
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
                "chat": Id::new(),
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::PageCreated,
            Author::Bot(bot),
            json!({
                "page": page,
                "owner": owner,
                "bot": bot,
                "source_chat": chat,
                "title": "Report",
            }),
        )
        .acting(owner),
    ];
    projected
        .append(AppendRequest::new(
            Id::new(),
            "page-acl-shadow".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    projected.checkpoint().await.unwrap();
    drop(projected);

    let url = format!("sqlite://{}", sqlite_db_path(directory.path()).display());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    sqlx::query("UPDATE pages SET access = '{not-valid-json' WHERE page_id = ?")
        .bind(page.to_string())
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let db = sqlite_db_path(directory.path());
    let record = Arc::new(Store::open_fast_for_test(&db).await.unwrap());
    let reopened = record.open_projected().await.unwrap();
    assert!(
        reopened.reader().page_by_id(page).await.is_err(),
        "a corrupt pages row must fail closed on SQL read"
    );
    drop(reopened);
    rebuild_sqlite_offline(&record).await;
    let rebuilt = record.open_projected().await.unwrap();
    let row = rebuilt
        .reader()
        .page_by_id(page)
        .await
        .unwrap()
        .expect("rebuild repairs pages");
    assert_eq!(row.owner, owner);
}

#[tokio::test]
async fn sqlite_entity_writer_chunks_at_the_bind_limit() {
    let (directory, _record, projected) = sqlite_store().await;
    let users = (0..250).map(|_| Id::new()).collect::<Vec<_>>();
    let events = users
        .iter()
        .enumerate()
        .map(|(index, user)| joined(*user, &format!("User {index}")))
        .collect();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "entity:chunked".to_owned(),
            events,
        ))
        .await
        .unwrap();
    let url = format!("sqlite://{}", sqlite_db_path(directory.path()).display());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 250);
    let settings_seq: i64 =
        sqlx::query_scalar("SELECT updated_seq FROM space_settings WHERE singleton = 'singleton'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(settings_seq, 250);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_entity_delete_failure_rolls_back_the_whole_append() {
    let (directory, record, projected) = sqlite_store().await;
    let owner = Id::new();
    let skill = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "entity:delete-setup".to_owned(),
            vec![
                joined(owner, "Owner"),
                EventDraft::new(
                    EventKind::SkillAdded,
                    Author::User(owner),
                    json!({
                        "skill": skill,
                        "library": "space",
                        "name": "sample-skill",
                        "description": "A sample skill",
                        "body": "Do the sample work."
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    let url = format!("sqlite://{}", sqlite_db_path(directory.path()).display());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let before_state = serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_entity_delete BEFORE DELETE ON skills \
             BEGIN SELECT RAISE(ABORT, 'injected entity delete failure'); END",
    )
    .execute(&pool)
    .await
    .unwrap();
    let failing = AppendRequest::new(
        Id::new(),
        "entity:delete-rollback".to_owned(),
        vec![EventDraft::new(
            EventKind::SkillRemoved,
            Author::User(owner),
            json!({"skill":skill}),
        )],
    );
    assert!(projected.append(failing.clone()).await.is_err());
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(2).unwrap());
    assert_eq!(
        serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap(),
        before_state
    );
    for (table, expected) in [("events", 2), ("commands", 1), ("skills", 1)] {
        let count: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count, expected, "{table} changed across delete rollback");
    }
    sqlx::query("DROP TRIGGER reject_entity_delete")
        .execute(&pool)
        .await
        .unwrap();
    let appended = projected.append(failing).await.unwrap();
    assert_eq!(appended.events[0].seq, Seq::from_i64(3).unwrap());
    let skill_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM skills WHERE skill_id = ?")
        .bind(skill.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(skill_rows, 0);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_bot_user_and_group_deletes_cascade_entity_rows() {
    let (directory, _record, projected) = sqlite_store().await;
    let owner = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "entity:cascade-owner".to_owned(),
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name":"Owner","is_admin":true}),
            )],
        ))
        .await
        .unwrap();

    let url = format!("sqlite://{}", sqlite_db_path(directory.path()).display());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();

    let bot = Id::new();
    let chat = Id::new();
    let bot_computer = Id::new();
    let bot_skill = Id::new();
    projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:cascade-bot-setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer":bot_computer,"owner":owner,"kind":"hosted","workspace":"/tmp/bot"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot":bot,"owner":owner,"name":"Scout","computer":bot_computer,"chat":chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat":chat,"owner":owner,"bot":bot}),
                    ),
                    EventDraft::new(
                        EventKind::SkillAdded,
                        Author::User(owner),
                        json!({"skill":bot_skill,"library":"bot","bot":bot,"name":"bot-skill","description":"Bot skill","body":"Body"}),
                    ),
                ],
            ))
            .await
            .unwrap();
    let table_count = |pool: sqlx::SqlitePool, table: &'static str| async move {
        sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    assert_eq!(table_count(pool.clone(), "bots").await, 1);
    assert_eq!(table_count(pool.clone(), "chats").await, 1);
    assert_eq!(table_count(pool.clone(), "skills").await, 1);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "entity:cascade-bot-delete".to_owned(),
            vec![EventDraft::new(
                EventKind::BotDeleted,
                Author::User(owner),
                json!({"bot":bot,"deleted_by":owner,"groups":[]}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(table_count(pool.clone(), "bots").await, 0);
    assert_eq!(table_count(pool.clone(), "chats").await, 0);
    assert_eq!(table_count(pool.clone(), "skills").await, 0);
    assert_eq!(table_count(pool.clone(), "computers").await, 1);

    let member = Id::new();
    let member_computer = Id::new();
    projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:cascade-user-setup".to_owned(),
                vec![
                    joined(member, "Member"),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(member),
                        json!({"computer":member_computer,"owner":member,"kind":"hosted","workspace":"/tmp/member"}),
                    ),
                    EventDraft::new(
                        EventKind::NotificationMuted,
                        Author::User(member),
                        json!({"user":member,"scope":{"kind":"space"},"muted":true}),
                    ),
                    EventDraft::new(
                        EventKind::UserInFlightMode,
                        Author::User(member),
                        json!({"user":member,"in_flight_mode":"queue"}),
                    ),
                ],
            ))
            .await
            .unwrap();
    assert_eq!(table_count(pool.clone(), "space_users").await, 2);
    assert_eq!(table_count(pool.clone(), "computers").await, 2);
    assert_eq!(table_count(pool.clone(), "notification_mutes").await, 1);
    assert_eq!(table_count(pool.clone(), "user_preferences").await, 1);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "entity:cascade-user-delete".to_owned(),
            vec![EventDraft::new(
                EventKind::UserRemoved,
                Author::User(member),
                json!({"user":member,"owner":owner}),
            )],
        ))
        .await
        .unwrap();

    let group = Id::new();
    let root = Id::new();
    let task = Id::new();
    projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:cascade-group-setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group":group,"owner":owner,"name":"Team"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message":root,"chat":group,"text":"Task root"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({"task":task,"group":group,"root_message":root,"owner":owner,"state":"ready"}),
                    ),
                ],
            ))
            .await
            .unwrap();
    assert_eq!(table_count(pool.clone(), "groups").await, 1);
    assert_eq!(table_count(pool.clone(), "group_members").await, 1);
    let tasks: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tasks")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tasks, 1);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "entity:cascade-group-delete".to_owned(),
            vec![EventDraft::new(
                EventKind::GroupDeleted,
                Author::User(owner),
                json!({"group":group,"deleted_by":owner,"members":[owner],"was_public":false}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(table_count(pool.clone(), "space_users").await, 1);
    assert_eq!(table_count(pool.clone(), "computers").await, 1);
    assert_eq!(table_count(pool.clone(), "notification_mutes").await, 0);
    assert_eq!(table_count(pool.clone(), "user_preferences").await, 0);
    assert_eq!(table_count(pool.clone(), "groups").await, 0);
    assert_eq!(table_count(pool.clone(), "group_members").await, 0);
    let tasks_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tasks")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tasks_after, 1);
    pool.close().await;
}

#[tokio::test]
async fn precommit_refusal_and_rollback_leave_the_record_and_projection_unchanged() {
    let (_directory, record, projected) = sqlite_store().await;
    let mut events = publisher(&projected);
    let first = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "join:first".to_owned(),
            vec![joined(first, "Ada")],
        ))
        .await
        .unwrap();
    let _ = events.recv().await.unwrap();
    let before_state = serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();
    let before_wakeup = projected.wakeup();
    let before_seq = projected.seq();

    let error = projected
        .append(AppendRequest::new(
            Id::new(),
            "join:duplicate".to_owned(),
            vec![joined(first, "Ada again")],
        ))
        .await
        .unwrap_err();
    assert!(matches!(error, StoreError::ProjectionRejected(_)));

    record.refuse_next_append_before_commit_for_test("join:rollback");
    let second = Id::new();
    assert!(
        projected
            .append(AppendRequest::new(
                Id::new(),
                "join:rollback".to_owned(),
                vec![joined(second, "Grace")],
            ))
            .await
            .is_err()
    );

    assert_eq!(record.last_seq().await.unwrap(), before_seq);
    assert_eq!(projected.seq(), before_seq);
    assert_eq!(projected.wakeup(), before_wakeup);
    assert_eq!(
        serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap(),
        before_state
    );
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn drain_rejects_an_admitted_append_still_waiting_for_the_write_lock() {
    let (_directory, record, projected) = sqlite_store().await;
    let write_lock = projected.write_lock_for_test().lock_owned().await;
    let pending = projected.append(AppendRequest::new(
        Id::new(),
        "join:queued".to_owned(),
        vec![joined(Id::new(), "Ada")],
    ));
    projected.close_gate_for_test();
    drop(write_lock);
    projected.drain().await;

    assert!(matches!(pending.await, Err(StoreError::Closed)));
    assert_eq!(record.last_seq().await.unwrap(), Seq::ZERO);
    assert_eq!(projected.seq(), Seq::ZERO);
}

#[tokio::test]
async fn rollback_leaves_confirmations_continuations_and_vault_values_untouched() {
    let (_directory, record, projected) = sqlite_store().await;
    let first = Id::new();
    let confirmed = Id::new();
    projected
        .append(
            AppendRequest::new(
                confirmed,
                "join:first".to_owned(),
                vec![joined(first, "Ada")],
            )
            .with_result(json!({"version": 1})),
        )
        .await
        .unwrap();
    let run = Id::new();
    let entry = Id::new();
    let request = AppendRequest::new(
        Id::new(),
        "rollback:all".to_owned(),
        vec![joined(Id::new(), "Grace")],
    )
    .with_confirmation(confirmed, json!({"version": 2}))
    .with_continuation(ContinuationWrite {
        run,
        step: 3,
        continuation: Some(neha::Continuation {
            protocol: "openai".to_owned(),
            provider: "provider".to_owned(),
            model: "model".to_owned(),
            state: json!({"step": 3}),
        }),
    })
    .with_vault_writes(vec![VaultValueWrite::Upsert {
        entry,
        owner: first,
        sealed: Id::new(),
        ciphertext: vec![1, 2, 3],
    }]);
    record.refuse_next_append_before_commit_for_test("rollback:all");

    assert!(projected.append(request).await.is_err());
    assert_eq!(
        record.command(confirmed).await.unwrap().unwrap().result,
        Some(json!({"version": 1}))
    );
    assert!(record.continuation(run, 3).await.unwrap().is_none());
    assert!(record.vault_values_for(&[entry]).await.unwrap().is_empty());
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
    assert_eq!(
        projected.shared_state().read().unwrap().user_order,
        vec![first]
    );
}

#[tokio::test]
async fn concurrent_appends_keep_sequence_apply_and_publish_order() {
    let (_directory, record, projected) = sqlite_store().await;
    let mut events = publisher(&projected);
    let mut tasks = Vec::new();
    for index in 0..16 {
        let projected = Arc::clone(&projected);
        tasks.push(tokio::spawn(async move {
            let user = Id::new();
            let appended = projected
                .append(AppendRequest::new(
                    Id::new(),
                    format!("join:{index}"),
                    vec![joined(user, &format!("User {index}"))],
                ))
                .await
                .unwrap();
            (appended.events[0].seq, user)
        }));
    }
    let mut appended = Vec::new();
    for task in tasks {
        appended.push(task.await.unwrap());
    }
    appended.sort_by_key(|(seq, _)| *seq);
    assert_eq!(
        appended.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
        (1..=16)
            .map(|seq| Seq::from_i64(seq).unwrap())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        projected.shared_state().read().unwrap().user_order,
        appended.iter().map(|(_, user)| *user).collect::<Vec<_>>()
    );
    for (seq, _) in appended {
        assert_eq!(events.recv().await.unwrap().seq, seq);
    }
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(16).unwrap());
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn concurrent_readers_block_the_append_writer_until_released() {
    let (_directory, _record, projected) = sqlite_store().await;
    let shared = projected.shared_state();
    let reader_count = 4;
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let release = Arc::new(std::sync::Barrier::new(reader_count + 1));
    let mut readers = Vec::new();
    for _ in 0..reader_count {
        let shared = shared.clone();
        let ready_tx = ready_tx.clone();
        let release = Arc::clone(&release);
        readers.push(std::thread::spawn(move || {
            let state = shared.read().unwrap();
            ready_tx.send(()).unwrap();
            release.wait();
            assert!(state.users.is_empty());
        }));
    }
    drop(ready_tx);
    for _ in 0..reader_count {
        ready_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
    }
    assert!(
        shared.write_is_held(),
        "reader guards must block Hot State writes"
    );

    let (reached_tx, mut reached_rx) = tokio::sync::mpsc::unbounded_channel();
    let release_writer = Arc::new(tokio::sync::Barrier::new(2));
    projected.pause_before_state_write_for_test(reached_tx, Arc::clone(&release_writer));

    let writer = tokio::spawn({
        let projected = Arc::clone(&projected);
        async move {
            let user = Id::new();
            projected
                .append(AppendRequest::new(
                    Id::new(),
                    "join:concurrent-readers".to_owned(),
                    vec![joined(user, "Ada")],
                ))
                .await
                .unwrap();
            user
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), reached_rx.recv())
        .await
        .expect("writer did not reach the Hot State write boundary")
        .expect("writer closed the write-boundary signal");
    assert!(
        !writer.is_finished(),
        "writer must wait while readers still hold the Hot State"
    );
    release.wait();
    assert!(
        !writer.is_finished(),
        "writer must remain paused until the test releases it"
    );
    release_writer.wait().await;
    let user = tokio::time::timeout(std::time::Duration::from_secs(5), writer)
        .await
        .expect("writer did not finish after readers released the Hot State")
        .unwrap();
    for reader in readers {
        reader.join().unwrap();
    }
    assert_eq!(
        projected.shared_state().read().unwrap().user_order,
        vec![user]
    );
}

#[tokio::test]
async fn cancelling_the_caller_does_not_cancel_the_owned_commit() {
    let (_directory, record, projected) = sqlite_store().await;
    let mut events = publisher(&projected);
    let user = Id::new();
    drop(projected.append(AppendRequest::new(
        Id::new(),
        "join:cancelled-caller".to_owned(),
        vec![joined(user, "Ada")],
    )));

    projected.wait_for_in_flight().await;
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
    assert_eq!(
        projected.shared_state().read().unwrap().user_order,
        vec![user]
    );
    assert_eq!(events.recv().await.unwrap().seq, Seq::from_i64(1).unwrap());
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn automation_wakeup_from_the_plan_matches_the_full_state() {
    let (_directory, record, _projected) = sqlite_store().await;
    drop(_projected);
    let user = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let work = Id::new();
    let mut base = State::default();
    base.users.insert(
        user,
        UserView {
            id: user,
            display_name: "Ada".to_owned(),
            role: neha::role::Role::Member,
            authenticator: false,
        },
    );
    base.bots.insert(
        bot,
        BotView {
            working_dir: None,
            description: None,
            id: bot,
            owner: user,
            owner_memory_count: None,
            uses_personal_model: None,
            access: neha::record::BotAccess::OwnerOnly,
            manage_bots: false,
            name: "Scout".to_owned(),
            computer: Id::new(),
            chat,
            starter_prompts: Vec::new(),
            created: Timestamp::UNIX_EPOCH,
            full_access: false,
            grants: Vec::new(),
            read_grants: Vec::new(),
            thinking: None,
            model: None,
            model_name: None,
            skills: Vec::new(),
            mcps: Vec::new(),
            mcp_bot_credentials: Vec::new(),
            picture: None,
            response_mode: neha::surface::BotResponseMode::Mentions,
            usage: Default::default(),
            instructions: None,
            computer_access: Default::default(),
            granted_computers: Vec::new(),
        },
    );
    base.chats.insert(
        chat,
        ChatView {
            id: chat,
            owner: user,
            bot,
            status: neha_record::state::ChatStatus::Idle,
            active_run: None,
            plan: None,
            work_plan_summary: None,
            work_plan: None,
            waiting: None,
            background: None,
            last_message_preview: None,
        },
    );
    let projected = ProjectedStore::from_state_with_clock(
        record.backend(),
        base.clone(),
        Seq::ZERO,
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .unwrap();
    let now = Timestamp::UNIX_EPOCH;
    let due = Timestamp::from_microseconds(now.as_microseconds() + 86_400_000_000).unwrap();
    let added = AutomationAdded {
        work,
        bot,
        conversation: chat,
        creator: user,
        name: "daily".to_owned(),
        trigger: AutomationTrigger::Schedule(neha::record::AutomationSchedule {
            at: Some(due),
            ..Default::default()
        }),
        prompt: "do the work".to_owned(),
        time_zone: "UTC".to_owned(),
    };
    let appended = projected
        .append(
            AppendRequest::new(
                Id::new(),
                "standing:add".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        serde_json::to_value(added).unwrap(),
                    )
                    .acting(user),
                ],
            )
            .with_at(now),
        )
        .await
        .unwrap();
    let mut direct = base;
    for event in &appended.events {
        direct.apply(event).unwrap();
    }
    assert_eq!(*projected.shared_state().read().unwrap(), direct);
    assert_eq!(
        projected.wakeup().next_wakeup_at(&direct, now),
        neha_record::state::schedule::next_wakeup_at(&direct, now)
    );
    assert_eq!(projected.wakeup().next_wakeup_at(&direct, now), Some(due));
}

#[tokio::test]
async fn entities_only_open_keeps_cold_history_out_of_hot_state_and_serves_cold_read_writes() {
    let (_directory, record, projected) = sqlite_store().await;
    let owner = Id::new();
    let member = Id::new();
    let outsider = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let dm = Id::new();
    let group = Id::new();
    let root_msg = Id::new();
    let reply_msg = Id::new();
    let finished_run = Id::new();
    let active_run = Id::new();
    let active_msg = Id::new();
    let page = Id::new();

    let (internal_tx, _) = tokio::sync::broadcast::channel(64);
    let routings: PublishedRoutings = Arc::default();
    projected.set_publisher(Arc::new(TestPublisher {
        internal: internal_tx,
        routings: Arc::clone(&routings),
    }));

    // 1. Seed users, bot, group, root message, and a Run that finishes.
    let t1 = Timestamp::from_microseconds(1_000_000).unwrap();
    let appended = projected
        .append(
            AppendRequest::new(
                Id::new(),
                "2c4b:seed".to_owned(),
                vec![
                    joined(owner, "Owner"),
                    joined(member, "Member"),
                    joined(outsider, "Outsider"),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "name": "Laptop",
                            "kind": "local",
                            "workspace": "/tmp/ws",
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
                            "chat": dm,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({
                            "group": group,
                            "owner": owner,
                            "name": "Team",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner),
                        json!({
                            "group": group,
                            "member": { "kind": "user", "id": member },
                            "added_by": owner,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner),
                        json!({
                            "group": group,
                            "member": { "kind": "bot", "id": bot },
                            "added_by": owner,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({
                            "message": root_msg,
                            "chat": group,
                            "text": "root topic",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": finished_run,
                            "chat": group,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root_msg,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": finished_run,
                            "chat": group,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root_msg,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": finished_run,
                            "status": "succeeded",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::PageCreated,
                        Author::Bot(bot),
                        json!({
                            "page": page,
                            "owner": owner,
                            "bot": bot,
                            "source_chat": group,
                            "title": "Draft",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::PageSaved,
                        Author::Bot(bot),
                        json!({
                            "page": page,
                            "version": 1,
                            "sha256": "0".repeat(64),
                            "size": 10,
                            "media_type": "text/html",
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(t1),
        )
        .await
        .unwrap();

    // CommitRoutingMeta retains routing for the evicted terminal Run so
    // live WS fanout can deliver RunFinished to group members without
    // falling back to a Space-wide broadcast to non-members.
    let finish_seq = appended
        .events
        .iter()
        .find(|event| event.kind == EventKind::RunFinished)
        .unwrap()
        .seq;
    {
        let recorded = routings.lock().unwrap();
        let meta = recorded
            .iter()
            .find(|(seqs, _)| seqs.contains(&finish_seq))
            .and_then(|(_, meta)| meta.as_ref())
            .expect("commit must publish CommitRoutingMeta for the evicted terminal Run");
        let run_meta = meta
            .runs
            .get(&finished_run)
            .expect("CommitRoutingMeta must retain routing for the evicted terminal Run");
        assert_eq!(run_meta.chat, group);
        assert_eq!(run_meta.acting, owner);
    }

    // The reducer moved the cold collections and terminal Run out of Hot state immediately.
    {
        let shared = projected.shared_state();
        let hot = shared.read().unwrap();
        assert!(!hot.runs.contains_key(&finished_run));
    }
    assert!(
        projected.reader().page_by_id(page).await.unwrap().is_some(),
        "evicted Page stays readable via SQL pages"
    );

    // 2. Subsequent writes over evicted Hot state succeed via SQL ColdReadBatch:
    //    reply to the evicted root message, update and delete the evicted Page,
    //    and start an active Run whose last_activity must survive cold reopen.
    let t2 = Timestamp::from_microseconds(2_000_000).unwrap();
    projected
        .append(
            AppendRequest::new(
                Id::new(),
                "2c4b:cold-read-writes".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(member),
                        json!({
                            "message": reply_msg,
                            "chat": group,
                            "text": "threaded reply",
                            "reply_to": root_msg,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::PageSaved,
                        Author::Bot(bot),
                        json!({
                            "page": page,
                            "version": 2,
                            "sha256": "1".repeat(64),
                            "size": 12,
                            "media_type": "text/html",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::PageDeleted,
                        Author::User(owner),
                        json!({
                            "page": page,
                            "access": neha::record::PageAccess::Group,
                            "source_chat": group,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({
                            "message": active_msg,
                            "chat": group,
                            "text": "active prompt",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": active_run,
                            "chat": group,
                            "bot": bot,
                            "command": Id::new(),
                            "message": active_msg,
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(t2),
        )
        .await
        .unwrap();

    assert!(projected.reader().page_by_id(page).await.unwrap().is_none());
    let threads = projected.reader().threads_for_group(group).await.unwrap();
    assert_eq!(threads.len(), 2);
    let root_thread = threads
        .iter()
        .find(|snapshot| snapshot.thread.id == root_msg)
        .expect("replied root message thread exists");
    assert_eq!(root_thread.thread.reply_count, 1);

    // 3. Cold reopen hydrates Hot control state from space_entities only,
    //    leaves cold collections out of Hot state, and matches full event replay parity.
    drop(projected);
    let reopened = record.open_projected().await.unwrap();
    let hydrated = reopened.shared_state().read().unwrap().clone();
    assert!(!hydrated.runs.contains_key(&finished_run));
    assert!(hydrated.runs.contains_key(&active_run));
    assert_eq!(hydrated.run_activity.get(&active_run), Some(&t2));

    let mut replayed = neha_record::state::ReplayState::default();
    record.replay(&mut replayed).await.unwrap();
    neha_record::entities::verify_hot_state_parity(&hydrated, &replayed).unwrap();
}

#[tokio::test]
async fn event_fact_reads_survive_event_pruning_on_sqlite() {
    let (directory, record, projected) = sqlite_store().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let root_msg = Id::new();
    let task = Id::new();
    let work = Id::new();
    let run = Id::new();
    let check_run = Id::new();
    let other_run = Id::new();
    let old = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    let scheduled_at = Timestamp::from_microseconds(old.as_microseconds() + 1_000_000).unwrap();
    let later_at =
        Timestamp::from_microseconds(old.as_microseconds() + 30 * 86_400 * 1_000_000).unwrap();

    let appended = projected
        .append(
            AppendRequest::new(
                Id::new(),
                "event-facts:seed",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/ws"}),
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
                        json!({"group": group, "name": "Ops", "owner": owner}),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner),
                        json!({"group": group, "member": {"kind": "bot", "id": bot}, "added_by": owner}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": root_msg, "chat": group, "text": "group root"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({
                            "task": task,
                            "group": group,
                            "root_message": root_msg,
                            "owner": owner,
                            "state": "ready",
                            "origin_message": root_msg,
                            "external_taint": true,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "bot": bot,
                            "conversation": group,
                            "creator": owner,
                            "name": "Daily",
                            "trigger": {"kind": "schedule", "every_seconds": 300},
                            "prompt": "check",
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": group,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root_msg,
                            "origin": "automation",
                            "automation": work,
                            "quiet": false,
                            "locale": "zh-CN",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": check_run,
                            "chat": group,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root_msg,
                            "origin": "automation",
                            "automation": work,
                            "quiet": true,
                            "automation_scheduled_at": scheduled_at,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": check_run,
                            "chat": group,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root_msg,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": check_run,
                            "status": "succeeded",
                            "reply": null,
                            "usage": null,
                            "error": null,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": other_run,
                            "chat": group,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root_msg,
                            "origin": "user",
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(old),
        )
        .await
        .unwrap();
    let run_queued_seq = appended
        .events
        .iter()
        .find(|event| {
            event.kind == EventKind::RunQueued && event.data.get("run") == Some(&json!(run))
        })
        .expect("the automation Run's queuing event")
        .seq;
    projected
        .append(
            AppendRequest::new(
                Id::new(),
                "event-facts:tail",
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": Id::new(), "chat": group, "text": "later"}),
                )],
            )
            .with_at(later_at),
        )
        .await
        .unwrap();

    let pruned = projected.prune_events(7, 1, later_at).await.unwrap();
    assert!(
        pruned.deleted_events > 0,
        "retention pruning must delete the older fact events"
    );

    let reader = projected.reader();
    assert_eq!(
        reader.task_created_origin(task).await.unwrap(),
        Some(neha_record::store::TaskCreatedOrigin {
            origin_message: Some(root_msg),
            external_taint: true,
        }),
        "Task origin facts survive pruning"
    );
    assert_eq!(
        reader.last_run_locale(group, owner).await.unwrap(),
        Some("zh-CN".to_owned()),
        "the Run locale survives pruning"
    );
    assert_eq!(
        reader
            .run_origin_automation(run, run_queued_seq)
            .await
            .unwrap(),
        Some(work),
        "the Schedule Automation lineage survives pruning"
    );
    assert_eq!(
        reader
            .run_origin_automation(other_run, Seq::ZERO)
            .await
            .unwrap(),
        None,
        "an ordinary User Run inherits no Schedule Automation"
    );
    let since = Timestamp::from_microseconds(old.as_microseconds() - 1_000_000).unwrap();
    let until = Timestamp::from_microseconds(old.as_microseconds() + 1_000_000).unwrap();
    assert_eq!(
        reader
            .automation_admissions_in_window(since, until, None)
            .await
            .unwrap(),
        1,
        "the quiet check's queued_at window survives pruning"
    );
    assert_eq!(
        reader
            .automation_admissions_in_window(since, until, Some(check_run))
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        record
            .reader()
            .run_snapshot(check_run)
            .await
            .unwrap()
            .unwrap()
            .run
            .finished_at,
        Some(old),
        "the terminal Run's finished_at survives pruning"
    );

    // A missing fact reads as failed closed / absent: the finish fallback is
    // gone, and a Task row whose taint fact was never materialized is tainted.
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        sqlite_db_path(directory.path()).display()
    ))
    .await
    .unwrap();
    sqlx::query("UPDATE runs SET finished_at = NULL WHERE run_id = ?")
        .bind(check_run.to_string())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE tasks SET external_taint = NULL, origin_message_id = NULL WHERE task_id = ?",
    )
    .bind(task.to_string())
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    assert_eq!(
        record
            .reader()
            .run_snapshot(check_run)
            .await
            .unwrap()
            .unwrap()
            .run
            .finished_at,
        None,
        "a NULL finished_at does not fall back to the RunFinished event"
    );
    assert_eq!(
        reader.task_created_origin(task).await.unwrap(),
        Some(neha_record::store::TaskCreatedOrigin {
            origin_message: None,
            external_taint: true,
        }),
        "a NULL external_taint fails closed as tainted"
    );
}

#[tokio::test]
async fn watcher_escalation_transfers_quota_slot_after_quiet_check_eviction() {
    let (_directory, record, projected) = sqlite_store().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let work = Id::new();
    let check_run = Id::new();
    let check_msg = Id::new();
    let escalated_run = Id::new();
    let scheduled_at = Timestamp::from_microseconds(1_000_000).unwrap();
    let t1 = Timestamp::from_microseconds(2_000_000).unwrap();
    let t2 = Timestamp::from_microseconds(3_000_000).unwrap();

    let added = AutomationAdded {
        work,
        bot,
        conversation: chat,
        creator: owner,
        name: "watcher".to_owned(),
        trigger: AutomationTrigger::Watch(neha::record::AutomationWatch {
            command: "echo ok".to_owned(),
            every_seconds: 300,
        }),
        prompt: "report change".to_owned(),
        time_zone: "UTC".to_owned(),
    };
    projected
        .append(
            AppendRequest::new(
                Id::new(),
                "watcher:check".to_owned(),
                vec![
                    joined(owner, "Ada"),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "name": "Laptop",
                            "kind": "local",
                            "workspace": "/tmp/ws",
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
                        json!({
                            "chat": chat,
                            "owner": owner,
                            "bot": bot,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        serde_json::to_value(added).unwrap(),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": check_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": check_msg,
                            "origin": "automation",
                            "automation": work,
                            "quiet": true,
                            "automation_scheduled_at": scheduled_at,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": check_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": check_msg,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": check_run,
                            "status": "succeeded",
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(t1),
        )
        .await
        .unwrap();

    // The finished quiet check was evicted from Hot runs, while SQL standing
    // admissions count the unfired quiet check once (and excluding it frees
    // the slot for escalation).
    let window_start =
        Timestamp::from_microseconds(t1.as_microseconds().saturating_sub(60 * 60 * 1_000_000))
            .unwrap();
    {
        let shared = projected.shared_state();
        let hot = shared.read().unwrap();
        assert!(!hot.runs.contains_key(&check_run));
    }
    assert_eq!(
        projected
            .record()
            .reader()
            .automation_admissions_in_window(window_start, t1, None)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        projected
            .record()
            .reader()
            .automation_admissions_in_window(window_start, t1, Some(check_run))
            .await
            .unwrap(),
        0
    );

    // Watcher escalation queues the non-quiet Run and writes AutomationFired
    // for the same (work, scheduled_at) after check eviction; SQL standing
    // admissions must count the occurrence once rather than double-counting it.
    projected
        .append(
            AppendRequest::new(
                Id::new(),
                "watcher:escalate".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": escalated_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": check_msg,
                            "origin": "automation",
                            "automation": work,
                            "quiet": false,
                            "automation_scheduled_at": scheduled_at,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::AutomationFired,
                        Author::Bot(bot),
                        serde_json::to_value(neha::record::AutomationFired {
                            work,
                            scheduled_at,
                            manual: false,
                            outcome: neha::record::AutomationOutcome::Started {
                                run: escalated_run,
                                check: Some(check_run),
                            },
                        })
                        .unwrap(),
                    )
                    .acting(owner),
                ],
            )
            .with_at(t2),
        )
        .await
        .unwrap();

    assert_eq!(
        projected
            .record()
            .reader()
            .automation_admissions_in_window(window_start, t2, None)
            .await
            .unwrap(),
        1,
        "Watcher escalation must reuse the quiet check's admission slot"
    );

    drop(projected);
    let reopened = record.open_projected().await.unwrap();
    let hydrated = reopened.shared_state().read().unwrap().clone();
    let mut replayed = neha_record::state::ReplayState::default();
    record.replay(&mut replayed).await.unwrap();
    neha_record::entities::verify_hot_state_parity(&hydrated, &replayed).unwrap();
    assert_eq!(
        reopened
            .record()
            .reader()
            .automation_admissions_in_window(window_start, t2, None)
            .await
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn a_drain_checkpoint_reports_unfinished_run_work() {
    let (_directory, _record, projected) = sqlite_store().await;
    let run = Id::new();
    let view: neha_record::state::RunView = serde_json::from_value(json!({
        "id": run,
        "chat": Id::new(),
        "bot": Id::new(),
        "acting": Id::new(),
        "command": Id::new(),
        "message": Id::new(),
        "seq": "1",
        "status": "running",
        "reply": null,
        "usage": null,
        "error": null,
        "approval": null,
        "vault_request": null,
        "question": null,
        "cwd": null,
        "cwd_writable": false,
        "once_grant": null,
        "steps": [],
        "actions": [],
        "plan": [],
    }))
    .unwrap();
    projected
        .shared_state()
        .write()
        .unwrap()
        .runs
        .insert(run, view);

    assert!(
        projected.checkpoint_for_drain().await.unwrap(),
        "an unfinished Run must be reported so the old owner fires its wake"
    );
}

#[tokio::test]
async fn an_idle_drain_checkpoint_reports_no_unfinished_work() {
    let (_directory, _record, projected) = sqlite_store().await;

    assert!(
        !projected.checkpoint_for_drain().await.unwrap(),
        "nothing is unfinished, so no due-now wakeup is written"
    );
}

#[tokio::test]
async fn a_drain_checkpoint_detects_an_evicted_undelivered_subagent_in_runs() {
    let (_directory, _record, projected) = sqlite_store().await;
    let (owner, computer, bot, chat, message, child_run, subagent) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    let t0 = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    projected
        .append(
            AppendRequest::new(
                Id::new(),
                "subagent:undelivered".to_owned(),
                vec![
                    joined(owner, "Ada"),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/subagent"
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
                            "chat": chat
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
                        json!({
                            "message": message,
                            "chat": chat,
                            "text": "delegate"
                        }),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": child_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": message,
                            "subagent": subagent,
                            "subagent_title": "Worker",
                            "input": "investigate"
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": child_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": message
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": child_run,
                            "status": "succeeded",
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(t0),
        )
        .await
        .unwrap();

    // `RunFinished` moved the terminal Subagent Run out of Hot `state.runs`
    // into the cold snapshot, so Hot State alone does not hold it anymore.
    assert!(
        !projected
            .shared_state()
            .read()
            .unwrap()
            .runs
            .contains_key(&child_run),
        "RunFinished removes terminal Subagent Runs from Hot state"
    );
    assert!(
        projected.checkpoint_for_drain().await.unwrap(),
        "checkpoint_for_drain must still detect the undelivered Subagent via runs"
    );
}

#[tokio::test]
async fn long_run_persists_run_actions_and_hydrates_active_screenshot_generations() {
    let (directory, record, projected) = sqlite_store().await;
    let (owner, computer, bot, chat, message, run) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    projected
        .append(AppendRequest::new(
            Id::new(),
            "long-run:setup".to_owned(),
            vec![
                joined(owner, "Ada"),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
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
                    json!({"message": message, "chat": chat, "text": "go"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": message,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": message,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();

    // Execute 99 finished shell steps plus an in-flight 100th screenshot step
    // on one active Run; `run_actions` persists every action and the in-flight
    // screenshot's `screenshot_generation` while legacy `runs.actions_json` is
    // absent in schema 54.
    for step in 1_u32..=99 {
        let action = Id::new();
        projected
            .append(AppendRequest::new(
                Id::new(),
                format!("long-run:step-{step}"),
                vec![
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "step": step,
                            "action": action,
                            "tool": "shell",
                            "arguments": {"command": format!("echo {step}")},
                            "computer": computer,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "step": step,
                            "action": action,
                            "tool": "shell",
                            "status": "succeeded",
                            "output": format!("step {step}"),
                            "truncated": false,
                            "omitted_bytes": 0,
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
    }
    let screen_action = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "long-run:step-100-screen".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 100,
                        "action": screen_action,
                        "tool": neha::tool::SCREENSHOT,
                        "arguments": {},
                        "computer": computer,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();

    let db_path = sqlite_db_path(directory.path());
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .unwrap();
    let has_actions_json: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pragma_table_info('runs') WHERE name = 'actions_json'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        has_actions_json, 0,
        "schema 54 runs table must not carry retired actions_json column"
    );
    let action_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM run_actions WHERE run_id = ?")
        .bind(run.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(action_count, 100);
    let stored_gen: Option<i64> =
        sqlx::query_scalar("SELECT screenshot_generation FROM run_actions WHERE action_id = ?")
            .bind(screen_action.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        stored_gen.is_some(),
        "active screen action must persist screenshot_generation in run_actions"
    );

    // Cold reopen hydrates all 100 actions + screenshot_generations from
    // `run_actions` and matches full replay identically.
    drop(projected);
    let reopened = record.open_projected().await.unwrap();
    let hydrated = reopened.shared_state().read().unwrap().clone();
    let mut replayed = neha_record::state::ReplayState::default();
    record.replay(&mut replayed).await.unwrap();
    neha_record::entities::verify_hot_state_parity(&hydrated, &replayed).unwrap();
    assert_eq!(hydrated.runs[&run].actions.len(), 100);
    assert_eq!(
        hydrated.screenshot_generations.get(&screen_action),
        replayed.screenshot_generations.get(&screen_action)
    );
    assert!(hydrated.screenshot_generations.contains_key(&screen_action));

    // Finishing the Run clears `run_actions.screenshot_generation` to NULL.
    reopened
        .append(AppendRequest::new(
            Id::new(),
            "long-run:finish".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": run, "status": "succeeded"}),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    let remaining_gens: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM run_actions \
         WHERE run_id = ? AND screenshot_generation IS NOT NULL",
    )
    .bind(run.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        remaining_gens, 0,
        "RunFinished must clear run_actions.screenshot_generation"
    );
    // Point-reading the terminal Run via RunSnapshot still reconstructs all 100 actions.
    let snapshot = record.reader().run_snapshot(run).await.unwrap().unwrap();
    assert_eq!(snapshot.run.actions.len(), 100);
    // The bounded trace read returns only the newest actions, chronologically.
    let trace = record.reader().run_trace(run, 10).await.unwrap().unwrap();
    assert_eq!(trace.run.actions.len(), 10);
    assert_eq!(trace.run.actions.first().unwrap().step, 91);
    assert_eq!(trace.run.actions.last().unwrap().step, 100);
    assert!(
        record
            .reader()
            .run_trace(run, 0)
            .await
            .unwrap()
            .unwrap()
            .run
            .actions
            .is_empty()
    );
    let traces = record
        .reader()
        .run_traces(&[run, Id::new()], 10)
        .await
        .unwrap();
    assert_eq!(traces.runs.len(), 1, "unknown Run ids are ignored");
    assert_eq!(traces.runs[0].run.id, run);
    assert_eq!(traces.runs[0].run.actions.len(), 10);
    assert_eq!(traces.runs[0].run.actions.first().unwrap().step, 91);
    assert_eq!(traces.runs[0].run.actions.last().unwrap().step, 100);
    assert!(
        record.reader().run_traces(&[run], 0).await.unwrap().runs[0]
            .run
            .actions
            .is_empty()
    );
    pool.close().await;
}

#[tokio::test]
async fn a_used_bot_folder_stays_reserved_across_a_cold_open() {
    let (directory, _record, projected) = sqlite_store().await;
    let (owner, computer, bot, chat) = (Id::new(), Id::new(), Id::new(), Id::new());
    projected
        .append(AppendRequest::new(
            Id::new(),
            "tombstone:setup".to_owned(),
            vec![
                joined(owner, "Ada"),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer": computer, "owner": owner, "kind": "local",
                           "workspace": "/tmp/space", "name": "Laptop", "sharing": "shared"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer,
                           "chat": chat, "workspace_dir": "Scout"}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
            ],
        ))
        .await
        .unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "tombstone:delete".to_owned(),
            vec![EventDraft::new(
                EventKind::BotDeleted,
                Author::User(owner),
                json!({"bot": bot, "deleted_by": owner, "groups": []}),
            )],
        ))
        .await
        .unwrap();
    let url = format!("sqlite://{}", sqlite_db_path(directory.path()).display());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let read = |pool: sqlx::SqlitePool| async move {
        sqlx::query_as::<_, (String, String, Option<String>)>(
            "SELECT computer_id, folder_name, owner_bot_id \
             FROM bot_workspace_dir_reservations ORDER BY computer_id, folder_name",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let before = read(pool.clone()).await;
    assert_eq!(
        before,
        vec![(
            computer.to_string(),
            "scout".to_owned(),
            Some(bot.to_string())
        )],
        "the deleted Bot's folder stays reserved in the schema 70 table"
    );
    assert_eq!(
        meta_value(&pool, "used_bot_workspace_dirs").await,
        None,
        "SQLite writes no legacy folder meta"
    );
    drop(projected);
    let db = sqlite_db_path(directory.path());
    let record = Arc::new(Store::open_fast_for_test(&db).await.unwrap());
    let reopened = record.open_projected().await.unwrap();
    let after = read(pool).await;
    assert_eq!(
        after, before,
        "a cold open keeps the tombstone for the Bot's folder"
    );
    drop(reopened);
}

/// Incremental appends project `page_public_links` exactly as a seq0 rebuild
/// does: an enable replaces the Page's link, a late revoke of a replaced token
/// leaves the current link alone, events of one batch coalesce in record order,
/// a deleted Page and a deleted Bot take their links with them, and a rebuild
/// lands on the same rows.
#[tokio::test]
async fn page_public_links_follow_incremental_appends_cascades_and_a_rebuild() {
    let (_directory, record, projected) = sqlite_store().await;
    let owner = Id::new();
    let member = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let page = Id::new();
    let other_page = Id::new();
    let token = |digit: char| digit.to_string().repeat(64);
    let enabled = |page: Id, token_hash: &str, author: Id| {
        EventDraft::new(
            EventKind::PagePublicLinkEnabled,
            Author::User(author),
            json!({"page": page, "token_hash": token_hash}),
        )
    };
    let revoked = |page: Id, token_hash: &str, author: Id| {
        EventDraft::new(
            EventKind::PagePublicLinkRevoked,
            Author::User(author),
            json!({"page": page, "token_hash": token_hash}),
        )
    };
    let append = |projected: &ProjectedStore,
                  command: &str,
                  drafts: Vec<EventDraft>,
                  at: Option<Timestamp>| {
        let mut request = AppendRequest::new(Id::new(), command, drafts);
        if let Some(at) = at {
            request = request.with_at(at);
        }
        projected.append(request)
    };
    append(
        &projected,
        "links:seed",
        vec![
            joined(owner, "Ada"),
            joined(member, "Grace"),
            EventDraft::new(
                EventKind::GroupCreated,
                Author::User(owner),
                json!({"group": group, "owner": owner, "name": "Links"}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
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
                    "chat": group,
                }),
            ),
            EventDraft::new(
                EventKind::PageCreated,
                Author::Bot(bot),
                json!({
                    "page": page,
                    "owner": owner,
                    "bot": bot,
                    "source_chat": group,
                    "title": "Report",
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::PageCreated,
                Author::Bot(bot),
                json!({
                    "page": other_page,
                    "owner": member,
                    "bot": bot,
                    "source_chat": group,
                    "title": "Draft",
                }),
            )
            .acting(member),
        ],
        None,
    )
    .await
    .unwrap();
    let reader = projected.reader();
    assert!(
        reader.page_public_link(page).await.unwrap().is_none(),
        "a Page starts without a public link"
    );
    let expected = |token_hash: &str, enabled_at: Timestamp, seq: i64| {
        Some(neha_record::store::PagePublicLinkRow {
            page,
            token_hash: token_hash.to_owned(),
            enabled_at,
            seq: Seq::from_i64(seq).unwrap(),
        })
    };

    // 1. An enable writes the link with the event's time and cursor.
    let first_at = Timestamp::from_microseconds(1_000_000_000).unwrap();
    append(
        &projected,
        "links:enable",
        vec![enabled(page, &token('1'), owner)],
        Some(first_at),
    )
    .await
    .unwrap();
    assert_eq!(
        reader.page_public_link(page).await.unwrap(),
        expected(&token('1'), first_at, 8)
    );

    // 2. A second enable replaces the link, and a late revoke that names the
    //    replaced token leaves the current link alone.
    let second_at = Timestamp::from_microseconds(2_000_000_000).unwrap();
    append(
        &projected,
        "links:replace",
        vec![enabled(page, &token('2'), owner)],
        Some(second_at),
    )
    .await
    .unwrap();
    append(
        &projected,
        "links:late-revoke",
        vec![revoked(page, &token('1'), owner)],
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        reader.page_public_link(page).await.unwrap(),
        expected(&token('2'), second_at, 9),
        "a late revoke of a replaced token keeps the current link"
    );

    // 3. Inside one batch a revoke of the current token followed by an enable
    //    leaves the enabled link, and an enable followed by a revoke of that
    //    same token leaves nothing (the stored link goes with it).
    append(
        &projected,
        "links:revoke-then-enable",
        vec![
            revoked(page, &token('2'), owner),
            enabled(page, &token('3'), owner),
        ],
        None,
    )
    .await
    .unwrap();
    let third = reader
        .page_public_link(page)
        .await
        .unwrap()
        .expect("the re-enabled link");
    assert_eq!(third.token_hash, token('3'));
    append(
        &projected,
        "links:enable-then-revoke",
        vec![
            enabled(page, &token('4'), owner),
            revoked(page, &token('4'), owner),
        ],
        None,
    )
    .await
    .unwrap();
    assert!(
        reader.page_public_link(page).await.unwrap().is_none(),
        "an enable and its revoke in one batch leave no link"
    );

    // 4. A revoke of the current token removes the stored link, and a revoke
    //    without any link is a harmless no-op.
    append(
        &projected,
        "links:enable-again",
        vec![enabled(page, &token('3'), owner)],
        None,
    )
    .await
    .unwrap();
    assert!(reader.page_public_link(page).await.unwrap().is_some());
    append(
        &projected,
        "links:revoke",
        vec![revoked(page, &token('3'), owner)],
        None,
    )
    .await
    .unwrap();
    assert!(reader.page_public_link(page).await.unwrap().is_none());
    append(
        &projected,
        "links:revoke-none",
        vec![revoked(page, &token('3'), owner)],
        None,
    )
    .await
    .unwrap();
    assert!(reader.page_public_link(page).await.unwrap().is_none());

    // 5. Both Pages hold a link, the listing names them, and deleting a Page
    //    removes its link with it.
    append(
        &projected,
        "links:two-pages",
        vec![
            enabled(page, &token('a'), owner),
            enabled(other_page, &token('b'), member),
        ],
        None,
    )
    .await
    .unwrap();
    let mut listed = reader.page_public_links().await.unwrap();
    listed.sort_by_key(|row| row.page);
    let mut pages = vec![other_page, page];
    pages.sort();
    assert_eq!(listed.iter().map(|row| row.page).collect::<Vec<_>>(), pages);
    append(
        &projected,
        "links:delete-page",
        vec![EventDraft::new(
            EventKind::PageDeleted,
            Author::User(owner),
            json!({"page": page, "access": {"kind": "group"}}),
        )],
        None,
    )
    .await
    .unwrap();
    assert!(
        reader.page_public_link(page).await.unwrap().is_none(),
        "a deleted Page takes its public link with it"
    );
    assert_eq!(reader.page_public_links().await.unwrap().len(), 1);

    // 6. Deleting the Bot cascades the Page it authored, and that Page's link
    //    goes with it.
    append(
        &projected,
        "links:delete-bot",
        vec![EventDraft::new(
            EventKind::BotDeleted,
            Author::User(owner),
            json!({"bot": bot, "deleted_by": owner, "groups": []}),
        )],
        None,
    )
    .await
    .unwrap();
    assert!(
        reader.page_by_id(other_page).await.unwrap().is_none(),
        "the Bot's writable Page is deleted with it"
    );
    assert!(
        reader.page_public_links().await.unwrap().is_empty(),
        "a Page a Bot cascade deletes takes its public link with it"
    );

    // 7. A seq0 rebuild lands on the same rows: no Page, no link.
    drop(projected);
    rebuild_sqlite_offline(&record).await;
    let rebuilt = record.open_projected().await.unwrap();
    assert!(
        rebuilt
            .reader()
            .page_public_links()
            .await
            .unwrap()
            .is_empty()
    );
}

/// Incremental appends project `bot_template_links` exactly as a seq0 rebuild
/// does: publish keeps an active publication time, update replaces the digest,
/// revoke leaves a tombstone, batch events coalesce in record order, deleting
/// the Bot removes the row, and a rebuild lands on the same row.
#[tokio::test]
async fn bot_template_links_follow_incremental_appends_cascades_and_a_rebuild() {
    let (_directory, record, projected) = sqlite_store().await;
    let owner = Id::new();
    let member = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let token = |digit: char| digit.to_string().repeat(64);
    let published = |token_hash: &str| {
        EventDraft::new(
            EventKind::BotTemplateLinkPublished,
            Author::User(owner),
            json!({"bot": bot, "token_hash": token_hash}),
        )
    };
    let revoked = || {
        EventDraft::new(
            EventKind::BotTemplateLinkRevoked,
            Author::User(owner),
            json!({"bot": bot}),
        )
    };
    let at = |seconds: i64| Timestamp::from_microseconds(seconds * 1_000_000).unwrap();
    let append = |command: &str, drafts: Vec<EventDraft>, at: Option<Timestamp>| {
        let mut request = AppendRequest::new(Id::new(), command, drafts);
        if let Some(at) = at {
            request = request.with_at(at);
        }
        request
    };

    projected
        .append(append(
            "template-links:seed",
            vec![
                joined(owner, "Ada"),
                joined(member, "Grace"),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Cart",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
            ],
            None,
        ))
        .await
        .unwrap();
    let reader = projected.reader();
    assert!(reader.bot_template_link(bot).await.unwrap().is_none());

    projected
        .append(append(
            "template-links:publish",
            vec![published(&token('1'))],
            Some(at(2)),
        ))
        .await
        .unwrap();
    let row = reader
        .bot_template_link(bot)
        .await
        .unwrap()
        .expect("the published link");
    assert_eq!(row.token_hash.as_deref(), Some(token('1').as_str()));
    assert_eq!(row.published_at, at(2));
    assert_eq!(row.updated_at, at(2));
    assert_eq!(row.revoked_at, None);

    projected
        .append(append(
            "template-links:update",
            vec![published(&token('2'))],
            Some(at(3)),
        ))
        .await
        .unwrap();
    let row = reader.bot_template_link(bot).await.unwrap().unwrap();
    assert_eq!(row.token_hash.as_deref(), Some(token('2').as_str()));
    assert_eq!(row.published_at, at(2), "an update keeps first publication");
    assert_eq!(row.updated_at, at(3));
    assert_eq!(row.revoked_at, None);

    projected
        .append(append(
            "template-links:revoke",
            vec![revoked()],
            Some(at(4)),
        ))
        .await
        .unwrap();
    let row = reader.bot_template_link(bot).await.unwrap().unwrap();
    assert_eq!(row.token_hash, None);
    assert_eq!(row.published_at, at(2), "a tombstone keeps publication");
    assert_eq!(row.updated_at, at(4));
    assert_eq!(row.revoked_at, Some(at(4)));

    // A publish then revoke in one batch leaves a tombstone at the batch's
    // publication time when the base row was already a tombstone.
    projected
        .append(append(
            "template-links:publish-revoke",
            vec![published(&token('3')), revoked()],
            Some(at(5)),
        ))
        .await
        .unwrap();
    let row = reader.bot_template_link(bot).await.unwrap().unwrap();
    assert_eq!(row.token_hash, None);
    assert_eq!(row.published_at, at(5));
    assert_eq!(row.revoked_at, Some(at(5)));

    // A revoke then publish in one batch starts a fresh publication time.
    projected
        .append(append(
            "template-links:revoke-publish",
            vec![revoked(), published(&token('4'))],
            Some(at(6)),
        ))
        .await
        .unwrap();
    let row = reader.bot_template_link(bot).await.unwrap().unwrap();
    assert_eq!(row.token_hash.as_deref(), Some(token('4').as_str()));
    assert_eq!(row.published_at, at(6));
    assert_eq!(row.updated_at, at(6));
    assert_eq!(row.revoked_at, None);

    // A seq0 rebuild lands on the same active row.
    drop(projected);
    rebuild_sqlite_offline(&record).await;
    let rebuilt = record.open_projected().await.unwrap();
    let reader = rebuilt.reader();
    assert_eq!(
        reader.bot_template_link(bot).await.unwrap(),
        Some(neha_record::store::BotTemplateLinkRow {
            bot,
            token_hash: Some(token('4')),
            published_at: at(6),
            updated_at: at(6),
            revoked_at: None,
            seq: Seq::from_i64(11).unwrap(),
        })
    );

    // Deleting the Bot removes its template link row.
    rebuilt
        .append(append(
            "template-links:delete-bot",
            vec![EventDraft::new(
                EventKind::BotDeleted,
                Author::User(owner),
                json!({"bot": bot, "deleted_by": owner, "groups": []}),
            )],
            Some(at(7)),
        ))
        .await
        .unwrap();
    assert!(reader.bot_template_link(bot).await.unwrap().is_none());
}

/// Incremental appends project `approval_exceptions` exactly as a seq0 rebuild
/// does: custom rules insert, toggle, and delete; the built-in payments rule
/// stores only its disabled override; UserRemoved deletes the User's rows; a
/// cold open hydrates the stored rows; and a rebuild lands on the same table.
#[tokio::test]
async fn approval_exceptions_follow_incremental_appends_cascades_and_a_rebuild() {
    let (_directory, record, projected) = sqlite_store().await;
    let owner = Id::new();
    let member = Id::new();
    let rule = "01890000-0000-7000-8000-0000000000e1";
    let member_rule = "01890000-0000-7000-8000-0000000000e2";
    let added = |user: Id, id: &str, effect: &str, text: &str, created_at: i64| {
        EventDraft::new(
            EventKind::ApprovalExceptionAdded,
            Author::User(user),
            json!({
                "user": user,
                "id": id,
                "effect": effect,
                "text": text,
                "enabled": true,
                "created_at": created_at,
            }),
        )
    };
    projected
        .append(AppendRequest::new(
            Id::new(),
            "exceptions:seed".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                joined(member, "Grace"),
                added(owner, rule, "ask", "Confirm transfers", 100),
                added(member, member_rule, "allow", "Skip local reads", 101),
            ],
        ))
        .await
        .unwrap();
    {
        let shared = projected.shared_state();
        let state = shared.read().unwrap();
        let rules = state.approval_exceptions_of(owner);
        assert_eq!(
            rules
                .iter()
                .map(|rule| rule.id.as_str())
                .collect::<Vec<_>>(),
            vec!["builtin:payments", rule]
        );
        assert!(
            rules[0].enabled,
            "the built-in payments rule starts enabled"
        );
        assert_eq!(rules[1].text, "Confirm transfers");
        assert_eq!(rules[1].created_at, 100);
    }

    projected
        .append(AppendRequest::new(
            Id::new(),
            "exceptions:toggle".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::ApprovalExceptionToggled,
                    Author::User(owner),
                    json!({"user": owner, "id": "builtin:payments", "enabled": false}),
                ),
                EventDraft::new(
                    EventKind::ApprovalExceptionToggled,
                    Author::User(owner),
                    json!({"user": owner, "id": rule, "enabled": false}),
                ),
            ],
        ))
        .await
        .unwrap();
    {
        let shared = projected.shared_state();
        let state = shared.read().unwrap();
        let rules = state.approval_exceptions_of(owner);
        assert_eq!(rules.len(), 2);
        assert!(
            !rules[0].enabled,
            "turning off the built-in payments rule stores its disabled override"
        );
        assert_eq!(rules[0].text, "");
        assert_eq!(rules[0].created_at, 0);
        assert!(!rules[1].enabled, "toggling a custom rule updates its flag");
        assert_eq!(
            state.approval_exceptions.len(),
            3,
            "owner override, owner rule, and member rule are stored"
        );
    }

    projected
        .append(AppendRequest::new(
            Id::new(),
            "exceptions:remove".to_owned(),
            vec![EventDraft::new(
                EventKind::ApprovalExceptionRemoved,
                Author::User(owner),
                json!({"user": owner, "id": rule}),
            )],
        ))
        .await
        .unwrap();
    {
        let shared = projected.shared_state();
        let state = shared.read().unwrap();
        let rules = state.approval_exceptions_of(owner);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].id, "builtin:payments");
        assert!(!rules[0].enabled);
    }
    drop(projected);

    // A cold open hydrates the stored rows from SQL.
    let reopened = record.open_projected().await.unwrap();
    {
        let shared = reopened.shared_state();
        let state = shared.read().unwrap();
        let mut stored: Vec<(Id, String)> = state
            .approval_exceptions
            .keys()
            .map(|(user, id)| (*user, id.clone()))
            .collect();
        stored.sort();
        let mut expected = vec![
            (owner, "builtin:payments".to_owned()),
            (member, member_rule.to_owned()),
        ];
        expected.sort();
        assert_eq!(stored, expected);
        let rules = state.approval_exceptions_of(owner);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].id, "builtin:payments");
        assert!(!rules[0].enabled);
    }

    // UserRemoved deletes the member's stored rule through the projection writer.
    reopened
        .append(AppendRequest::new(
            Id::new(),
            "exceptions:leave".to_owned(),
            vec![EventDraft::new(
                EventKind::UserRemoved,
                Author::User(member),
                json!({"user": member, "owner": owner}),
            )],
        ))
        .await
        .unwrap();
    {
        let shared = reopened.shared_state();
        let state = shared.read().unwrap();
        let mut stored: Vec<(Id, String)> = state
            .approval_exceptions
            .keys()
            .map(|(user, id)| (*user, id.clone()))
            .collect();
        stored.sort();
        assert_eq!(stored, vec![(owner, "builtin:payments".to_owned())]);
    }
    drop(reopened);

    // A seq0 rebuild lands on the same table.
    rebuild_sqlite_offline(&record).await;
    let rebuilt = record.open_projected().await.unwrap();
    {
        let shared = rebuilt.shared_state();
        let state = shared.read().unwrap();
        let mut stored: Vec<(Id, String)> = state
            .approval_exceptions
            .keys()
            .map(|(user, id)| (*user, id.clone()))
            .collect();
        stored.sort();
        assert_eq!(stored, vec![(owner, "builtin:payments".to_owned())]);
    }
}

#[tokio::test]
async fn routine_commits_leave_reservations_alone_and_bot_moves_reserve_both_computers() {
    let (directory, _record, projected) = sqlite_store().await;
    let (owner, computer, target, bot, chat, message) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    projected
        .append(AppendRequest::new(
            Id::new(),
            "maps:setup".to_owned(),
            vec![
                joined(owner, "Ada"),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer": computer, "owner": owner, "kind": "local",
                           "workspace": "/tmp/one", "name": "One", "sharing": "shared"}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer": target, "owner": owner, "kind": "local",
                           "workspace": "/tmp/two", "name": "Two", "sharing": "shared"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer,
                           "chat": chat, "workspace_dir": "Scout"}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
            ],
        ))
        .await
        .unwrap();
    let url = format!("sqlite://{}", sqlite_db_path(directory.path()).display());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let rows = |pool: sqlx::SqlitePool| async move {
        sqlx::query_as::<_, (String, String, Option<String>)>(
            "SELECT computer_id, folder_name, owner_bot_id \
             FROM bot_workspace_dir_reservations ORDER BY computer_id, folder_name",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    assert_eq!(
        rows(pool.clone()).await,
        vec![(
            computer.to_string(),
            "scout".to_owned(),
            Some(bot.to_string())
        )]
    );

    projected
        .append(AppendRequest::new(
            Id::new(),
            "maps:routine".to_owned(),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": message, "chat": chat, "text": "hello"}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(
        rows(pool.clone()).await,
        vec![(
            computer.to_string(),
            "scout".to_owned(),
            Some(bot.to_string())
        )],
        "a routine commit leaves the reservation rows alone"
    );
    for key in [
        "used_bot_workspace_dirs",
        "used_bot_workspace_dirs_by_computer",
        "used_bot_workspace_dir_owners_by_computer",
        "used_bot_workspace_dirs_complete_seq",
    ] {
        assert_eq!(
            meta_value(&pool, key).await,
            None,
            "SQLite writes no legacy folder metadata: {key}"
        );
    }

    projected
        .append(AppendRequest::new(
            Id::new(),
            "maps:move".to_owned(),
            vec![EventDraft::new(
                EventKind::BotMoved,
                Author::User(owner),
                json!({"bot": bot, "from": computer, "to": target}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(
        rows(pool.clone()).await,
        vec![
            (
                computer.to_string(),
                "scout".to_owned(),
                Some(bot.to_string())
            ),
            (
                target.to_string(),
                "scout".to_owned(),
                Some(bot.to_string())
            ),
        ],
        "the Bot move reserves its folder on both the former and current Computer"
    );
    pool.close().await;
}

#[tokio::test]
async fn sqlite_open_ignores_legacy_folder_maps() {
    let (directory, record, projected) = sqlite_store().await;
    let (owner, computer, bot, chat, message) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    projected
        .append(AppendRequest::new(
            Id::new(),
            "legacy-maps:setup".to_owned(),
            vec![
                joined(owner, "Ada"),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer": computer, "owner": owner, "kind": "local",
                           "workspace": "/tmp/space", "name": "Laptop", "sharing": "shared"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer,
                           "chat": chat, "workspace_dir": "Scout"}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
            ],
        ))
        .await
        .unwrap();
    drop(projected);
    let record = Arc::try_unwrap(record).ok().expect("single record handle");
    record.close().await.unwrap();

    let url = format!("sqlite://{}", sqlite_db_path(directory.path()).display());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    // A schema 69 writer's legacy markers, including a sentinel name that the
    // new build must never consult or expand on SQLite.
    let legacy = [
        ("used_bot_workspace_dirs", r#"["sentinel"]"#),
        ("used_bot_workspace_dirs_by_computer", "{}"),
        ("used_bot_workspace_dir_owners_by_computer", "{}"),
        ("used_bot_workspace_dirs_complete_seq", "1"),
    ];
    for (key, value) in legacy {
        sqlx::query(
            "INSERT INTO meta (key, value) VALUES (?, ?) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&pool)
        .await
        .unwrap();
    }
    drop(pool);

    let db = sqlite_db_path(directory.path());
    let record = Arc::new(Store::open_fast_for_test(&db).await.unwrap());
    let reopened = record.open_projected().await.unwrap();
    reopened
        .append(AppendRequest::new(
            Id::new(),
            "legacy-maps:routine".to_owned(),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": message, "chat": chat, "text": "hello"}),
            )],
        ))
        .await
        .unwrap();
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT computer_id, folder_name, owner_bot_id \
         FROM bot_workspace_dir_reservations ORDER BY computer_id, folder_name",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![(
            computer.to_string(),
            "scout".to_owned(),
            Some(bot.to_string())
        )],
        "SQLite never expands legacy flat maps on open or append"
    );
    for (key, value) in legacy {
        assert_eq!(
            meta_value(&pool, key).await.as_deref(),
            Some(value),
            "SQLite leaves legacy marker {key} untouched"
        );
    }
    pool.close().await;
    drop(reopened);
    let record = Arc::try_unwrap(record).ok().expect("single record handle");
    record.close().await.unwrap();
}

#[tokio::test]
async fn bot_usage_totals_follow_incremental_appends_cascades_and_a_rebuild() {
    let (directory, record, projected) = sqlite_store().await;
    let owner = Id::new();
    let member = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let member_chat = Id::new();
    let at = |seconds: i64| Timestamp::from_microseconds(seconds * 1_000_000).unwrap();
    let usage = |uncached_input: u64| neha::usage::Usage {
        uncached_input,
        ..neha::usage::Usage::default()
    };
    let append = |command: &str, drafts: Vec<EventDraft>, at: Option<Timestamp>| {
        let mut request = AppendRequest::new(Id::new(), command, drafts);
        if let Some(at) = at {
            request = request.with_at(at);
        }
        request
    };
    let run_drafts = |run: Id, chat: Id, acting: Id, usage: neha::usage::Usage| {
        vec![
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": Id::new(),
                    "message": Id::new(),
                    "settles_command": false,
                }),
            )
            .acting(acting),
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": Id::new(),
                    "message": Id::new(),
                }),
            )
            .acting(acting),
            EventDraft::new(
                EventKind::RunStep,
                Author::Bot(bot),
                json!({"run": run, "step": 1, "usage": usage, "tool_calls": 0}),
            )
            .acting(acting),
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "status": "succeeded",
                    "reply": null,
                    "usage": usage,
                    "error": null,
                }),
            )
            .acting(acting),
        ]
    };

    projected
        .append(append(
            "usage-totals:seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                joined(member, "Grace"),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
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
                    EventKind::BotAccessChanged,
                    Author::User(owner),
                    json!({"bot": bot, "access": {"kind": "everyone"}}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(member),
                    json!({"chat": member_chat, "owner": member, "bot": bot}),
                ),
            ],
            None,
        ))
        .await
        .unwrap();
    let reader = projected.reader();
    let now = at(1_000);

    // A zero-token started Run still establishes the Bot's totals row and
    // `since_started_at`.
    let zero = Id::new();
    projected
        .append(append(
            "usage-totals:zero",
            run_drafts(zero, chat, owner, usage(0)),
            Some(at(20)),
        ))
        .await
        .unwrap();
    let total = reader.bot_usage(bot, now).await.unwrap();
    assert_eq!(total.total.uncached_input, 0);
    assert_eq!(total.since, Some(at(20)));

    // Two started Runs add to the total; the later start does not move `since`.
    projected
        .append(append(
            "usage-totals:first",
            run_drafts(Id::new(), chat, owner, usage(5)),
            Some(at(10)),
        ))
        .await
        .unwrap();
    projected
        .append(append(
            "usage-totals:member-run",
            run_drafts(Id::new(), member_chat, member, usage(7)),
            Some(at(5)),
        ))
        .await
        .unwrap();
    let total = reader.bot_usage(bot, now).await.unwrap();
    assert_eq!(total.total.uncached_input, 12);
    assert_eq!(total.last_30_days.uncached_input, 12);
    assert_eq!(total.last_7_days.uncached_input, 12);
    assert_eq!(
        total.since,
        Some(at(5)),
        "an earlier start moves since back"
    );

    // A seq0 rebuild produces the same totals from the surviving started Runs.
    drop(projected);
    rebuild_sqlite_offline(&record).await;
    let rebuilt = record.open_projected().await.unwrap();
    let reader = rebuilt.reader();
    let repaired = reader.bot_usage(bot, now).await.unwrap();
    assert_eq!(repaired, total);

    // UserRemoved deletes the member's private-chat Run and recomputes the
    // affected Bot: the total drops and `since` advances to the next start.
    rebuilt
        .append(append(
            "usage-totals:member-removed",
            vec![EventDraft::new(
                EventKind::UserRemoved,
                Author::User(member),
                json!({"user": member, "owner": owner}),
            )],
            Some(at(30)),
        ))
        .await
        .unwrap();
    let after_removal = reader.bot_usage(bot, now).await.unwrap();
    assert_eq!(after_removal.total.uncached_input, 5);
    assert_eq!(after_removal.last_30_days.uncached_input, 5);
    assert_eq!(after_removal.since, Some(at(10)));

    // BotDeleted removes the Bot's totals row with its Runs.
    rebuilt
        .append(append(
            "usage-totals:bot-deleted",
            vec![EventDraft::new(
                EventKind::BotDeleted,
                Author::User(owner),
                json!({"bot": bot, "deleted_by": owner, "groups": []}),
            )],
            Some(at(40)),
        ))
        .await
        .unwrap();
    let gone = reader.bot_usage(bot, now).await.unwrap();
    assert_eq!(gone.total.uncached_input, 0);
    assert_eq!(gone.since, None, "the deleted Bot has no totals row");

    let url = format!("sqlite://{}", sqlite_db_path(directory.path()).display());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bot_usage_totals WHERE bot_id = ?")
        .bind(bot.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
    pool.close().await;
}

/// PostgreSQL serves the schema 69 usage summaries only once
/// `min_reader_version` reaches 69; until `migrate-schema --contract` flips
/// it, the legacy all-time scans stay authoritative in the same read
/// transaction.
/// PostgreSQL serves the schema 77 event-fact columns and `run_steers` table
/// only once `min_reader_version` reaches 77. Until `migrate-schema --contract`
/// flips it, the legacy event reads stay authoritative in the same read
/// transaction; at or above 77 a NULL fact fails closed or reads absent.
#[tokio::test]
async fn record_usage_clamps_cost_totals_to_match_stored_ledger_row() {
    let dir = tempfile::TempDir::new().unwrap();
    let store = Store::open_fast_for_test(&dir.path().join("record.db"))
        .await
        .unwrap();
    let user = Id::new();
    let bot = Id::new();
    let provider = Id::new();
    let now = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    let row = crate::store::rows::UsageRecordRow {
        id: Id::new(),
        idempotency_key: "clamp-test".to_owned(),
        created_at: now.as_microseconds(),
        month_key: "2023-11".to_owned(),
        day_key: "2023-11-14".to_owned(),
        acting_user_id: user,
        bot_id: Some(bot),
        bot_name: Some("Scout".to_owned()),
        run_id: None,
        call_kind: neha::usage::UsageCallKind::Chat,
        provider_scope: neha::usage::ProviderScope::Space,
        provider_id: provider,
        provider_name: "Test".to_owned(),
        model_name: "test-model".to_owned(),
        usage: neha::usage::Usage::default(),
        cost_micro_usd: u64::MAX,
        cache_savings_micro_usd: u64::MAX,
        pricing_status: neha::usage::PricingStatus::Priced,
        deployment_synced: false,
    };
    store.record_usage(&row).await.unwrap();
    let costs = store
        .bot_usage_costs(user, Some(bot), now.as_microseconds())
        .await
        .unwrap();
    let bot_cost = costs.get(&bot).expect("bot cost totals");
    assert_eq!(bot_cost.total_cost_micro_usd, i64::MAX as u64);
    assert_eq!(bot_cost.cache_savings_micro_usd, i64::MAX as u64);
    assert_eq!(
        bot_cost.last_30_days_cost_micro_usd,
        bot_cost.total_cost_micro_usd
    );
    store.close().await.unwrap();
}

fn golden_dice_bot_events(owner: Id, computer: Id, bot: Id, chat: Id) -> Vec<EventDraft> {
    vec![
        joined(owner, "Ada"),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/golden",
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Neha Dev",
                "computer": computer,
                "chat": chat,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
    ]
}

fn assert_golden_dice_bot_hydrates(projected: &ProjectedStore, bot: Id) {
    use neha::surface::{BotPicture, GummyMaterial};

    let state = projected.shared_state();
    let guard = state.read().unwrap();
    assert_eq!(
        guard.bots[&bot].picture,
        Some(BotPicture::Gummy {
            material: GummyMaterial::SeaSalt,
        })
    );
}

#[tokio::test]
async fn golden_legacy_dice_bot_projection_hydrates_on_cold_open() {
    let (directory, _record, projected) = sqlite_store().await;
    let (owner, computer, bot, chat) = (Id::new(), Id::new(), Id::new(), Id::new());
    projected
        .append(AppendRequest::new(
            Id::new(),
            "golden-dice-bot".to_owned(),
            golden_dice_bot_events(owner, computer, bot, chat),
        ))
        .await
        .unwrap();
    drop(projected);

    // Simulate a pre-migration database whose `bots.picture_json` column still
    // stores the retired `dice` engine JSON.
    let db = sqlite_db_path(directory.path());
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", db.display()))
        .await
        .unwrap();
    let updated = sqlx::query("UPDATE bots SET picture_json = ? WHERE bot_id = ?")
        .bind(r#"{"engine":"dice","colour":"cyan","value":17}"#)
        .bind(bot.to_string())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(updated.rows_affected(), 1);
    pool.close().await;

    // Cold-opening `ProjectedStore` must hydrate without failing on the legacy
    // avatar JSON and deterministically map it to `BotPicture::Gummy`.
    let record = Arc::new(Store::open_fast_for_test(&db).await.unwrap());
    let reopened = record.open_projected().await.unwrap();
    assert_golden_dice_bot_hydrates(&reopened, bot);
}

/// Fixed-time replay of the schema 82 application policy events: the live
/// projection shows the grants and foreground policy, and a cold reopen
/// hydrates the same Local Computer state with full-replay parity.
#[tokio::test]
async fn golden_computer_application_policy_replays_and_hydrates_on_sqlite() {
    let (_directory, record, projected) = sqlite_store().await;
    let owner = Id::new();
    let computer = Id::new();
    let t0 = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    let t1 = Timestamp::from_microseconds(1_700_000_001_000_000).unwrap();
    let t2 = Timestamp::from_microseconds(1_700_000_002_000_000).unwrap();
    projected
        .append(
            AppendRequest::new(
                Id::new(),
                "app-policy:grant".to_owned(),
                vec![
                    joined(owner, "Ada"),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "local",
                            "workspace": "/tmp/app-policy",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ComputerAppGrantSet,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "app_id": "com.example.notes",
                            "app_name": "Notes",
                            "allow_foreground": false,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ComputerAppGrantSet,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "app_id": "com.example.mail",
                            "app_name": "Mail",
                            "allow_foreground": true,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ComputerAppForegroundPolicySet,
                        Author::User(owner),
                        json!({"computer": computer, "require_foreground_consent": true}),
                    ),
                ],
            )
            .with_at(t0),
        )
        .await
        .unwrap();
    {
        let state = projected.shared_state();
        let guard = state.read().unwrap();
        let view = &guard.computers[&computer];
        assert_eq!(view.app_grants.len(), 2);
        let notes = view
            .app_grants
            .iter()
            .find(|grant| grant.app_id == "com.example.notes")
            .expect("Notes is granted");
        assert_eq!(notes.app_name, "Notes");
        assert!(!notes.allow_foreground);
        assert_eq!(notes.granted_at, t0);
        let mail = view
            .app_grants
            .iter()
            .find(|grant| grant.app_id == "com.example.mail")
            .expect("Mail is granted");
        assert_eq!(mail.app_name, "Mail");
        assert!(mail.allow_foreground);
        assert_eq!(mail.granted_at, t0);
        assert_eq!(view.require_foreground_consent, Some(true));
    }

    // Revoke Notes and narrow Mail to background use; the surviving grant
    // keeps its original grant time.
    projected
        .append(
            AppendRequest::new(
                Id::new(),
                "app-policy:revoke".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::ComputerAppGrantRevoked,
                        Author::User(owner),
                        json!({"computer": computer, "app_id": "com.example.notes"}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerAppGrantSet,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "app_id": "com.example.mail",
                            "app_name": "Mail Pro",
                            "allow_foreground": false,
                        }),
                    ),
                ],
            )
            .with_at(t1),
        )
        .await
        .unwrap();
    {
        let state = projected.shared_state();
        let guard = state.read().unwrap();
        let view = &guard.computers[&computer];
        assert_eq!(view.app_grants.len(), 1);
        let mail = &view.app_grants[0];
        assert_eq!(mail.app_id, "com.example.mail");
        assert_eq!(mail.app_name, "Mail Pro");
        assert!(!mail.allow_foreground);
        assert_eq!(
            mail.granted_at, t0,
            "a repeated grant keeps its first grant time"
        );
        assert_eq!(view.require_foreground_consent, Some(true));
    }
    projected
        .append(
            AppendRequest::new(
                Id::new(),
                "app-policy:foreground".to_owned(),
                vec![EventDraft::new(
                    EventKind::ComputerAppForegroundPolicySet,
                    Author::User(owner),
                    json!({"computer": computer, "require_foreground_consent": false}),
                )],
            )
            .with_at(t2),
        )
        .await
        .unwrap();
    {
        let state = projected.shared_state();
        let guard = state.read().unwrap();
        assert_eq!(
            guard.computers[&computer].require_foreground_consent,
            Some(false)
        );
    }

    drop(projected);
    let reopened = record.open_projected().await.unwrap();
    let hydrated = reopened.shared_state().read().unwrap().clone();
    let view = &hydrated.computers[&computer];
    assert_eq!(view.app_grants.len(), 1);
    assert_eq!(view.app_grants[0].app_id, "com.example.mail");
    assert_eq!(view.app_grants[0].app_name, "Mail Pro");
    assert!(!view.app_grants[0].allow_foreground);
    assert_eq!(view.app_grants[0].granted_at, t0);
    assert_eq!(view.require_foreground_consent, Some(false));
    let mut replayed = neha_record::state::ReplayState::default();
    record.replay(&mut replayed).await.unwrap();
    neha_record::entities::verify_hot_state_parity(&hydrated, &replayed).unwrap();
}

#[cfg(feature = "postgres")]
mod postgres_tests {
    use super::*;
    #[tokio::test]
    async fn postgres_projected_append_orders_work_and_refuses_before_commit() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        // This append/retry/rollback test intentionally observes the legacy marker;
        // represent a rolling schema-77 reader before the first append.
        let mut gate = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'min_reader_version', '77') \
         ON CONFLICT(space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(*space.as_uuid())
        .execute(gate.conn_mut())
        .await
        .unwrap();
        gate.commit().await.unwrap();
        let mut events = publisher(&projected);
        let user = Id::new();
        let request = AppendRequest::new(Id::new(), "join".to_owned(), vec![joined(user, "Ada")]);

        let appended = projected.append(request.clone()).await.unwrap();
        assert!(!appended.existing);
        assert_eq!(
            projected.shared_state().read().unwrap().user_order,
            vec![user]
        );
        assert_eq!(events.recv().await.unwrap().seq, appended.events[0].seq);
        let marker: Option<String> = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            sqlx::query_scalar(
                "SELECT value FROM meta WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap()
        };
        assert_eq!(
            marker.as_deref(),
            Some(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
        );
        let repeated = projected.append(request).await.unwrap();
        assert!(repeated.existing);
        assert!(repeated.events.is_empty());
        assert_eq!(repeated.last_seq, appended.last_seq);
        let marker_after_retry: Option<String> = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            sqlx::query_scalar(
                "SELECT value FROM meta WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap()
        };
        assert_eq!(
            marker_after_retry.as_deref(),
            Some(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
        );
        projected.publish_recorded(&repeated.events);
        assert_eq!(
            projected.shared_state().read().unwrap().user_order,
            vec![user]
        );
        assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
        assert!(events.try_recv().is_err());

        let before_state =
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();
        let before_wakeup = projected.wakeup();
        let error = projected
            .append(AppendRequest::new(
                Id::new(),
                "join:duplicate".to_owned(),
                vec![joined(user, "Ada again")],
            ))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::ProjectionRejected(_)));
        record.refuse_next_append_before_commit_for_test("join:rollback");
        assert!(
            projected
                .append(AppendRequest::new(
                    Id::new(),
                    "join:rollback".to_owned(),
                    vec![joined(Id::new(), "Grace")],
                ))
                .await
                .is_err()
        );
        assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
        let marker_after_rollback: Option<String> = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            sqlx::query_scalar(
                "SELECT value FROM meta WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap()
        };
        assert_eq!(
            marker_after_rollback.as_deref(),
            Some(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
        );
        assert_eq!(projected.wakeup(), before_wakeup);
        assert_eq!(
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap(),
            before_state
        );
        assert!(events.try_recv().is_err());

        let mut tasks = Vec::new();
        for index in 0..8 {
            let projected = Arc::clone(&projected);
            tasks.push(tokio::spawn(async move {
                let user = Id::new();
                let appended = projected
                    .append(AppendRequest::new(
                        Id::new(),
                        format!("join:concurrent:{index}"),
                        vec![joined(user, &format!("User {index}"))],
                    ))
                    .await
                    .unwrap();
                (appended.events[0].seq, user)
            }));
        }
        let mut appended = Vec::new();
        for task in tasks {
            appended.push(task.await.unwrap());
        }
        appended.sort_by_key(|(seq, _)| *seq);
        assert_eq!(
            appended.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            (2..=9)
                .map(|seq| Seq::from_i64(seq).unwrap())
                .collect::<Vec<_>>()
        );
        for (seq, _) in appended {
            assert_eq!(events.recv().await.unwrap().seq, seq);
        }
        assert!(events.try_recv().is_err());
        projected.checkpoint().await.unwrap();
    }

    #[tokio::test]
    async fn postgres_entity_writes_are_atomic_and_rls_scoped() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        let user = Id::new();
        let request = AppendRequest::new(
            Id::new(),
            "entity:join".to_owned(),
            vec![joined(user, "Ada")],
        );
        projected.append(request.clone()).await.unwrap();

        struct CountRow {
            count: i64,
        }
        impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for CountRow {
            fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
                Ok(Self {
                    count: row.try_get("count")?,
                })
            }
        }
        let (users, settings): (i64, i64) = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            let u = sqlx::query_scalar("SELECT COUNT(*) FROM space_users")
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
            let s = sqlx::query_scalar("SELECT COUNT(*) FROM space_settings")
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
            (u, s)
        };
        assert_eq!(users, 1);
        assert_eq!(settings, 1);
        let wrong_space: i64 = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, Id::new())
                .await
                .unwrap();
            sqlx::query_scalar("SELECT COUNT(*) FROM space_users")
                .fetch_one(tx.conn_mut())
                .await
                .unwrap()
        };
        assert_eq!(wrong_space, 0, "RLS must hide another Space's users");
        assert!(projected.append(request).await.unwrap().existing);
        let row: CountRow = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            sqlx::query_as("SELECT COUNT(*) AS count FROM space_users")
                .fetch_one(tx.conn_mut())
                .await
                .unwrap()
        };
        assert_eq!(row.count, 1);

        let before_state =
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();
        let before_wakeup = projected.wakeup();
        sqlx::query(sqlx::AssertSqlSafe(
            "CREATE FUNCTION reject_entity_write() RETURNS trigger LANGUAGE plpgsql \
             AS $$ BEGIN RAISE EXCEPTION 'injected entity failure'; END; $$",
        ))
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(
            "CREATE TRIGGER reject_entity_write BEFORE INSERT OR UPDATE ON space_users \
             FOR EACH ROW EXECUTE FUNCTION reject_entity_write()",
        ))
        .execute(&admin)
        .await
        .unwrap();
        let failing = AppendRequest::new(
            Id::new(),
            "entity:rollback".to_owned(),
            vec![joined(Id::new(), "Grace")],
        );
        assert!(projected.append(failing.clone()).await.is_err());
        assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
        assert_eq!(projected.wakeup(), before_wakeup);
        assert_eq!(
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap(),
            before_state
        );
        for (table, expected) in [
            ("events", 1),
            ("commands", 1),
            ("space_users", 1),
            ("space_settings", 1),
        ] {
            let count: i64 = {
                let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                    .await
                    .unwrap();
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap()
            };
            assert_eq!(count, expected, "{table} changed across rollback");
        }
        sqlx::query("DROP TRIGGER reject_entity_write ON space_users")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP FUNCTION reject_entity_write()")
            .execute(&admin)
            .await
            .unwrap();
        let appended = projected.append(failing).await.unwrap();
        assert_eq!(appended.events[0].seq, Seq::from_i64(2).unwrap());
        admin.close().await;
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn postgres_passivation_checkpoints_the_latest_state_and_wakeup() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        let user = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let work = Id::new();
        let now = Timestamp::UNIX_EPOCH;
        let due = Timestamp::from_microseconds(now.as_microseconds() + 86_400_000_000).unwrap();
        let added = AutomationAdded {
            work,
            bot,
            conversation: chat,
            creator: user,
            name: "daily".to_owned(),
            trigger: AutomationTrigger::Schedule(neha::record::AutomationSchedule {
                at: Some(due),
                ..Default::default()
            }),
            prompt: "do the work".to_owned(),
            time_zone: "UTC".to_owned(),
        };
        projected
            .append(
                AppendRequest::new(
                    Id::new(),
                    "standing:add".to_owned(),
                    vec![
                        joined(user, "Ada"),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(user),
                            json!({
                                "computer": computer,
                                "owner": user,
                                "name": "Laptop",
                                "kind": "local",
                                "workspace": "/tmp/ws",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(user),
                            json!({
                                "bot": bot,
                                "owner": user,
                                "name": "Scout",
                                "computer": computer,
                                "chat": chat,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ChatCreated,
                            Author::User(user),
                            json!({
                                "chat": chat,
                                "owner": user,
                                "bot": bot,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::AutomationAdded,
                            Author::Bot(bot),
                            serde_json::to_value(added).unwrap(),
                        )
                        .acting(user),
                    ],
                )
                .with_at(now),
            )
            .await
            .unwrap();
        projected.prepare_passivation().await.unwrap();
        drop(projected);
        drop(record);

        let next_due: i64 = {
            let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
                .await
                .unwrap();
            sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap()
        };
        assert_eq!(next_due, due.as_microseconds());
        let reopened = Store::open_postgres((*pool).clone(), space)
            .await
            .unwrap()
            .open_projected()
            .await
            .unwrap();
        assert_eq!(
            reopened.shared_state().read().unwrap().automation[&work].next_due,
            Some(due)
        );
        reopened.checkpoint().await.unwrap();
        let (state, seq) = crate::store::postgres::load_projection(&pool, space)
            .await
            .unwrap();
        assert_eq!(seq, Seq::from_i64(5).unwrap());
        assert_eq!(state.automation[&work].next_due, Some(due));
    }

    #[tokio::test]
    async fn postgres_usage_reads_come_from_the_schema_69_summary_tables() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        let owner = Id::new();
        let member = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let at = |seconds: i64| Timestamp::from_microseconds(seconds * 1_000_000).unwrap();
        let usage = neha::usage::Usage {
            uncached_input: 5,
            ..neha::usage::Usage::default()
        };

        projected
            .append(AppendRequest::new(
                Id::new(),
                "usage-gate:seed".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    joined(member, "Grace"),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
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
                ],
            ))
            .await
            .unwrap();
        let run = Id::new();
        projected
            .append(
                AppendRequest::new(
                    Id::new(),
                    "usage-gate:run".to_owned(),
                    vec![
                        EventDraft::new(
                            EventKind::RunQueued,
                            Author::Bot(bot),
                            json!({
                                "run": run,
                                "chat": chat,
                                "bot": bot,
                                "command": Id::new(),
                                "message": Id::new(),
                                "settles_command": false,
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunStarted,
                            Author::Bot(bot),
                            json!({
                                "run": run,
                                "chat": chat,
                                "bot": bot,
                                "command": Id::new(),
                                "message": Id::new(),
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunStep,
                            Author::Bot(bot),
                            json!({"run": run, "step": 1, "usage": usage, "tool_calls": 0}),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunFinished,
                            Author::Bot(bot),
                            json!({
                                "run": run,
                                "status": "succeeded",
                                "reply": null,
                                "usage": usage,
                                "error": null,
                            }),
                        )
                        .acting(owner),
                    ],
                )
                .with_at(at(20)),
            )
            .await
            .unwrap();
        record
            .record_usage(&crate::store::rows::UsageRecordRow {
                id: Id::new(),
                idempotency_key: "usage-gate:cost".to_owned(),
                created_at: at(900).as_microseconds(),
                month_key: "2026-12".to_owned(),
                day_key: "2026-12-10".to_owned(),
                acting_user_id: owner,
                bot_id: Some(bot),
                bot_name: Some("Scout".to_owned()),
                run_id: Some(run),
                call_kind: neha::usage::UsageCallKind::Chat,
                provider_scope: neha::usage::ProviderScope::Space,
                provider_id: Id::new(),
                provider_name: "Provider".to_owned(),
                model_name: "model".to_owned(),
                usage: neha::usage::Usage::default(),
                cost_micro_usd: 400,
                cache_savings_micro_usd: 40,
                pricing_status: neha::usage::PricingStatus::Priced,
                deployment_synced: false,
            })
            .await
            .unwrap();

        // Make the schema 69 summary rows differ from the ledger and Runs they
        // were projected from. The reader must return the summary values for
        // all-time totals and the bounded Runs window for the trailing month,
        // proving the summary fast path rather than an all-time ledger scan.
        sqlx::query(
            "UPDATE bot_usage_totals SET since_started_at = $2, uncached_input_lo = 9 \
             WHERE bot_id = $1",
        )
        .bind(bot.to_string())
        .bind(at(10).as_microseconds())
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE bot_usage_cost_totals SET total_cost_lo = 999, cache_savings_lo = 77 \
             WHERE bot_id = $1",
        )
        .bind(bot.to_string())
        .execute(&admin)
        .await
        .unwrap();

        let now = at(1_000);
        let reader = projected.reader();
        let fast = reader.bot_usage(bot, now).await.unwrap();
        assert_eq!(
            fast.total.uncached_input, 9,
            "the all-time total comes from the schema 69 summary row"
        );
        assert_eq!(
            fast.last_30_days.uncached_input, 5,
            "the trailing month comes from the bounded Runs window"
        );
        assert_eq!(
            fast.since,
            Some(at(10)),
            "the summary row carries the start instant"
        );
        let costs = record
            .bot_usage_costs(owner, Some(bot), now.as_microseconds())
            .await
            .unwrap();
        assert_eq!(
            costs[&bot].total_cost_micro_usd, 999,
            "the all-time cost comes from the schema 69 summary row"
        );
        assert_eq!(
            costs[&bot].last_30_days_cost_micro_usd, 400,
            "the trailing month comes from the ledger rows"
        );
        assert_eq!(
            costs[&bot].cache_savings_micro_usd, 77,
            "the all-time savings come from the schema 69 summary row"
        );

        pool.close().await;
        admin.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn postgres_event_fact_reads_are_authoritative_and_fail_closed() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let root_msg = Id::new();
        let steer_msg = Id::new();
        let task = Id::new();
        let work = Id::new();
        let run = Id::new();
        let check_run = Id::new();
        let lineage_run = Id::new();
        let old = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let scheduled_at = Timestamp::from_microseconds(old.as_microseconds() + 1_000_000).unwrap();

        let appended = projected
        .append(
            AppendRequest::new(
                Id::new(),
                "pg-event-facts:seed",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/ws"}),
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
                        json!({"group": group, "name": "Ops", "owner": owner}),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner),
                        json!({"group": group, "member": {"kind": "bot", "id": bot}, "added_by": owner}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": root_msg, "chat": group, "text": "group root"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": steer_msg, "chat": group, "text": "steer"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({
                            "task": task,
                            "group": group,
                            "root_message": root_msg,
                            "owner": owner,
                            "state": "ready",
                            "origin_message": root_msg,
                            "external_taint": true,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "bot": bot,
                            "conversation": group,
                            "creator": owner,
                            "name": "Daily",
                            "trigger": {"kind": "schedule", "every_seconds": 300},
                            "prompt": "check",
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": group,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root_msg,
                            "origin": "user",
                            "locale": "zh-CN",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": group,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root_msg,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunSteered,
                        Author::User(owner),
                        json!({"run": run, "message": steer_msg}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": check_run,
                            "chat": group,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root_msg,
                            "origin": "automation",
                            "automation": work,
                            "quiet": true,
                            "automation_scheduled_at": scheduled_at,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": check_run,
                            "chat": group,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root_msg,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": check_run,
                            "status": "succeeded",
                            "reply": null,
                            "usage": null,
                            "error": null,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": lineage_run,
                            "chat": group,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root_msg,
                            "origin": "subagent_delivery",
                            "origin_automation": work,
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(old),
        )
        .await
        .unwrap();
        let lineage_seq = appended
            .events
            .iter()
            .find(|event| {
                event.kind == EventKind::RunQueued
                    && event.data.get("run") == Some(&json!(lineage_run))
            })
            .expect("the lineage Run's queuing event")
            .seq;
        let steer_seq = appended
            .events
            .iter()
            .find(|event| event.kind == EventKind::RunSteered)
            .expect("the steer event")
            .seq;
        let last_seq = appended.last_seq;

        let reader = projected.reader();
        let since = Timestamp::from_microseconds(old.as_microseconds() - 1_000_000).unwrap();
        let until = Timestamp::from_microseconds(old.as_microseconds() + 1_000_000).unwrap();

        sqlx::query("UPDATE neha_schema SET min_reader_version = 77")
            .execute(&admin)
            .await
            .unwrap();
        // Seed the projection table directly so the read path is tested apart
        // from the projection writer's own coverage.
        sqlx::query(
            "INSERT INTO run_steers (space_id, run_id, message_id, seq) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (space_id, run_id, message_id) DO UPDATE SET seq = EXCLUDED.seq",
        )
        .bind(*space.as_uuid())
        .bind(run.to_string())
        .bind(steer_msg.to_string())
        .bind(steer_seq.as_i64())
        .execute(&admin)
        .await
        .unwrap();
        assert_eq!(
            reader.task_created_origin(task).await.unwrap(),
            Some(neha_record::store::TaskCreatedOrigin {
                origin_message: Some(root_msg),
                external_taint: true,
            }),
            "schema 77 reads the Task origin columns"
        );
        assert_eq!(
            reader.last_run_locale(group, owner).await.unwrap(),
            Some("zh-CN".to_owned())
        );
        assert_eq!(
            reader
                .automation_admissions_in_window(since, until, None)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            reader
                .run_input_messages(vec![run], Seq::ZERO, last_seq)
                .await
                .unwrap()
                .get(&run)
                .cloned()
                .unwrap_or_default(),
            vec![steer_msg],
            "schema 77 reads steering facts from run_steers"
        );
        assert_eq!(
            reader
                .run_origin_automation(lineage_run, lineage_seq)
                .await
                .unwrap(),
            Some(work)
        );
        assert_eq!(
            record
                .reader()
                .run_snapshot(check_run)
                .await
                .unwrap()
                .unwrap()
                .run
                .finished_at,
            Some(old)
        );

        // Erase the materialized facts: at 77 the columns and table are
        // authoritative, so missing taint fails closed and absent facts read none.
        for statement in [
            "UPDATE tasks SET external_taint = NULL, origin_message_id = NULL WHERE space_id = $1",
            "UPDATE runs SET locale = NULL, queued_at = NULL, origin_automation_id = NULL,          finished_at = NULL WHERE space_id = $1",
            "DELETE FROM run_steers WHERE space_id = $1",
        ] {
            sqlx::query(statement)
                .bind(*space.as_uuid())
                .execute(&admin)
                .await
                .unwrap();
        }
        assert_eq!(
            reader.task_created_origin(task).await.unwrap(),
            Some(neha_record::store::TaskCreatedOrigin {
                origin_message: None,
                external_taint: true,
            }),
            "a NULL Task taint fact fails closed at 77"
        );
        assert_eq!(reader.last_run_locale(group, owner).await.unwrap(), None);
        assert_eq!(
            reader
                .automation_admissions_in_window(since, until, None)
                .await
                .unwrap(),
            0
        );
        assert!(
            reader
                .run_input_messages(vec![run], Seq::ZERO, last_seq)
                .await
                .unwrap()
                .is_empty(),
            "an empty run_steers table proves no steer at 77"
        );
        assert_eq!(
            reader
                .run_origin_automation(lineage_run, lineage_seq)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            record
                .reader()
                .run_snapshot(check_run)
                .await
                .unwrap()
                .unwrap()
                .run
                .finished_at,
            None,
            "a NULL finished_at reads as None at 77"
        );

        drop(projected);
        let record = Arc::try_unwrap(record).ok().expect("single record handle");
        record.close().await.unwrap();
        admin.close().await;
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    async fn pg_bridge_meta(pool: &sqlx::PgPool, space: Id, key: &str) -> Option<String> {
        let mut tx = crate::db::ScopedPgTx::begin_read(pool, space)
            .await
            .unwrap();
        let value: Option<String> =
            sqlx::query_scalar("SELECT value FROM meta WHERE space_id = $1 AND key = $2")
                .bind(*space.as_uuid())
                .bind(key)
                .fetch_optional(tx.conn_mut())
                .await
                .unwrap();
        tx.commit().await.unwrap();
        value
    }

    async fn pg_set_bridge_meta(pool: &sqlx::PgPool, space: Id, key: &str, value: &str) {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, $2, $3) \
         ON CONFLICT (space_id, key) DO UPDATE SET value = EXCLUDED.value",
        )
        .bind(*space.as_uuid())
        .bind(key)
        .bind(value)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn pg_workspace_rows(
        pool: &sqlx::PgPool,
        space: Id,
    ) -> Vec<(String, String, Option<String>)> {
        let mut tx = crate::db::ScopedPgTx::begin_read(pool, space)
            .await
            .unwrap();
        let rows = sqlx::query_as::<_, (String, String, Option<String>)>(
            "SELECT computer_id, folder_name, owner_bot_id \
         FROM bot_workspace_dir_reservations WHERE space_id = $1 \
         ORDER BY computer_id, folder_name",
        )
        .bind(*space.as_uuid())
        .fetch_all(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
        rows
    }

    #[tokio::test]
    async fn postgres_message_source_channel_round_trips() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        let (owner, computer, bot, chat) = (Id::new(), Id::new(), Id::new(), Id::new());
        let (weixin, telegram, legacy) = (Id::new(), Id::new(), Id::new());
        projected
            .append(AppendRequest::new(
                Id::new(),
                "source-channel:seed".to_owned(),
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
                            "kind": "managed",
                            "workspace": "/tmp/workspace",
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
                        json!({
                            "message": weixin,
                            "chat": chat,
                            "text": "from WeChat",
                            "source_channel": "weixin",
                        }),
                    )
                    .at_version(6),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({
                            "message": telegram,
                            "chat": chat,
                            "text": "from Telegram",
                            "source_channel": "telegram",
                        }),
                    )
                    .at_version(6),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({
                            "message": legacy,
                            "chat": chat,
                            "text": "typed in Neha",
                        }),
                    ),
                ],
            ))
            .await
            .unwrap();
        let channel_of = |messages: &[neha_record::state::MessageView], message: Id| {
            messages
                .iter()
                .find(|view| view.id == message)
                .and_then(|view| view.source_channel)
        };
        let messages = record
            .reader()
            .messages_after(chat, None, Seq::ZERO, None)
            .await
            .unwrap();
        assert_eq!(
            channel_of(&messages, weixin),
            Some(neha::record::MessageSourceChannel::Weixin)
        );
        assert_eq!(
            channel_of(&messages, telegram),
            Some(neha::record::MessageSourceChannel::Telegram)
        );
        assert_eq!(channel_of(&messages, legacy), None);

        // A row whose attribution is absent reads as none.
        {
            let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
                .await
                .unwrap();
            sqlx::query("UPDATE messages SET source_channel = NULL WHERE message_id = $1")
                .bind(weixin.to_string())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        let messages = record
            .reader()
            .messages_after(chat, None, Seq::ZERO, None)
            .await
            .unwrap();
        assert_eq!(channel_of(&messages, weixin), None);

        drop(projected);
        let record = Arc::try_unwrap(record).ok().expect("single record handle");
        record.close().await.unwrap();
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn postgres_workspace_dir_table_is_authoritative_without_the_legacy_bridge() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        let (owner, computer, target, bot, chat) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        projected
            .append(AppendRequest::new(
                Id::new(),
                "bridge:setup".to_owned(),
                vec![
                    joined(owner, "Ada"),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "local",
                           "workspace": "/tmp/one", "name": "One", "sharing": "shared"}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": target, "owner": owner, "kind": "local",
                           "workspace": "/tmp/two", "name": "Two", "sharing": "shared"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer,
                           "chat": chat, "workspace_dir": "Über"}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(
            pg_workspace_rows(&pool, space).await,
            vec![(
                computer.to_string(),
                "über".to_owned(),
                Some(bot.to_string())
            )]
        );
        for key in [
            "workspace_dir_table_seq",
            "used_bot_workspace_dirs",
            "used_bot_workspace_dirs_by_computer",
            "used_bot_workspace_dir_owners_by_computer",
            "used_bot_workspace_dirs_complete_seq",
        ] {
            assert_eq!(
                pg_bridge_meta(&pool, space, key).await,
                None,
                "an authoritative Space writes no retired legacy bridge marker: {key}"
            );
        }

        projected
            .append(AppendRequest::new(
                Id::new(),
                "bridge:move".to_owned(),
                vec![EventDraft::new(
                    EventKind::BotMoved,
                    Author::User(owner),
                    json!({"bot": bot, "from": computer, "to": target}),
                )],
            ))
            .await
            .unwrap();
        assert_eq!(
            pg_workspace_rows(&pool, space).await,
            vec![
                (
                    computer.to_string(),
                    "über".to_owned(),
                    Some(bot.to_string())
                ),
                (target.to_string(), "über".to_owned(), Some(bot.to_string())),
            ]
        );

        // Stale legacy meta left by an older release must never be replayed into
        // the authoritative table, and later appends must not rewrite it.
        drop(projected);
        let record = Arc::try_unwrap(record).ok().expect("single record handle");
        record.close().await.unwrap();
        pg_set_bridge_meta(&pool, space, "workspace_dir_table_seq", "0").await;
        pg_set_bridge_meta(&pool, space, "used_bot_workspace_dirs", r#"["ghost"]"#).await;
        pg_set_bridge_meta(&pool, space, "used_bot_workspace_dirs_by_computer", "{}").await;
        pg_set_bridge_meta(
            &pool,
            space,
            "used_bot_workspace_dir_owners_by_computer",
            "{}",
        )
        .await;
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        assert_eq!(
            pg_workspace_rows(&pool, space).await,
            vec![
                (
                    computer.to_string(),
                    "über".to_owned(),
                    Some(bot.to_string())
                ),
                (target.to_string(), "über".to_owned(), Some(bot.to_string())),
            ],
            "open must not replay stale legacy folder meta"
        );
        assert_eq!(
            pg_bridge_meta(&pool, space, "used_bot_workspace_dirs")
                .await
                .as_deref(),
            Some("[\"ghost\"]"),
            "open never rewrites the retired legacy folder meta"
        );
        assert_eq!(
            pg_bridge_meta(&pool, space, "workspace_dir_table_seq").await,
            Some("0".to_owned()),
            "open never touches the retired bridge marker"
        );

        projected
            .append(AppendRequest::new(
                Id::new(),
                "bridge:post-contract".to_owned(),
                vec![EventDraft::new(
                    EventKind::BotDeleted,
                    Author::User(owner),
                    json!({"bot": bot, "deleted_by": owner, "groups": []}),
                )],
            ))
            .await
            .unwrap();
        assert!(
            pg_workspace_rows(&pool, space).await.contains(&(
                computer.to_string(),
                "über".to_owned(),
                Some(bot.to_string())
            )),
            "the table still records the deleted Bot's reservation"
        );
        assert_eq!(
            pg_bridge_meta(&pool, space, "used_bot_workspace_dirs")
                .await
                .as_deref(),
            Some("[\"ghost\"]"),
            "appends write no retired legacy folder meta"
        );
        assert_eq!(
            pg_bridge_meta(&pool, space, "workspace_dir_table_seq").await,
            Some("0".to_owned()),
            "appends do not advance the retired bridge marker"
        );

        drop(projected);
        let record = Arc::try_unwrap(record).ok().expect("single record handle");
        record.close().await.unwrap();
        admin.close().await;
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn pg_golden_legacy_dice_bot_projection_hydrates_on_cold_open() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = Arc::new(
            Store::open_postgres((*pool).clone(), space)
                .await
                .expect("open postgres store"),
        );
        let projected = record.open_projected().await.unwrap();
        let (owner, computer, bot, chat) = (Id::new(), Id::new(), Id::new(), Id::new());
        projected
            .append(AppendRequest::new(
                Id::new(),
                "golden-dice-bot".to_owned(),
                golden_dice_bot_events(owner, computer, bot, chat),
            ))
            .await
            .unwrap();
        drop(projected);

        // Simulate a pre-migration database whose `bots.picture_json` column still
        // stores the retired `dice` engine JSON.
        {
            let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
                .await
                .unwrap();
            let updated = sqlx::query("UPDATE bots SET picture_json = $1 WHERE bot_id = $2")
                .bind(r#"{"engine":"dice","colour":"cyan","value":17}"#)
                .bind(bot.to_string())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            assert_eq!(updated.rows_affected(), 1);
            tx.commit().await.unwrap();
        }

        // Cold-opening `ProjectedStore` must hydrate without failing on the legacy
        // avatar JSON and deterministically map it to `BotPicture::Gummy`.
        let reopened = record.open_projected().await.unwrap();
        assert_golden_dice_bot_hydrates(&reopened, bot);
        drop(reopened);
        pool.close().await;
    }

    #[tokio::test]
    async fn pg_workspace_archive_multipart_writable_follows_min_reader_version() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(
            Store::open_postgres((*pool).clone(), space)
                .await
                .expect("open postgres store"),
        );
        let projected = record.open_projected().await.unwrap();
        assert!(
            projected
                .workspace_archive_multipart_writable()
                .await
                .unwrap(),
            "a fresh schema 79 space allows multipart Workspace archives"
        );

        sqlx::query("UPDATE neha_schema SET min_reader_version = 78")
            .execute(&admin)
            .await
            .unwrap();
        assert!(
            !projected
                .workspace_archive_multipart_writable()
                .await
                .unwrap(),
            "min_reader_version < 79 must refuse multipart Workspace archives"
        );

        sqlx::query("UPDATE neha_schema SET min_reader_version = 79")
            .execute(&admin)
            .await
            .unwrap();
        assert!(
            projected
                .workspace_archive_multipart_writable()
                .await
                .unwrap(),
            "min_reader_version == 79 re-enables multipart Workspace archives"
        );

        drop(projected);
        let record = Arc::try_unwrap(record).ok().expect("single record handle");
        record.close().await.unwrap();
        admin.close().await;
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn pg_task_status_honesty_gate_blocks_schema_81_events_until_contract() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(
            Store::open_postgres((*pool).clone(), space)
                .await
                .expect("open postgres store"),
        );
        let projected = record.open_projected().await.unwrap();
        let (owner, group, root, task) = (Id::new(), Id::new(), Id::new(), Id::new());
        projected
            .append(AppendRequest::new(
                Id::new(),
                "task-seed".to_owned(),
                vec![
                    joined(owner, "Ada"),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Team"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": root, "chat": group, "text": "root"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({
                            "task": task,
                            "group": group,
                            "root_message": root,
                            "owner": owner,
                            "state": "ready",
                        }),
                    ),
                ],
            ))
            .await
            .unwrap();
        assert!(
            projected.task_status_honesty_writable().await.unwrap(),
            "a fresh schema 81 space allows honest lifecycle writes"
        );

        sqlx::query("UPDATE neha_schema SET min_reader_version = 80")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("UPDATE meta SET value = '80' WHERE key = 'min_reader_version'")
            .execute(&admin)
            .await
            .unwrap();
        assert!(
            !projected.task_status_honesty_writable().await.unwrap(),
            "min_reader_version < 81 must refuse schema 81 Task writes"
        );
        // A schema-80-safe transition succeeds with `source` omitted.
        projected
            .append(AppendRequest::new(
                Id::new(),
                "claim".to_owned(),
                vec![EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::User(owner),
                    json!({
                        "task": task,
                        "state": "claimed",
                        "run": Id::new(),
                        "bot": Id::new(),
                        "by": owner,
                        "source": "user",
                    }),
                )],
            ))
            .await
            .unwrap();
        let events = projected
            .reader()
            .events_from(Seq::ZERO, 100)
            .await
            .unwrap()
            .events;
        let claimed = events
            .iter()
            .find(|event| event.kind == EventKind::TaskStateChanged)
            .expect("the claimed event");
        assert!(
            claimed.data.get("source").is_none(),
            "the N-1 window must omit TaskStateChanged.source"
        );
        // InProgress (on both TaskCreated and TaskStateChanged) is refused while schema 80 readers still exist.
        let refused_create = projected
            .append(AppendRequest::new(
                Id::new(),
                "create-in-progress".to_owned(),
                vec![EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(owner),
                    json!({
                        "task": Id::new(),
                        "group": group,
                        "root_message": root,
                        "owner": owner,
                        "state": "in_progress",
                    }),
                )],
            ))
            .await
            .expect_err("schema 80 readers cannot decode TaskCreated(in_progress)");
        assert!(
            matches!(refused_create, StoreError::UpgradeRequired { .. }),
            "{refused_create:?}"
        );
        let refused = projected
            .append(AppendRequest::new(
                Id::new(),
                "in-progress".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        Author::Bot(Id::new()),
                        json!({
                            "task": task,
                            "state": "in_progress",
                            "by": owner,
                            "source": "runtime",
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .expect_err("schema 80 readers cannot decode in_progress");
        assert!(
            matches!(refused, StoreError::UpgradeRequired { .. }),
            "{refused:?}"
        );

        sqlx::query("UPDATE neha_schema SET min_reader_version = 81")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("UPDATE meta SET value = '81' WHERE key = 'min_reader_version'")
            .execute(&admin)
            .await
            .unwrap();
        assert!(projected.task_status_honesty_writable().await.unwrap());
        projected
            .append(AppendRequest::new(
                Id::new(),
                "in-progress-after-contract".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        Author::Bot(Id::new()),
                        json!({
                            "task": task,
                            "state": "in_progress",
                            "by": owner,
                            "source": "runtime",
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
        let view = projected
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .expect("the Task");
        assert_eq!(view.state, neha::record::TaskState::InProgress);
        assert_eq!(
            view.state_history.as_ref().unwrap().last().unwrap().source,
            neha::record::TaskTransitionSource::Runtime
        );

        drop(projected);
        let record = Arc::try_unwrap(record).ok().expect("single record handle");
        record.close().await.unwrap();
        admin.close().await;
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn pg_paused_task_and_user_stop_gate_blocks_schema_84_events_until_contract() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(
            Store::open_postgres((*pool).clone(), space)
                .await
                .expect("open postgres store"),
        );
        let projected = record.open_projected().await.unwrap();
        let (owner, group, root, task, run, bot) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        projected
            .append(AppendRequest::new(
                Id::new(),
                "paused-gate-seed".to_owned(),
                vec![
                    joined(owner, "Ada"),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Team"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": root, "chat": group, "text": "root"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({
                            "task": task,
                            "group": group,
                            "root_message": root,
                            "owner": owner,
                            "state": "ready",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        Author::User(owner),
                        json!({
                            "task": task,
                            "state": "claimed",
                            "run": run,
                            "bot": bot,
                            "by": owner,
                        }),
                    ),
                ],
            ))
            .await
            .unwrap();
        for sql in [
            "UPDATE neha_schema SET min_reader_version = 84",
            "UPDATE meta SET value = '84' WHERE key = 'min_reader_version'",
        ] {
            sqlx::query(sql).execute(&admin).await.unwrap();
        }
        assert!(
            !projected.paused_task_writable().await.unwrap(),
            "min_reader_version < 85 must refuse paused Task writes"
        );

        let refused_paused = projected
            .append(AppendRequest::new(
                Id::new(),
                "paused-gate".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        Author::User(owner),
                        json!({
                            "task": task,
                            "state": "paused",
                            "run": null,
                            "bot": null,
                            "by": owner,
                            "source": "user",
                        }),
                    )
                    .at_version(3),
                ],
            ))
            .await
            .expect_err("schema 84 readers cannot decode paused");
        assert!(
            matches!(refused_paused, StoreError::UpgradeRequired { .. }),
            "{refused_paused:?}"
        );

        let refused_stopped = projected
            .append(AppendRequest::new(
                Id::new(),
                "stop-gate".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "status": "cancelled",
                            "reply": null,
                            "usage": null,
                            "error": null,
                            "stop_cause": "user_stop",
                            "tainted": false,
                            "external_taint": false,
                            "subagents_pending": false,
                        }),
                    )
                    .at_version(2)
                    .acting(owner),
                ],
            ))
            .await
            .expect_err("schema 84 readers cannot decode stop_cause");
        assert!(
            matches!(refused_stopped, StoreError::UpgradeRequired { .. }),
            "{refused_stopped:?}"
        );

        for sql in [
            "UPDATE neha_schema SET min_reader_version = 85",
            "UPDATE meta SET value = '85' WHERE key = 'min_reader_version'",
        ] {
            sqlx::query(sql).execute(&admin).await.unwrap();
        }
        assert!(
            projected.paused_task_writable().await.unwrap(),
            "min_reader_version == 85 enables paused Task writes"
        );
        projected
            .append(AppendRequest::new(
                Id::new(),
                "paused-after-contract".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        Author::User(owner),
                        json!({
                            "task": task,
                            "state": "paused",
                            "run": null,
                            "bot": null,
                            "by": owner,
                            "source": "user",
                        }),
                    )
                    .at_version(3),
                ],
            ))
            .await
            .unwrap();
        let view = projected
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .expect("Task stays in tasks");
        assert_eq!(view.state, neha::record::TaskState::Paused);

        drop(projected);
        let record = Arc::try_unwrap(record).ok().expect("single record handle");
        record.close().await.unwrap();
        admin.close().await;
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn pg_golden_computer_application_policy_replays_and_hydrates_on_cold_open() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = Arc::new(
            Store::open_postgres((*pool).clone(), space)
                .await
                .expect("open postgres store"),
        );
        let projected = record.open_projected().await.unwrap();
        let owner = Id::new();
        let computer = Id::new();
        let t0 = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let t1 = Timestamp::from_microseconds(1_700_000_001_000_000).unwrap();
        let t2 = Timestamp::from_microseconds(1_700_000_002_000_000).unwrap();
        projected
            .append(
                AppendRequest::new(
                    Id::new(),
                    "pg-app-policy:grant".to_owned(),
                    vec![
                        joined(owner, "Ada"),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(owner),
                            json!({
                                "computer": computer,
                                "owner": owner,
                                "kind": "local",
                                "workspace": "/tmp/app-policy",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ComputerAppGrantSet,
                            Author::User(owner),
                            json!({
                                "computer": computer,
                                "app_id": "com.example.notes",
                                "app_name": "Notes",
                                "allow_foreground": false,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ComputerAppGrantSet,
                            Author::User(owner),
                            json!({
                                "computer": computer,
                                "app_id": "com.example.mail",
                                "app_name": "Mail",
                                "allow_foreground": true,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ComputerAppForegroundPolicySet,
                            Author::User(owner),
                            json!({"computer": computer, "require_foreground_consent": true}),
                        ),
                    ],
                )
                .with_at(t0),
            )
            .await
            .unwrap();
        {
            let state = projected.shared_state();
            let guard = state.read().unwrap();
            let view = &guard.computers[&computer];
            assert_eq!(view.app_grants.len(), 2);
            assert_eq!(view.app_grants[0].app_id, "com.example.notes");
            assert_eq!(view.app_grants[0].granted_at, t0);
            assert_eq!(view.require_foreground_consent, Some(true));
        }
        projected
            .append(
                AppendRequest::new(
                    Id::new(),
                    "pg-app-policy:revoke".to_owned(),
                    vec![
                        EventDraft::new(
                            EventKind::ComputerAppGrantRevoked,
                            Author::User(owner),
                            json!({"computer": computer, "app_id": "com.example.notes"}),
                        ),
                        EventDraft::new(
                            EventKind::ComputerAppGrantSet,
                            Author::User(owner),
                            json!({
                                "computer": computer,
                                "app_id": "com.example.mail",
                                "app_name": "Mail Pro",
                                "allow_foreground": false,
                            }),
                        ),
                    ],
                )
                .with_at(t1),
            )
            .await
            .unwrap();
        projected
            .append(
                AppendRequest::new(
                    Id::new(),
                    "pg-app-policy:foreground".to_owned(),
                    vec![EventDraft::new(
                        EventKind::ComputerAppForegroundPolicySet,
                        Author::User(owner),
                        json!({"computer": computer, "require_foreground_consent": false}),
                    )],
                )
                .with_at(t2),
            )
            .await
            .unwrap();
        {
            let state = projected.shared_state();
            let guard = state.read().unwrap();
            let view = &guard.computers[&computer];
            assert_eq!(view.app_grants.len(), 1);
            assert_eq!(view.app_grants[0].app_id, "com.example.mail");
            assert_eq!(view.app_grants[0].app_name, "Mail Pro");
            assert!(!view.app_grants[0].allow_foreground);
            assert_eq!(view.app_grants[0].granted_at, t0);
            assert_eq!(view.require_foreground_consent, Some(false));
        }
        drop(projected);

        let reopened = record.open_projected().await.unwrap();
        let hydrated = reopened.shared_state().read().unwrap().clone();
        let view = &hydrated.computers[&computer];
        assert_eq!(view.app_grants.len(), 1);
        assert_eq!(view.app_grants[0].app_id, "com.example.mail");
        assert_eq!(view.app_grants[0].app_name, "Mail Pro");
        assert!(!view.app_grants[0].allow_foreground);
        assert_eq!(view.app_grants[0].granted_at, t0);
        assert_eq!(view.require_foreground_consent, Some(false));
        let mut replayed = neha_record::state::ReplayState::default();
        record.replay(&mut replayed).await.unwrap();
        neha_record::entities::verify_hot_state_parity(&hydrated, &replayed).unwrap();
        drop(reopened);
        let record = Arc::try_unwrap(record).ok().expect("single record handle");
        record.close().await.unwrap();
        pool.close().await;
    }

    #[tokio::test]
    async fn pg_computer_app_policy_writable_follows_min_reader_version() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(
            Store::open_postgres((*pool).clone(), space)
                .await
                .expect("open postgres store"),
        );
        let projected = record.open_projected().await.unwrap();
        assert!(
            projected.computer_app_policy_writable().await.unwrap(),
            "a fresh schema 82 space allows application policy writes"
        );

        sqlx::query("UPDATE neha_schema SET min_reader_version = 81")
            .execute(&admin)
            .await
            .unwrap();
        assert!(
            !projected.computer_app_policy_writable().await.unwrap(),
            "min_reader_version < 82 must refuse application policy writes"
        );

        sqlx::query("UPDATE neha_schema SET min_reader_version = 82")
            .execute(&admin)
            .await
            .unwrap();
        assert!(
            projected.computer_app_policy_writable().await.unwrap(),
            "min_reader_version == 82 re-enables application policy writes"
        );

        drop(projected);
        let record = Arc::try_unwrap(record).ok().expect("single record handle");
        record.close().await.unwrap();
        admin.close().await;
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn pg_thread_archive_writable_and_append_gate_follow_min_reader_version() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(
            Store::open_postgres((*pool).clone(), space)
                .await
                .expect("open postgres store"),
        );
        let projected = record.open_projected().await.unwrap();
        assert!(
            projected.thread_archive_writable().await.unwrap(),
            "a fresh schema 84 space allows Thread archive writes"
        );

        for sql in [
            "UPDATE neha_schema SET min_reader_version = 83",
            "UPDATE meta SET value = '83' WHERE key = 'min_reader_version'",
        ] {
            sqlx::query(sql).execute(&admin).await.unwrap();
        }
        assert!(
            !projected.thread_archive_writable().await.unwrap(),
            "min_reader_version < 84 must refuse Thread archive writes"
        );
        let owner = Id::new();
        let chat = Id::new();
        let thread = Id::new();
        let error = projected
            .append(AppendRequest::new(
                Id::new(),
                "thread-archive-gate".to_owned(),
                vec![
                    joined(owner, "Ada"),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": chat, "owner": owner, "name": "Archive Gate"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": thread, "chat": chat, "text": "root"}),
                    ),
                    EventDraft::new(
                        EventKind::ThreadArchived,
                        Author::User(owner),
                        json!({"chat": chat, "thread": thread, "archived": true}),
                    ),
                ],
            ))
            .await
            .unwrap_err();
        assert!(
            matches!(
                error,
                crate::store::StoreError::UpgradeRequired { ref kind }
                    if kind == "neha.thread.archived"
            ),
            "unexpected error: {error:?}"
        );

        for sql in [
            "UPDATE neha_schema SET min_reader_version = 84",
            "UPDATE meta SET value = '84' WHERE key = 'min_reader_version'",
        ] {
            sqlx::query(sql).execute(&admin).await.unwrap();
        }
        assert!(
            projected.thread_archive_writable().await.unwrap(),
            "min_reader_version == 84 re-enables Thread archive writes"
        );

        drop(projected);
        let record = Arc::try_unwrap(record).ok().expect("single record handle");
        record.close().await.unwrap();
        admin.close().await;
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn pg_mcp_user_oauth_clients_writable_and_append_gate_follow_min_reader_version() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(
            Store::open_postgres((*pool).clone(), space)
                .await
                .expect("open postgres store"),
        );
        let projected = record.open_projected().await.unwrap();
        let owner = Id::new();
        let member = Id::new();
        let server = Id::new();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "mcp-oauth-seed".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    joined(member, "Bob"),
                    EventDraft::new(
                        EventKind::McpServerAdded,
                        Author::User(owner),
                        json!({
                            "server": server,
                            "name": "gmail",
                            "url": "https://gmail.example.com/mcp",
                            "scope": "space",
                            "by": owner,
                        }),
                    ),
                ],
            ))
            .await
            .unwrap();
        assert!(
            projected.mcp_user_oauth_clients_writable().await.unwrap(),
            "a fresh schema 86 space allows per-member OAuth client writes"
        );

        for sql in [
            "UPDATE neha_schema SET min_reader_version = 85",
            "UPDATE meta SET value = '85' WHERE key = 'min_reader_version'",
        ] {
            sqlx::query(sql).execute(&admin).await.unwrap();
        }
        assert!(
            !projected.mcp_user_oauth_clients_writable().await.unwrap(),
            "min_reader_version < 86 must refuse per-member OAuth client writes"
        );

        let set_event = |client_id: &str, user: Option<Id>, scope: &str| {
            let mut data = json!({
                "server": server,
                "client_id": client_id,
                "has_secret": false,
                "auth_method": "none",
                "by": member,
                "scope": scope,
            });
            if let Some(user) = user {
                data["user"] = json!(user);
            }
            EventDraft::new(EventKind::McpOAuthClientSet, Author::User(member), data)
        };
        let refused = projected
            .append(AppendRequest::new(
                Id::new(),
                "mcp-oauth-user-gate".to_owned(),
                vec![set_event("member-client", Some(member), "user")],
            ))
            .await
            .expect_err("schema 85 readers cannot decode a personal override");
        assert!(
            matches!(
                refused,
                StoreError::UpgradeRequired { ref kind }
                    if kind == EventKind::McpOAuthClientSet.as_str()
            ),
            "unexpected error: {refused:?}"
        );

        let mut explicit_null = set_event("space-client", None, "space").data;
        explicit_null["user"] = serde_json::Value::Null;
        let refused_null = projected
            .append(AppendRequest::new(
                Id::new(),
                "mcp-oauth-null-gate".to_owned(),
                vec![EventDraft::new(
                    EventKind::McpOAuthClientSet,
                    Author::User(member),
                    explicit_null,
                )],
            ))
            .await
            .expect_err("schema 85 deny_unknown_fields refuses an explicit null user");
        assert!(
            matches!(refused_null, StoreError::UpgradeRequired { .. }),
            "unexpected error: {refused_null:?}"
        );

        projected
            .append(AppendRequest::new(
                Id::new(),
                "mcp-oauth-space-allowed".to_owned(),
                vec![set_event("space-client", None, "space")],
            ))
            .await
            .expect("a server-level client event without user stays writable");

        for sql in [
            "UPDATE neha_schema SET min_reader_version = 86",
            "UPDATE meta SET value = '86' WHERE key = 'min_reader_version'",
        ] {
            sqlx::query(sql).execute(&admin).await.unwrap();
        }
        assert!(
            projected.mcp_user_oauth_clients_writable().await.unwrap(),
            "min_reader_version == 86 enables per-member OAuth client writes"
        );
        projected
            .append(AppendRequest::new(
                Id::new(),
                "mcp-oauth-user-allowed".to_owned(),
                vec![set_event("member-client", Some(member), "user")],
            ))
            .await
            .expect("schema 86 admits a personal override");
        {
            let state = projected.shared_state();
            let guard = state.read().unwrap();
            let view = guard.mcp(server).unwrap();
            assert_eq!(
                view.user_oauth_clients.get(&member).unwrap().client_id,
                "member-client"
            );
        }
        drop(projected);

        let reopened = record.open_projected().await.unwrap();
        let hydrated = reopened.shared_state().read().unwrap().clone();
        let view = hydrated.mcp(server).unwrap();
        assert_eq!(
            view.user_oauth_clients.get(&member).unwrap().client_id,
            "member-client",
            "cold open hydrates the per-member OAuth client map"
        );
        drop(reopened);
        let record = Arc::try_unwrap(record).ok().expect("single record handle");
        record.close().await.unwrap();
        admin.close().await;
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }
}
