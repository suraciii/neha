//! SQLite and PostgreSQL integration tests for the projected store.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use sqlx::Row;

use neha::id::Id;
use neha::record::{Author, Event, EventDraft, EventKind, StandingTrigger, StandingWorkAdded};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_record::projection::ProjectionTrust;
use neha_record::state::{BotView, ChatView, State, UserView};
use serde_json::json;
use tempfile::tempdir;

use crate::store::Projection;
use crate::store::*;
use crate::store::{ContinuationWrite, Store, StoreError, VaultValueWrite};

fn sqlite_db_path(directory: &Path) -> PathBuf {
    directory.join("space.db")
}

async fn sqlite_store() -> (tempfile::TempDir, Arc<Store>, Arc<ProjectedStore>) {
    let directory = tempdir().unwrap();
    let db = sqlite_db_path(directory.path());
    let record = Arc::new(Store::open(&db).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    (directory, record, projected)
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
    let record = Arc::new(Store::open(&db).await.unwrap());
    let reopened = ProjectedStore::open(record).await.unwrap();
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
    let legacy_entities: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_entities")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        legacy_entities, 0,
        "schema 52 SQLite writes must not dual-write into space_entities"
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
    sqlx::query("UPDATE proj_pages SET access = '{not-valid-json' WHERE page_id = ?")
        .bind(page.to_string())
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let db = sqlite_db_path(directory.path());
    let record = Arc::new(Store::open(&db).await.unwrap());
    let reopened = ProjectedStore::open(record.clone()).await.unwrap();
    {
        let shared = reopened.shared_state();
        let state = shared.read().unwrap();
        assert!(state.page_acls.is_empty());
        assert!(state.pages.is_empty());
    }
    assert!(
        reopened.reader().page_by_id(page).await.is_err(),
        "a corrupt proj_pages row must fail closed on SQL read"
    );
    drop(reopened);
    record.rebuild_projections().await.unwrap();
    let rebuilt = ProjectedStore::open(record).await.unwrap();
    let row = rebuilt
        .reader()
        .page_by_id(page)
        .await
        .unwrap()
        .expect("rebuild repairs proj_pages");
    assert_eq!(row.owner, owner);
    assert!(rebuilt.shared_state().read().unwrap().page_acls.is_empty());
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
    async fn count(pool: &sqlx::sqlite::SqlitePool, kind: &str) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM space_entities WHERE kind = ?")
            .bind(kind)
            .fetch_one(pool)
            .await
            .unwrap()
    }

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
    assert_eq!(count(&pool, "task").await, 0);
    let proj_tasks: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proj_tasks")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(proj_tasks, 1);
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
    assert_eq!(count(&pool, "task").await, 0);
    let proj_tasks_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proj_tasks")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(proj_tasks_after, 1);
    pool.close().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_projected_append_orders_work_and_refuses_before_commit() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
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

    let before_state = serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();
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

#[cfg(feature = "postgres")]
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
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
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
    let (users, settings, legacy_entities): (i64, i64, i64) = {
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
        let e = sqlx::query_scalar("SELECT COUNT(*) FROM space_entities")
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
        (u, s, e)
    };
    assert_eq!(users, 1);
    assert_eq!(settings, 1);
    assert_eq!(legacy_entities, 0);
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

    let before_state = serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();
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
        ("space_entities", 0),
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

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_run_finished_deletes_children_under_non_c_collation() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();
    // Pre-contract 51/51 rolling upgrade enables dual-writing active-run child
    // rows into `space_entities` alongside canonical `active_run_entries`.
    sqlx::query("UPDATE neha_schema SET version = 51, min_reader_version = 51")
        .execute(&admin)
        .await
        .unwrap();
    let space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let command = Id::new();
    let message = Id::new();
    let run = Id::new();
    let action = Id::new();
    let steer = Id::new();
    let run_data = json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": command,
        "message": message,
    });
    projected
            .append(AppendRequest::new(
                Id::new(),
                "entity:run-children".to_owned(),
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
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message":message,"chat":chat,"text":"Start"}),
                    ),
                    EventDraft::new(EventKind::RunQueued, Author::Bot(bot), run_data.clone())
                        .acting(owner),
                    EventDraft::new(EventKind::RunStarted, Author::Bot(bot), run_data)
                        .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message":steer,"chat":chat,"text":"Steer"}),
                    ),
                    EventDraft::new(
                        EventKind::RunSteered,
                        Author::User(owner),
                        json!({"run":run,"message":steer}),
                    ),
                    EventDraft::new(
                        EventKind::RunReply,
                        Author::Bot(bot),
                        json!({"run":run,"step":1,"content":"Working","calls":[]}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStep,
                        Author::Bot(bot),
                        json!({"run":run,"step":1,"tool_calls":1}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({
                            "run":run,
                            "step":1,
                            "action":action,
                            "tool":"shell",
                            "arguments":{"command":"true"},
                            "skipped":[{"call":"skip","text":"skipped","index":0}]
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run":run,"step":1,"action":action,"tool":"shell","status":"succeeded","output":"ok"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MemoryAnswered,
                        Author::Bot(bot),
                        json!({"run":run,"step":1,"call":"memory-call","answer":"remembered"}),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();

    let tuple_kinds = [
        "run_reply",
        "run_steer",
        "run_answer",
        "reply_seq",
        "wait_skip",
    ];
    let prefix = format!("[\"{run}\",");
    let pattern = format!("{prefix}%");
    {
        let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
            .await
            .unwrap();
        for kind in tuple_kinds {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_entities WHERE kind = $1 AND entity_id LIKE $2",
            )
            .bind(kind)
            .bind(&pattern)
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(count, 1, "{kind} child was not materialized");
        }
        let retired_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM space_entities WHERE kind IN ('run_step', 'run_action')",
        )
        .fetch_one(tx.conn_mut())
        .await
        .unwrap();
        assert_eq!(retired_count, 0);
    }

    sqlx::query(sqlx::AssertSqlSafe(
        "CREATE COLLATION neha_test_en_us (provider = icu, locale = 'en-US')",
    ))
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(
        "ALTER TABLE space_entities ALTER COLUMN entity_id TYPE TEXT COLLATE neha_test_en_us",
    ))
    .execute(&admin)
    .await
    .unwrap();
    let collation: String = sqlx::query_scalar(
            "SELECT collation_name FROM information_schema.columns \
             WHERE table_schema = $1 AND table_name = 'space_entities' AND column_name = 'entity_id'",
        )
        .bind(&schema)
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(collation, "neha_test_en_us");
    let index_definition: String = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'space_entities_entity_c'",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    assert!(
        index_definition.contains("COLLATE \"C\""),
        "{index_definition}"
    );

    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO space_entities \
                 (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
                 SELECT $1, 'run_reply', '[\"decoy-' || g || '\",1]', 1, '{}', 1 \
                 FROM generate_series(1, 1200) AS g",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    sqlx::query("ANALYZE space_entities")
        .execute(&admin)
        .await
        .unwrap();

    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query("SET LOCAL enable_seqscan = off")
            .execute(tx.conn_mut())
            .await
            .unwrap();
        // Match the writer's transaction-local custom planning. Generic plans
        // have chosen a kind-wide Filter on supported PostgreSQL versions.
        sqlx::query("SET LOCAL plan_cache_mode = force_custom_plan")
            .execute(tx.conn_mut())
            .await
            .unwrap();
        let upper = format!("[\"{run}\"-");
        let prepare_sql = format!(
            "PREPARE entity_child_delete_test(uuid, text, text, text) AS {}",
            crate::entities::RUN_CHILDREN_DELETE_SQL
        );
        sqlx::query(sqlx::AssertSqlSafe(prepare_sql.as_str()))
            .execute(tx.conn_mut())
            .await
            .unwrap();
        let literal = |text: &str| format!("E'{}'", text.replace('\\', "\\\\").replace('\'', "''"));
        let execute_sql = format!(
            "EXECUTE entity_child_delete_test({}, {}, {}, {})",
            literal(space.as_uuid().to_string().as_str()),
            literal("run_reply"),
            literal(&prefix),
            literal(&upper)
        );
        sqlx::query("SAVEPOINT entity_plan_probe")
            .execute(tx.conn_mut())
            .await
            .unwrap();
        for _ in 0..5 {
            sqlx::query(sqlx::AssertSqlSafe(execute_sql.as_str()))
                .execute(tx.conn_mut())
                .await
                .unwrap();
        }
        sqlx::query("ROLLBACK TO SAVEPOINT entity_plan_probe")
            .execute(tx.conn_mut())
            .await
            .unwrap();
        let plan_rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "EXPLAIN (FORMAT TEXT) {execute_sql}"
        )))
        .fetch_all(tx.conn_mut())
        .await
        .unwrap();
        let plan = plan_rows
            .iter()
            .map(|row| row.get::<String, _>("QUERY PLAN"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(plan.contains("space_entities_entity_c"), "{plan}");
        let index_cond = plan
            .lines()
            .find(|line| line.contains("Index Cond"))
            .unwrap_or_else(|| panic!("missing Index Cond:\n{plan}"));
        assert!(index_cond.contains("entity_id"), "{plan}");
        assert!(
            !plan
                .lines()
                .any(|line| line.contains("Filter:") && line.contains("entity_id")),
            "{plan}"
        );
        tx.commit().await.unwrap();
    }

    projected
        .append(AppendRequest::new(
            Id::new(),
            "entity:run-finished".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run":run,"status":"succeeded"}),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    {
        let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
            .await
            .unwrap();
        for kind in tuple_kinds {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_entities WHERE kind = $1 AND entity_id LIKE $2",
            )
            .bind(kind)
            .bind(&pattern)
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(count, 0, "{kind} child survived RunFinished");
        }
        let active_run_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM space_entities WHERE kind = 'active_run' AND entity_id = $1",
        )
        .bind(run.to_string())
        .fetch_one(tx.conn_mut())
        .await
        .unwrap();
        assert_eq!(active_run_count, 0, "active_run survived RunFinished");
        let decoys: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM space_entities WHERE kind = 'run_reply' \
                 AND entity_id LIKE '[\"decoy-%'",
        )
        .fetch_one(tx.conn_mut())
        .await
        .unwrap();
        assert_eq!(decoys, 1200, "prefix delete must keep unrelated rows");
    }
    admin.close().await;
    pool.close().await;
    crate::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_passivation_checkpoints_the_latest_state_and_wakeup() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let user = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let work = Id::new();
    let now = Timestamp::UNIX_EPOCH;
    let due = Timestamp::from_microseconds(now.as_microseconds() + 86_400_000_000).unwrap();
    let added = StandingWorkAdded {
        work,
        bot,
        conversation: chat,
        creator: user,
        name: "daily".to_owned(),
        trigger: StandingTrigger::Schedule(neha::record::StandingSchedule {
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
                        EventKind::StandingWorkAdded,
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
    let reopened = ProjectedStore::open(Arc::new(
        Store::open_postgres((*pool).clone(), space).await.unwrap(),
    ))
    .await
    .unwrap();
    assert_eq!(
        reopened.shared_state().read().unwrap().standing_work[&work].next_due,
        Some(due)
    );
    reopened.checkpoint().await.unwrap();
    let (state, seq) = crate::store::postgres::load_projection(&pool, space)
        .await
        .unwrap();
    assert_eq!(seq, Seq::from_i64(5).unwrap());
    assert_eq!(state.standing_work[&work].next_due, Some(due));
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
async fn standing_wakeup_from_the_plan_matches_the_full_state() {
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
            workspace_dir: None,
            description: None,
            id: bot,
            owner: user,
            access: neha::record::BotAccess::OwnerOnly,
            manage_bots: false,
            name: "Scout".to_owned(),
            computer: Id::new(),
            chat,
            created: Timestamp::UNIX_EPOCH,
            full_access: false,
            grants: Vec::new(),
            read_grants: Vec::new(),
            thinking: None,
            model: None,
            model_name: None,
            skills: Vec::new(),
            mcps: Vec::new(),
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
            waiting: None,
            background: None,
            last_message_preview: None,
        },
    );
    let projected = ProjectedStore::from_state(record, base.clone(), Seq::ZERO).unwrap();
    let now = Timestamp::UNIX_EPOCH;
    let due = Timestamp::from_microseconds(now.as_microseconds() + 86_400_000_000).unwrap();
    let added = StandingWorkAdded {
        work,
        bot,
        conversation: chat,
        creator: user,
        name: "daily".to_owned(),
        trigger: StandingTrigger::Schedule(neha::record::StandingSchedule {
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
                        EventKind::StandingWorkAdded,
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
async fn entities_only_open_evicts_cold_history_and_serves_preloaded_writes() {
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

    // Hot state evicted cold history, the 6 large collections, and the terminal Run immediately.
    {
        let shared = projected.shared_state();
        let hot = shared.read().unwrap();
        assert!(hot.messages.is_empty());
        assert!(hot.pages.is_empty());
        assert!(hot.group_threads.is_empty());
        assert!(!hot.runs.contains_key(&finished_run));
        assert!(hot.page_acls.is_empty());
    }
    assert!(
        projected.reader().page_by_id(page).await.unwrap().is_some(),
        "evicted Page stays readable via SQL proj_pages"
    );

    // 2. Subsequent writes over evicted Hot state succeed via SQL PreloadBatch:
    //    reply to the evicted root message, update and delete the evicted Page,
    //    and start an active Run whose last_activity must survive cold reopen.
    let t2 = Timestamp::from_microseconds(2_000_000).unwrap();
    projected
        .append(
            AppendRequest::new(
                Id::new(),
                "2c4b:preload-writes".to_owned(),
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
    //    leaves cold history empty, and matches full event replay parity.
    drop(projected);
    let reopened = ProjectedStore::open(record.clone()).await.unwrap();
    let hydrated = reopened.shared_state().read().unwrap().clone();
    assert!(hydrated.messages.is_empty());
    assert!(hydrated.files.is_empty());
    assert!(hydrated.pages.is_empty());
    assert!(hydrated.group_threads.is_empty());
    assert!(hydrated.compactions.is_empty());
    assert!(hydrated.standing_firings.is_empty());
    assert!(!hydrated.runs.contains_key(&finished_run));
    assert!(hydrated.runs.contains_key(&active_run));
    assert_eq!(hydrated.run_activity.get(&active_run), Some(&t2));
    assert!(!hydrated.page_acls.contains_key(&page));

    let mut replayed = State::default();
    record.replay(&mut replayed).await.unwrap();
    crate::entities::verify_hot_state_parity(&hydrated, &replayed).unwrap();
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

    let added = StandingWorkAdded {
        work,
        bot,
        conversation: chat,
        creator: owner,
        name: "watcher".to_owned(),
        trigger: StandingTrigger::Watch(neha::record::StandingWatch {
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
                        EventKind::StandingWorkAdded,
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
                            "origin": "standing_work",
                            "standing_work": work,
                            "quiet": true,
                            "standing_scheduled_at": scheduled_at,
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
            .standing_admissions_in_window(window_start, t1, None)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        projected
            .record()
            .reader()
            .standing_admissions_in_window(window_start, t1, Some(check_run))
            .await
            .unwrap(),
        0
    );

    // Watcher escalation queues the non-quiet Run and writes StandingWorkFired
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
                            "origin": "standing_work",
                            "standing_work": work,
                            "quiet": false,
                            "standing_scheduled_at": scheduled_at,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::StandingWorkFired,
                        Author::Bot(bot),
                        serde_json::to_value(neha::record::StandingWorkFired {
                            work,
                            scheduled_at,
                            manual: false,
                            outcome: neha::record::StandingOutcome::Started {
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
            .standing_admissions_in_window(window_start, t2, None)
            .await
            .unwrap(),
        1,
        "Watcher escalation must reuse the quiet check's admission slot"
    );

    drop(projected);
    let reopened = ProjectedStore::open(record.clone()).await.unwrap();
    let hydrated = reopened.shared_state().read().unwrap().clone();
    let mut replayed = State::default();
    record.replay(&mut replayed).await.unwrap();
    crate::entities::verify_hot_state_parity(&hydrated, &replayed).unwrap();
    assert_eq!(
        reopened
            .record()
            .reader()
            .standing_admissions_in_window(window_start, t2, None)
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
async fn a_drain_checkpoint_detects_an_evicted_undelivered_subagent_in_proj_runs() {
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

    // Commit evicted the terminal Subagent Run from Hot `state.runs`, so
    // Hot State alone does not hold it anymore.
    assert!(
        !projected
            .shared_state()
            .read()
            .unwrap()
            .runs
            .contains_key(&child_run),
        "evict_cold_history removes terminal Subagent Runs from Hot state"
    );
    assert!(
        projected.checkpoint_for_drain().await.unwrap(),
        "checkpoint_for_drain must still detect the undelivered Subagent via proj_runs"
    );
}

#[tokio::test]
async fn long_run_keeps_actions_json_empty_and_hydrates_active_screenshot_generations() {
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
    // on one active Run; `proj_runs.actions_json` must stay `"[]"` (O(1)) while
    // `proj_run_actions` persists every action and the in-flight screenshot's
    // `screenshot_generation`.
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
    let actions_json: String =
        sqlx::query_scalar("SELECT actions_json FROM proj_runs WHERE run_id = ?")
            .bind(run.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        actions_json, "[]",
        "100-step Run must keep proj_runs.actions_json O(1) empty"
    );
    let action_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM proj_run_actions WHERE run_id = ?")
            .bind(run.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(action_count, 100);
    let stored_gen: Option<i64> = sqlx::query_scalar(
        "SELECT screenshot_generation FROM proj_run_actions WHERE action_id = ?",
    )
    .bind(screen_action.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        stored_gen.is_some(),
        "active screen action must persist screenshot_generation in proj_run_actions"
    );

    // Cold reopen hydrates all 100 actions + screenshot_generations from
    // `proj_run_actions` and matches full replay identically.
    drop(projected);
    let reopened = ProjectedStore::open(record.clone()).await.unwrap();
    let hydrated = reopened.shared_state().read().unwrap().clone();
    let mut replayed = State::default();
    record.replay(&mut replayed).await.unwrap();
    crate::entities::verify_hot_state_parity(&hydrated, &replayed).unwrap();
    assert_eq!(hydrated.runs[&run].actions.len(), 100);
    assert_eq!(
        hydrated.screenshot_generations.get(&screen_action),
        replayed.screenshot_generations.get(&screen_action)
    );
    assert!(hydrated.screenshot_generations.contains_key(&screen_action));

    // Finishing the Run clears `proj_run_actions.screenshot_generation` to NULL.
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
        "SELECT COUNT(*) FROM proj_run_actions \
         WHERE run_id = ? AND screenshot_generation IS NOT NULL",
    )
    .bind(run.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        remaining_gens, 0,
        "RunFinished must clear proj_run_actions.screenshot_generation"
    );
    // Point-reading the terminal Run via RunSnapshot still reconstructs all 100 actions.
    let snapshot = record.reader().run_snapshot(run).await.unwrap().unwrap();
    assert_eq!(snapshot.run.actions.len(), 100);
    pool.close().await;
}

#[tokio::test]
async fn legacy_retired_standing_admission_and_mcp_call_entities_hydrate_cleanly() {
    let (directory, record, projected) = sqlite_store().await;
    let owner = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "retired-entities:setup".to_owned(),
            vec![joined(owner, "Ada")],
        ))
        .await
        .unwrap();
    let seq = projected.seq().as_i64();
    drop(projected);

    let db_path = sqlite_db_path(directory.path());
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .unwrap();
    for (kind, entity_id, data_json) in [
        (
            "standing_admission",
            Id::new().to_string(),
            json!({"entity": "standing_admission", "run": Id::new(), "at": 1}).to_string(),
        ),
        (
            "mcp_call",
            format!("{}:{}:{}:tool", Id::new(), owner, Id::new()),
            json!({"entity": "mcp_call", "bot": Id::new(), "acting": owner, "server": Id::new(), "tool": "tool"}).to_string(),
        ),
    ] {
        sqlx::query(
            "INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
             VALUES (?, ?, 1, ?, ?)",
        )
        .bind(kind)
        .bind(entity_id)
        .bind(data_json)
        .bind(seq)
        .execute(&pool)
        .await
        .unwrap();
    }
    pool.close().await;

    let metadata = record.projection_metadata().await.unwrap();
    assert_eq!(
        metadata.trust(crate::schema::build_schema_version()),
        ProjectionTrust::Trusted,
        "legacy standing_admission and mcp_call rows must hydrate cleanly without Rebuild"
    );
    let reopened = ProjectedStore::open(record.clone()).await.unwrap();
    let hydrated = reopened.shared_state().read().unwrap().clone();
    let mut replayed = State::default();
    record.replay(&mut replayed).await.unwrap();
    crate::entities::verify_hot_state_parity(&hydrated, &replayed).unwrap();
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
        sqlx::query_scalar::<_, String>(
            "SELECT value FROM meta WHERE key = 'used_bot_workspace_dirs'",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before = read(pool.clone()).await;
    assert!(
        before.contains("scout"),
        "the deleted Bot's folder is written beside the marker: {before}"
    );
    drop(projected);
    let db = sqlite_db_path(directory.path());
    let record = Arc::new(Store::open(&db).await.unwrap());
    let reopened = ProjectedStore::open(record).await.unwrap();
    let after = read(pool).await;
    assert_eq!(
        after, before,
        "a cold open keeps the marker-side tombstone for the Bot's folder"
    );
    drop(reopened);
}
