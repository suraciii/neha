use super::SqlError;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use crate::schema::SCHEMA_VERSION;
use neha::record::{Author, EventDraft, EventKind};
use neha::seq::Seq;
use serde_json::json;
use tokio::sync::Notify;
use uuid::Uuid;

use super::*;
use crate::postgres::lease::{
    expire_lease_for_test, fencing_token_for_test, stop_heartbeat_for_test,
};
use crate::postgres::{drop_test_schema, test_admin_pool, test_pool, test_pool_shared_space};

async fn open_record(pool: PgPool, space: Id) -> Arc<PostgresStore> {
    Arc::new(PostgresStore::open(pool, space).await.unwrap())
}

async fn persisted_wakeup(pool: &PgPool, space: Id) -> Option<Timestamp> {
    crate::postgres::cluster::next_wakeup(pool, space)
        .await
        .unwrap()
}

/// Appends a minimal valid Space with one far-future Automation.
async fn append_standing_setup(
    record: &crate::store::ProjectedStore,
    owner: Id,
    computer: Id,
    bot: Id,
    chat: Id,
    work: Id,
    due: Timestamp,
) {
    record
            .append(AppendRequest::new(
                Id::new(),
                "archive-open:setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/workspace"}),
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
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "bot": bot,
                            "conversation": chat,
                            "creator": owner,
                            "name": "Later",
                            "prompt": "check",
                            "trigger": {"kind": "schedule", "at": due},
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
}

async fn insert_standing_seed(
    pool: &PgPool,
    space: Id,
    work: Id,
    seed: &crate::store::read::automation_baseline_fixture::Seed,
) {
    let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
    if seed.legacy {
        sqlx::query(
            "INSERT INTO runs (\
                 space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                 quiet, standing_work_id, standing_scheduled_at, status, seq, usage_seq, \
                 cwd_writable, usage_uncached_input, usage_cache_read, usage_cache_write, \
                 usage_output, usage_reasoning, usage_web_search_requests, steps_json, plan_json\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'automation', $8, $9, $10, $11, \
                 $12, 0, 0, 0, 0, 0, 0, 0, 0, '[]', '[]')",
        )
        .bind(*space.as_uuid())
        .bind(seed.run.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(seed.quiet)
        .bind(work.to_string())
        .bind(seed.scheduled_at)
        .bind(seed.status)
        .bind(seed.seq)
        .execute(tx.conn_mut())
        .await
        .unwrap();
    } else {
        sqlx::query(
                "INSERT INTO runs (\
                 space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                 quiet, standing_work_id, standing_scheduled_at, standing_command, \
                 standing_interval, standing_generation, standing_manual, status, seq, \
                 usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, usage_web_search_requests, steps_json, \
                 plan_json\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'automation', $8, $9, $10, $11, \
                 $12, $13, $14, $15, $16, 0, 0, 0, 0, 0, 0, 0, 0, '[]', '[]')",
            )
            .bind(*space.as_uuid())
            .bind(seed.run.to_string())
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(seed.quiet)
            .bind(work.to_string())
            .bind(seed.scheduled_at)
            .bind(seed.command)
            .bind(seed.interval)
            .bind(seed.generation)
            .bind(seed.manual)
            .bind(seed.status)
            .bind(seed.seq)
            .execute(tx.conn_mut())
            .await
            .unwrap();
    }
    for (index, shell_json) in seed.action_shells.iter().enumerate() {
        sqlx::query(
            "INSERT INTO run_actions (\
                 space_id, action_id, run_id, step, seq, tool, arguments_json, finished, status, \
                 output, shell_json, truncated, omitted_bytes\
                 ) VALUES ($1, $2, $3, $4, $5, 'shell', '{}', 1, 'succeeded', '', $6, 0, 0)",
        )
        .bind(*space.as_uuid())
        .bind(Id::new().to_string())
        .bind(seed.run.to_string())
        .bind(i32::try_from(index + 1).unwrap())
        .bind(seed.seq + i64::try_from(index).unwrap())
        .bind(shell_json.as_deref())
        .execute(tx.conn_mut())
        .await
        .unwrap();
    }
    if let Some(outcome) = &seed.outcome_json {
        sqlx::query(
            "INSERT INTO standing_firings \
                 (space_id, work_id, scheduled_at, fired_at, outcome_json, run_id) \
                 VALUES ($1, $2, $3, 0, $4, $5)",
        )
        .bind(*space.as_uuid())
        .bind(work.to_string())
        .bind(seed.firing_scheduled_at)
        .bind(outcome)
        .bind(seed.firing_run_id.map(|id| id.to_string()))
        .execute(tx.conn_mut())
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
}

async fn insert_standing_fixture(
    pool: &PgPool,
    space: Id,
    fixture: &crate::store::read::automation_baseline_fixture::Fixture,
) {
    for seed in &fixture.seeds {
        insert_standing_seed(pool, space, fixture.work, seed).await;
    }
}

async fn automation_stdout(
    pool: &PgPool,
    space: Id,
    request: AutomationBaselineRequest,
) -> Option<String> {
    read_projection_snapshot(pool, space, ReadRequest::AutomationBaseline(request))
        .await
        .unwrap()
        .automation_baseline()
        .unwrap()
        .map(|shell| shell.stdout)
}

#[tokio::test]
async fn postgres_standing_baseline_is_space_scoped_and_legacy_safe() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let other_space = Id::new();
    let fixture = crate::store::read::automation_baseline_fixture::contract_fixture();
    insert_standing_fixture(&pool, other_space, &fixture).await;
    assert_eq!(
        automation_stdout(&pool, space, fixture.request(100, false)).await,
        None,
        "another Space's baseline is invisible through the runtime RLS role"
    );

    for fixture in [
        crate::store::read::automation_baseline_fixture::legacy_fixture(),
        crate::store::read::automation_baseline_fixture::mixed_legacy_fixture(),
        crate::store::read::automation_baseline_fixture::malformed_fixture(false),
        crate::store::read::automation_baseline_fixture::malformed_fixture(true),
    ] {
        insert_standing_fixture(&pool, space, &fixture).await;
        assert_eq!(
            automation_stdout(&pool, space, fixture.request(100, false)).await,
            None
        );
    }
    pool.close().await;
}

#[tokio::test]
async fn postgres_search_across_bind_chunks_keeps_global_order_and_limit() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let chats = (0..=PG_SEARCH_CHAT_CHUNK)
        .map(|_| Id::new())
        .collect::<Vec<_>>();
    let oldest = Id::new();
    let newest = Id::new();
    let middle = Id::new();
    let author = json!({"kind": "user", "id": Id::new()}).to_string();
    let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
    for (message, chat, seq) in [
        (oldest, chats[0], 10_i64),
        (newest, chats[PG_SEARCH_CHAT_CHUNK], 30_i64),
        (middle, chats[1], 20_i64),
    ] {
        sqlx::query(
            "INSERT INTO messages \
                 (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted) \
                 VALUES ($1, $2, $3, $4, 'needle', 'needle', 0, $5, '[]', '[]', 0, 0)",
        )
        .bind(*space.as_uuid())
        .bind(message.to_string())
        .bind(chat.to_string())
        .bind(&author)
        .bind(seq)
        .execute(tx.conn_mut())
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    let reader = PostgresReader::new((*pool).clone(), space);
    let response = reader
        .projection_read(ReadRequest::SearchMessages(MessageSearch {
            query: "needle".to_owned(),
            chats,
            files_only: false,
            since: None,
            until: None,
            before: None,
            limit: 2,
        }))
        .await
        .unwrap();
    let rows = response.search_messages().unwrap();
    assert_eq!(
        rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        [newest, middle]
    );
    drop(reader);
    pool.close().await;
}

#[test]
fn purge_deletes_the_shared_catalog_except_the_fencing_tombstone() {
    assert!(SPACE_TABLES.contains(&"space_leases"));
    let tables: Vec<_> = purge_tables().collect();
    assert_eq!(tables.len(), SPACE_TABLES.len() - 1);
    assert!(!tables.contains(&"space_leases"));
    assert!(tables.contains(&"space_next_wakeups"));
    for table in crate::schema::V37_TABLES {
        assert!(tables.contains(&table), "purge lost {table}");
    }
    for table in crate::schema::V38_TABLES {
        assert!(tables.contains(&table), "purge lost {table}");
    }
    for table in crate::schema::V38_PROJECTION_TABLES {
        assert!(tables.contains(&table), "purge lost {table}");
    }
}

fn event() -> EventDraft {
    EventDraft::new(
        EventKind::InvitationChanged,
        Author::User(Id::new()),
        json!({}),
    )
}

async fn append_events(store: &PostgresStore, count: usize) {
    for _ in 0..count {
        store
            .append(AppendRequest::new(
                Id::new(),
                "postgres:test",
                vec![event()],
            ))
            .await
            .unwrap();
    }
}

async fn insert_routing_run(pool: &PgPool, space: Id, run: Id, chat: Id, title: Option<&str>) {
    let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
    sqlx::query(
        "INSERT INTO runs (\
                 space_id, run_id, chat_id, thread_id, bot_id, acting_id, command_id,\
                 message_id, origin, quiet, status, seq, usage_seq, cwd_writable,\
                 usage_uncached_input, usage_cache_read, usage_cache_write, usage_output,\
                 usage_reasoning, usage_web_search_requests, steps_json, plan_json, delivered,\
                 subagent_title\
              ) VALUES (\
                  $1, $2, $3, NULL, $4, $5, $6, $7, 'user', 0, 'running', 1, 0, 0,\
                  0, 0, 0, 0, 0, 0, '[]', '[]', 0, $8\
             )",
    )
    .bind(*space.as_uuid())
    .bind(run.to_string())
    .bind(chat.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(title)
    .execute(tx.conn_mut())
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn postgres_history_snapshot_is_repeatable_read_and_rls_scoped() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    use crate::store::ProjectedStore;
    use crate::store::read::{history_fixture_events, history_update_events};

    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let store = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
    let projected =
        ProjectedStore::open_with_clock(store, std::sync::Arc::new(crate::store::SystemClock))
            .await
            .unwrap();
    let (events, fixture) = history_fixture_events();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "history:fixture".to_owned(),
            events,
        ))
        .await
        .unwrap();
    let request = {
        let shared = projected.shared_state();
        let state = shared.read().unwrap();
        let mut request = HistoryRequest::for_run(
            state.runs.get(&fixture.run).expect("the fixture Run"),
            &state,
        );
        request.cutoff = Seq::from_i64(100).unwrap();
        request.include_subagent_catalog = true;
        request
    };

    let mut tx = ScopedPgTx::begin_repeatable_read(&pool, space)
        .await
        .unwrap();
    let hook_store = Arc::clone(&projected);
    let hook_fixture = fixture.clone();
    let mut hook = move || -> BoxFuture<'static, ()> {
        let store = Arc::clone(&hook_store);
        let fixture = hook_fixture.clone();
        Box::pin(async move {
            let (content, subagent) = history_update_events(&fixture);
            store
                .append(AppendRequest::new(
                    Id::new(),
                    "history:update:content".to_owned(),
                    content,
                ))
                .await
                .unwrap();
            store
                .append(AppendRequest::new(
                    Id::new(),
                    "history:update:subagent".to_owned(),
                    subagent,
                ))
                .await
                .unwrap();
        })
    };
    let snapshot = reads::read_history_snapshot(&mut tx.exec(), request.clone(), &mut hook)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    assert_eq!(snapshot.messages.len(), 1);
    assert_eq!(snapshot.messages[0].text, "before");
    assert!(snapshot.files.is_empty());
    assert!(snapshot.compactions.is_empty());
    assert_eq!(snapshot.runs.len(), 1);
    assert!(snapshot.run(fixture.child).is_none());

    let fresh = projected
        .record()
        .reader()
        .history_snapshot(request.clone())
        .await
        .unwrap();
    assert_eq!(fresh.messages.len(), 2);
    assert!(fresh.files.contains_key(&(fixture.file, fixture.chat)));
    assert_eq!(fresh.compactions.len(), 1);
    assert!(fresh.run(fixture.child).is_some());

    let wrong_space = PostgresReader::new((*pool).clone(), Id::new());
    assert!(
        wrong_space
            .projection_read(ReadRequest::HistorySnapshot(request))
            .await
            .is_err()
    );
    projected.checkpoint().await.unwrap();
}

#[tokio::test]
async fn postgres_subagent_history_index_is_additive() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = test_pool(&url).await.unwrap();
    let admin = test_admin_pool(&url, &schema).await.unwrap();
    let before: i64 = sqlx::query_scalar("SELECT version FROM neha_schema")
        .fetch_one(&admin)
        .await
        .unwrap();
    sqlx::query("DROP INDEX runs_subagent_history")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("DROP INDEX runs_history")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("DROP INDEX runs_subagent_thread")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("DROP INDEX runs_active_bot")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("DROP INDEX runs_pending_delivery")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("DROP INDEX runs_active_subagent")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("DROP INDEX runs_standing_active")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("DROP INDEX runs_standing_quiet")
        .execute(&admin)
        .await
        .unwrap();
    crate::postgres::initialize(&admin).await.unwrap();
    let after: i64 = sqlx::query_scalar("SELECT version FROM neha_schema")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(after, before);
    let definition: String = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() \
               AND indexname = 'runs_subagent_history'",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    assert!(definition.contains("subagent, chat_id, bot_id, acting_id, seq DESC"));
    let history: String = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'runs_history'",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    assert!(history.contains("COALESCE(started_seq, seq) DESC"));
    let thread: String = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'runs_subagent_thread'",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    assert!(thread.contains("chat_id, thread_id, bot_id, acting_id, subagent, seq DESC"));
    for (index, predicate) in [
        ("runs_active_bot", "subagent IS NULL"),
        ("runs_pending_delivery", "delivered = 0"),
        ("runs_active_subagent", "subagent IS NOT NULL"),
        ("runs_standing_active", "standing_work"),
        ("runs_standing_quiet", "quiet = 1"),
    ] {
        let definition: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
                 WHERE schemaname = current_schema() AND indexname = $1",
        )
        .bind(index)
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(
            definition.contains(predicate),
            "{index} keeps its partial predicate: {definition}"
        );
    }
    admin.close().await;
    pool.close().await;
    drop_test_schema(&url, &schema).await.unwrap();
}

fn spawn_append(
    store: Arc<PostgresStore>,
    fingerprint: &'static str,
    waiting: Arc<AtomicUsize>,
    changed: Arc<Notify>,
) -> tokio::task::JoinHandle<Result<AppendResult, StoreError>> {
    tokio::spawn(async move {
        waiting.fetch_add(1, Ordering::SeqCst);
        changed.notify_one();
        store
            .append(AppendRequest::new(Id::new(), fingerprint, vec![event()]))
            .await
            .map_err(Into::into)
    })
}

async fn wait_for_writers(waiting: &AtomicUsize, changed: &Notify, expected: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let notified = changed.notified();
            if waiting.load(Ordering::SeqCst) >= expected {
                break;
            }
            notified.await;
        }
    })
    .await
    .expect("writers did not reach the write lock");
}

#[tokio::test]
async fn event_reads_wait_for_the_space_fairness_permit() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL read fairness test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let store = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
    let semaphore = space_semaphore(space);
    let held = semaphore
        .clone()
        .acquire_many_owned(semaphore.available_permits() as u32)
        .await
        .unwrap();
    let mut reading = tokio::spawn({
        let store = store.clone();
        async move { store.events_from(Seq::ZERO, 1).await }
    });

    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut reading)
            .await
            .is_err(),
        "an event read must not bypass the per-Space semaphore"
    );
    drop(held);
    tokio::time::timeout(Duration::from_secs(2), reading)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    store.close().await.unwrap();
}

#[tokio::test]
async fn close_releases_the_lease_while_business_permits_are_saturated() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL close fairness test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
    let semaphore = space_semaphore(space);
    let held = semaphore
        .clone()
        .acquire_many_owned(semaphore.available_permits() as u32)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), store.close())
        .await
        .expect("close must not wait for a business permit")
        .unwrap();
    drop(held);
    let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
    let owner: Option<Uuid> =
        sqlx::query_scalar("SELECT owner_pod_id FROM space_leases WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert!(owner.is_none(), "close released the Space lease");
}

#[tokio::test]
async fn routing_reads_requested_rows_and_is_rls_scoped() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL routing test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let other_space = Id::new();
    let run = Id::new();
    let chat = Id::new();
    let other_chat = Id::new();
    let approval = Id::new();
    let task = Id::new();
    let page = Id::new();
    let owner = Id::new();
    let group = Id::new();
    let other_owner = Id::new();
    let other_group = Id::new();
    insert_routing_run(&pool, space, run, chat, Some("Research")).await;
    insert_routing_run(&pool, other_space, run, other_chat, None).await;
    let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
    sqlx::query(
        "INSERT INTO approvals (\
                 space_id, approval_id, run_id, chat_id, bot_id, action_id, tool, summary,\
                 reason, expired, seq, handoff, card_json\
             ) VALUES ($1, $2, $3, $4, $5, $6, 'shell', 'summary', 'rule', 0, 1, 0, '{}')",
    )
    .bind(*space.as_uuid())
    .bind(approval.to_string())
    .bind(run.to_string())
    .bind(chat.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .execute(tx.conn_mut())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tasks (\
                 space_id, task_id, group_id, root_message_id, thread_id, owner_id, state,\
                 created, changed_seq, tags_json, needs_json\
             ) VALUES ($1, $2, $3, $4, $5, $6, 'ready', 0, 1, '[]', '[]')",
    )
    .bind(*space.as_uuid())
    .bind(task.to_string())
    .bind(group.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(owner.to_string())
    .execute(tx.conn_mut())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pages (\
                 space_id, page_id, chat_id, owner_id, bot_id, title, access, read_only,\
                 current_version, media_type, size, sha256, created, updated, seq\
             ) VALUES ($1, $2, $3, $4, $5, 'Page', $6, 1, 1, 'text/html', 1, $7, 0, 0, 1)",
    )
    .bind(*space.as_uuid())
    .bind(page.to_string())
    .bind(chat.to_string())
    .bind(owner.to_string())
    .bind(Id::new().to_string())
    .bind(serde_json::to_string(&PageAccess::Space).unwrap())
    .bind("a".repeat(64))
    .execute(tx.conn_mut())
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let mut tx = ScopedPgTx::begin_space_tx(&pool, other_space)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO approvals (\
                 space_id, approval_id, run_id, chat_id, bot_id, action_id, tool, summary,\
                 reason, expired, seq, handoff, card_json\
             ) VALUES ($1, $2, $3, $4, $5, $6, 'shell', 'summary', 'rule', 0, 1, 0, '{}')",
    )
    .bind(*other_space.as_uuid())
    .bind(approval.to_string())
    .bind(run.to_string())
    .bind(other_chat.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .execute(tx.conn_mut())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tasks (\
                 space_id, task_id, group_id, root_message_id, thread_id, owner_id, state,\
                 created, changed_seq, tags_json, needs_json\
             ) VALUES ($1, $2, $3, $4, $5, $6, 'ready', 0, 1, '[]', '[]')",
    )
    .bind(*other_space.as_uuid())
    .bind(task.to_string())
    .bind(other_group.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(other_owner.to_string())
    .execute(tx.conn_mut())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pages (\
                 space_id, page_id, chat_id, owner_id, bot_id, title, access, read_only,\
                 current_version, media_type, size, sha256, created, updated, seq\
             ) VALUES ($1, $2, $3, $4, $5, 'Page', $6, 0, 1, 'text/html', 1, $7, 0, 0, 1)",
    )
    .bind(*other_space.as_uuid())
    .bind(page.to_string())
    .bind(other_chat.to_string())
    .bind(other_owner.to_string())
    .bind(Id::new().to_string())
    .bind(serde_json::to_string(&PageAccess::OwnerOnly).unwrap())
    .bind("b".repeat(64))
    .execute(tx.conn_mut())
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let ids = RoutingIds {
        runs: vec![run],
        approvals: vec![approval],
        tasks: vec![task],
        pages: vec![page],
        vault_requests: Vec::new(),
        messages: Vec::new(),
    };
    let reader = PostgresReader::new((*pool).clone(), space);
    let routing = reader.routing_for(&ids).await.unwrap();
    assert_eq!(routing.runs.len(), 1);
    assert_eq!(routing.runs[&run].chat, chat);
    assert_eq!(
        routing.runs[&run].subagent_title.as_deref(),
        Some("Research")
    );
    assert_eq!(routing.approvals[&approval].chat, chat);
    assert_eq!(routing.approvals[&approval].run, run);
    assert_eq!(routing.tasks[&task].group, group);
    assert_eq!(routing.pages[&page].owner, owner);
    assert_eq!(routing.pages[&page].access, PageAccess::Space);
    assert!(routing.pages[&page].read_only);

    let other = PostgresReader::new((*pool).clone(), other_space);
    let other = other.routing_for(&ids).await.unwrap();
    assert_eq!(other.runs.len(), 1);
    assert_eq!(other.runs[&run].chat, other_chat);
    assert_eq!(other.runs[&run].subagent_title, None);
    assert_eq!(other.approvals[&approval].chat, other_chat);
    assert_eq!(other.approvals[&approval].run, run);
    assert_eq!(other.tasks[&task].group, other_group);
    assert_eq!(other.pages[&page].owner, other_owner);
    assert_eq!(other.pages[&page].access, PageAccess::OwnerOnly);
    assert!(!other.pages[&page].read_only);
}

#[tokio::test]
async fn passivation_verifies_projection_marker_and_releases_the_lease() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL passivation test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    for table in crate::postgres::RETIRED_SPACE_TABLES {
        let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(table)
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert!(
            !present,
            "fresh schema 39 baseline must not create retired {table}"
        );
    }

    let space = Id::new();
    let record = open_record((*pool).clone(), space).await;
    let store = crate::store::ProjectedStore::open_with_clock(
        record.clone(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();
    let user = Id::new();
    store
        .append(AppendRequest::new(
            Id::new(),
            "passivation:join".to_owned(),
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(user),
                serde_json::json!({ "display_name": "Ada", "is_admin": true }),
            )],
        ))
        .await
        .unwrap();
    store.prepare_passivation().await.unwrap();

    let lease = crate::postgres::cluster::lease_for_test(&pool, space)
        .await
        .unwrap()
        .unwrap();
    assert!(lease.0.is_none(), "passivation releases the writer lease");
}

#[tokio::test]
async fn a_drain_checkpoint_commits_the_due_now_wakeup_and_lease_release_together() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL drain checkpoint test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = open_record((*pool).clone(), space).await;
    let due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();

    record
        .close_projected_releasing_lease(Seq::ZERO, Some(due))
        .await
        .unwrap();

    let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
    let wake: Option<i64> =
        sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_optional(tx.conn_mut())
            .await
            .unwrap();
    assert_eq!(
        wake,
        Some(due.as_microseconds()),
        "the due-now wakeup commits with the release"
    );
    let owner: Option<Uuid> =
        sqlx::query_scalar("SELECT owner_pod_id FROM space_leases WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
    assert!(
        owner.is_none(),
        "the handoff lease is released in the same transaction"
    );
    let draining: bool =
        sqlx::query_scalar("SELECT draining FROM space_leases WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert!(draining, "the released lease is marked draining");
}

#[tokio::test]
async fn a_failed_drain_release_rolls_back_the_due_now_wakeup() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL drain rollback test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = open_record((*pool).clone(), space).await;
    // Steal the lease so the release check fails inside the checkpoint
    // transaction, after the wakeup write.
    {
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        sqlx::query("UPDATE space_leases SET owner_pod_id = NULL WHERE space_id = $1")
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();

    let error = record
        .close_projected_releasing_lease(Seq::ZERO, Some(due))
        .await
        .unwrap_err();

    assert!(
        matches!(error, StoreError::AlreadyOwned),
        "a lost lease refuses the release: {error:?}"
    );
    let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
    let wake: Option<i64> =
        sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_optional(tx.conn_mut())
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        wake, None,
        "the wakeup rolls back with the failed release, so neither lands"
    );
}

#[tokio::test]
async fn a_failed_checkpoint_settles_the_due_now_wakeup_and_release_together() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL drain settle test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = open_record((*pool).clone(), space).await;
    let due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    // A cursor that does not match the record fails the projection check.
    let mismatched = Seq::from_i64(99).unwrap();
    let error = record
        .close_projected_releasing_lease(mismatched, Some(due))
        .await
        .unwrap_err();
    assert!(
        matches!(error, StoreError::FatalProjection(_)),
        "the checkpoint refuses the mismatch: {error:?}"
    );

    // The settle path skips the check that failed and commits the wakeup
    // and the lease release in one transaction.
    record.settle_handoff(due).await.unwrap();

    let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
    let wake: Option<i64> =
        sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_optional(tx.conn_mut())
            .await
            .unwrap();
    assert_eq!(
        wake,
        Some(due.as_microseconds()),
        "the settle writes the due-now wakeup"
    );
    let owner: Option<Uuid> =
        sqlx::query_scalar("SELECT owner_pod_id FROM space_leases WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
    assert!(owner.is_none(), "the settle releases the lease");
    let draining: bool =
        sqlx::query_scalar("SELECT draining FROM space_leases WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert!(draining, "the released lease is marked draining");
}

#[tokio::test]
async fn injected_clock_sets_the_settle_handoff_wakeup() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL injected-clock settle test: \
                 NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = open_record((*pool).clone(), space).await;
    let manual = Arc::new(neha_record::clock::ManualClock::default());
    let due = neha_record::clock::Clock::now(manual.as_ref());
    let clock: Arc<dyn neha_record::clock::Clock> = manual;
    let projected = crate::store::ProjectedStore::open_with_clock(record, clock)
        .await
        .unwrap();
    projected.settle_handoff().await.unwrap();

    let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
    let wake: Option<i64> =
        sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_optional(tx.conn_mut())
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        wake,
        Some(due.as_microseconds()),
        "settle_handoff publishes the wakeup at the injected clock instant"
    );
}

#[tokio::test]
async fn a_settle_after_the_store_closed_still_writes_the_due_now_wakeup() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL drain settle-after-close test: \
                 NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = open_record((*pool).clone(), space).await;
    // An ordinary checkpoint closes the store and releases the lease. A
    // drain failure discovered afterwards must still publish the wakeup:
    // the settle cannot treat the already-released lease as "nothing to do".
    record.close_projected(Seq::ZERO, None).await.unwrap();
    let due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();

    record.settle_handoff(due).await.unwrap();

    let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
    let wake: Option<i64> =
        sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_optional(tx.conn_mut())
            .await
            .unwrap();
    assert_eq!(
        wake,
        Some(due.as_microseconds()),
        "the settle writes the wakeup even after the lease was released"
    );
    let owner: Option<Uuid> =
        sqlx::query_scalar("SELECT owner_pod_id FROM space_leases WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
    assert!(owner.is_none(), "the lease stays released");
    let draining: bool =
        sqlx::query_scalar("SELECT draining FROM space_leases WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert!(draining, "the released lease is marked draining");
}

#[tokio::test]
async fn settle_handoff_refuses_to_overwrite_wakeup_after_another_owner_took_over() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL fenced settle_handoff test: \
                 NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let first = PostgresStore::open((*pool).clone(), space).await.unwrap();

    // Expire the first owner so a second owner takes over with a newer
    // fencing token and writes its own future wakeup.
    stop_heartbeat_for_test(&first.lease).await;
    expire_lease_for_test(&pool, space).await.unwrap();
    let second = PostgresStore::open((*pool).clone(), space).await.unwrap();
    let new_owner_due = Timestamp::from_microseconds(1_900_000_000_000_000).unwrap();
    let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
    cluster::write_next_wakeup(&mut tx, Some(new_owner_due))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // A stale owner settling a failed handoff must be rejected and must
    // leave both the new owner's lease and its wakeup untouched.
    let stale_due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    let error = first.settle_handoff(stale_due).await.unwrap_err();
    assert!(
        matches!(error, SqlError::AlreadyOwned),
        "stale owner settle must fail with AlreadyOwned: {error:?}"
    );
    let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
    let wake: Option<i64> =
        sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_optional(tx.conn_mut())
            .await
            .unwrap();
    assert_eq!(
        wake,
        Some(new_owner_due.as_microseconds()),
        "stale settle must not overwrite the new owner's wakeup"
    );
    let owner: Option<Uuid> =
        sqlx::query_scalar("SELECT owner_pod_id FROM space_leases WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        owner,
        Some(second.lease.owner_pod_id()),
        "stale settle must not disturb the new owner's lease"
    );
}

#[tokio::test]
async fn purge_refuses_a_live_draining_owner_and_accepts_an_expired_one() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL draining purge test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
    store.lease.node().drain().await.unwrap();
    assert!(matches!(
        purge(&pool, space).await,
        Err(SqlError::AlreadyOwned)
    ));

    stop_heartbeat_for_test(&store.lease).await;
    expire_lease_for_test(&pool, space).await.unwrap();
    purge(&pool, space).await.unwrap();
}

#[tokio::test]
async fn runtime_role_cannot_rewrite_or_forget_the_event_log() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL event tamper test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = PostgresStore::open((*pool).clone(), space).await.unwrap();
    record
        .append(AppendRequest::new(Id::new(), "tamper:seed", vec![event()]))
        .await
        .unwrap();

    let (update, delete): (bool, bool) = sqlx::query_as(
        "SELECT has_table_privilege('neha_runtime', 'events', 'UPDATE'), \
                    has_table_privilege('neha_runtime', 'events', 'DELETE')",
    )
    .fetch_one(&*pool)
    .await
    .unwrap();
    assert!(!update, "neha_runtime must not hold UPDATE on events");
    assert!(!delete, "neha_runtime must not hold DELETE on events");

    for statement in [
        "UPDATE events SET data = '{}' WHERE space_id = $1 AND seq = 1",
        "DELETE FROM events WHERE space_id = $1 AND seq = 1",
    ] {
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        let error = sqlx::query(sqlx::AssertSqlSafe(statement))
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .expect_err("the runtime role must be refused");
        assert!(
            error.to_string().contains("permission denied"),
            "unexpected error for {statement}: {error}"
        );
    }

    // The refused writes changed nothing: the append alone is in the log.
    let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
    let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE space_id = $1")
        .bind(*space.as_uuid())
        .fetch_one(tx.conn_mut())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(events, 1);
    record.close().await.unwrap();
}

#[tokio::test]
async fn event_delete_guard_is_executable_only_by_the_owner_and_runtime_role() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL guard ACL test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
    for signature in crate::postgres::schema::EVENT_DELETE_GUARD_SIGNATURES {
        let grantees: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT CASE WHEN a.grantee = 0 \
                                       THEN 'PUBLIC' ELSE pg_get_userbyid(a.grantee) END \
                 FROM pg_proc p, \
                      aclexplode(COALESCE(p.proacl, acldefault('f', p.proowner))) a \
                 WHERE p.oid = to_regprocedure(quote_ident(current_schema()) || '.' || $1) \
                   AND a.privilege_type = 'EXECUTE'",
        )
        .bind(signature)
        .fetch_all(&*pool)
        .await
        .unwrap();
        assert!(
            !grantees.iter().any(|grantee| grantee == "PUBLIC"),
            "PUBLIC must not execute {signature}: {grantees:?}"
        );
        assert!(
            grantees.iter().any(|grantee| grantee == "neha_runtime"),
            "the runtime role must execute {signature}: {grantees:?}"
        );
        let runtime_can: bool = sqlx::query_scalar(
            "SELECT has_function_privilege(\
                    'neha_runtime', \
                    to_regprocedure(quote_ident(current_schema()) || '.' || $1), \
                    'EXECUTE')",
        )
        .bind(signature)
        .fetch_one(&*pool)
        .await
        .unwrap();
        assert!(runtime_can, "neha_runtime must execute {signature}");
    }
    // The Gateway and catalog-reader roles are DBA-created in production.
    // Create them in their production shape with their production catalog
    // grants, then prove neither can execute the guard. A missing role must
    // fail this test instead of silently skipping the assertion. The test
    // passwords match the other PostgreSQL fixtures so a reused database
    // converges on the same shared roles.
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();
    let active_schema = crate::postgres::test_schema_name(&schema);
    let gateway_role_lock = neha_sql::advisory_locks::TEST_GATEWAY_ROLE_LOCK;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "DO $neha$ BEGIN \
               PERFORM pg_advisory_xact_lock({gateway_role_lock}); \
               IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_gateway') THEN \
                 CREATE ROLE neha_gateway LOGIN PASSWORD 'neha_gateway' NOSUPERUSER NOBYPASSRLS; \
               ELSE \
                 ALTER ROLE neha_gateway LOGIN PASSWORD 'neha_gateway' NOSUPERUSER NOBYPASSRLS; \
               END IF; \
               IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_migrate_reader') THEN \
                 CREATE ROLE neha_migrate_reader LOGIN PASSWORD 'neha_migrate' NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE; \
               ELSE \
                 ALTER ROLE neha_migrate_reader LOGIN PASSWORD 'neha_migrate' NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE; \
               END IF; \
             END $neha$;\n\
             GRANT USAGE ON SCHEMA {active_schema} TO neha_gateway, neha_migrate_reader;\n\
             GRANT SELECT ON {active_schema}.cluster_nodes, {active_schema}.space_leases TO neha_gateway;\n\
             GRANT SELECT ON {active_schema}.space_cursors, {active_schema}.space_leases, \
                {active_schema}.space_master_keys, {active_schema}.space_next_wakeups \
                TO neha_migrate_reader;"
        )))
        .execute(&admin)
        .await
        .unwrap();
    for (role, table) in [
        ("neha_gateway", "space_leases"),
        ("neha_migrate_reader", "space_cursors"),
    ] {
        let granted: bool = sqlx::query_scalar("SELECT has_table_privilege($1, $2, 'SELECT')")
            .bind(role)
            .bind(format!("{active_schema}.{table}"))
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert!(
            granted,
            "{role} must hold its production catalog grant on {table}"
        );
    }
    for role in ["neha_gateway", "neha_migrate_reader"] {
        for signature in crate::postgres::schema::EVENT_DELETE_GUARD_SIGNATURES {
            let can: bool = sqlx::query_scalar(
                "SELECT has_function_privilege($1, p.oid, 'EXECUTE') \
                     FROM pg_proc p \
                     WHERE p.oid = to_regprocedure( \
                         quote_ident(current_schema()) || '.' || $2)",
            )
            .bind(role)
            .bind(signature)
            .fetch_one(&*pool)
            .await
            .unwrap();
            assert!(!can, "{role} must not execute {signature}");
        }
    }
    admin.close().await;
    pool.close().await;
    drop_test_schema(&url, &schema).await.unwrap();
}

#[tokio::test]
async fn schema_verification_requires_the_event_delete_guard() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL guard presence test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    const CHILD_ENV: &str = "NEHA_TEST_GUARD_REPAIR_CHILD";
    if std::env::var_os(CHILD_ENV).is_none() {
        // The owner repair path restores the runtime EXECUTE grant only
        // with the production runtime role configured; run it in a child
        // so the environment is not process-global.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "schema_verification_requires_the_event_delete_guard",
                "--nocapture",
            ])
            .env(CHILD_ENV, "1")
            .env("NEHA_TEST_DATABASE_URL", &url)
            .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
            .env_remove("NEHA_PG_GATEWAY_ROLE")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "guard repair child failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION neha_purge_space_events(UUID)")
        .execute(&admin)
        .await
        .unwrap();
    let error = crate::postgres::verify_schema_versions(&pool)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("event-delete guard"), "{error}");
    crate::postgres::initialize(&admin).await.unwrap();
    crate::postgres::verify_schema_versions(&pool)
        .await
        .unwrap();
    admin.close().await;
    pool.close().await;
    drop_test_schema(&url, &schema).await.unwrap();
}

#[tokio::test]
async fn event_delete_guard_requires_a_draining_or_migration_scope() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL event guard test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = PostgresStore::open((*pool).clone(), space).await.unwrap();
    record
        .append(AppendRequest::new(Id::new(), "guard:seed", vec![event()]))
        .await
        .unwrap();

    let refused = {
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        sqlx::query("SELECT neha_purge_space_events($1)")
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
    };
    assert!(
        refused
            .as_ref()
            .is_err_and(|error| error.to_string().contains("not draining")),
        "a live Space must refuse the guard: {refused:?}"
    );

    // On fresh schema 57+, the legacy `neha.migration_resume` GUC bypass is
    // removed: a non-draining Space must refuse the purge guard even when
    // the runtime connection sets that GUC.
    let guc_refused = {
        let mut transaction = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("SELECT set_config('neha.migration_resume', 'events', true)")
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("SELECT neha_purge_space_events($1::uuid)")
            .bind(*space.as_uuid())
            .execute(&mut *transaction)
            .await
    };
    assert!(
        guc_refused
            .as_ref()
            .is_err_and(|error| error.to_string().contains("not draining")),
        "a non-draining Space must reject neha.migration_resume on schema 57+: {guc_refused:?}"
    );

    let guc_batch_refused = {
        let mut transaction = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("SELECT set_config('neha.migration_resume', 'events', true)")
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("SELECT neha_purge_space_events_batch($1::uuid, 100)")
            .bind(*space.as_uuid())
            .execute(&mut *transaction)
            .await
    };
    assert!(
        guc_batch_refused
            .as_ref()
            .is_err_and(|error| error.to_string().contains("not draining")),
        "a non-draining Space must reject neha.migration_resume on batch guard: {guc_batch_refused:?}"
    );

    // Marking the lease draining allows the SECURITY DEFINER purge guard.
    {
        let mut drain_tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        let updated = sqlx::query("UPDATE space_leases SET draining = true WHERE space_id = $1")
            .bind(*space.as_uuid())
            .execute(drain_tx.conn_mut())
            .await
            .unwrap();
        assert_eq!(updated.rows_affected(), 1);
        drain_tx.commit().await.unwrap();
    }
    let mut transaction = pool.begin().await.unwrap();
    sqlx::query("SELECT set_config('neha.space_id', $1, true)")
        .bind(space.to_string())
        .execute(&mut *transaction)
        .await
        .unwrap();
    sqlx::query("SELECT neha_purge_space_events($1::uuid)")
        .bind(*space.as_uuid())
        .execute(&mut *transaction)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
    let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE space_id = $1")
        .bind(*space.as_uuid())
        .fetch_one(tx.conn_mut())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(events, 0);
    record.close().await.unwrap();
}

#[tokio::test]
async fn a_second_writer_is_refused_until_the_lease_expires() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL lease test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let first = PostgresStore::open((*pool).clone(), space).await.unwrap();
    let before = fencing_token_for_test(&pool, space).await.unwrap();
    assert!(matches!(
        PostgresStore::open((*pool).clone(), space).await,
        Err(SqlError::AlreadyOwned)
    ));

    stop_heartbeat_for_test(&first.lease).await;
    expire_lease_for_test(&pool, space).await.unwrap();
    let second = PostgresStore::open((*pool).clone(), space).await.unwrap();
    let after = fencing_token_for_test(&pool, space).await.unwrap();
    assert_eq!(after, before.map(|token| token + 1));
    assert!(matches!(
        first
            .append(AppendRequest::new(Id::new(), "stale", vec![event()]))
            .await,
        Err(SqlError::AlreadyOwned)
    ));
    second.close().await.unwrap();
}

#[tokio::test]
async fn a_fresh_legacy_lease_is_not_taken_over_during_a_rolling_upgrade() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL mixed-version lease test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    {
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        sqlx::query(
            "INSERT INTO space_leases (space_id, owner_id, fencing_token, heartbeat_at) \
                 VALUES ($1, $2, 1, now())",
        )
        .bind(*space.as_uuid())
        .bind(uuid::Uuid::new_v4())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    assert!(matches!(
        PostgresStore::open((*pool).clone(), space).await,
        Err(SqlError::AlreadyOwned)
    ));
    {
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        sqlx::query(
            "UPDATE space_leases SET heartbeat_at = now() - interval '16 seconds' \
                 WHERE space_id = $1",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
    assert_eq!(fencing_token_for_test(&pool, space).await.unwrap(), Some(2));
    store.close().await.unwrap();
}

#[tokio::test]
async fn automation_changes_update_the_wakeup_index_in_the_same_transaction() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL wakeup test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = PostgresStore::open((*pool).clone(), space).await.unwrap();
    let user = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let work = Id::new();
    let mut state = State::default();
    state.users.insert(
        user,
        neha_record::state::UserView {
            id: user,
            display_name: "Ada".to_owned(),
            role: neha::role::Role::Member,
            authenticator: false,
        },
    );
    state.bots.insert(
        bot,
        neha_record::state::BotView {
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
    state.chats.insert(
        chat,
        neha_record::state::ChatView {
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
    let store = crate::store::ProjectedStore::from_state_with_clock(
        Arc::new(record),
        state,
        Seq::ZERO,
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .unwrap();
    let now = Timestamp::now();
    let day = 86_400_000_000;
    let due = Timestamp::from_microseconds(now.as_microseconds() + 2 * day).unwrap();
    let scheduled_at =
        Timestamp::from_microseconds(now.as_microseconds() - 60 * 60 * 1_000_000).unwrap();
    let stale = Timestamp::from_microseconds(scheduled_at.as_microseconds() + day).unwrap();
    let added = neha::record::AutomationAdded {
        work,
        bot,
        conversation: chat,
        creator: user,
        name: "daily".to_owned(),
        trigger: neha::record::AutomationTrigger::Schedule(neha::record::AutomationSchedule {
            at: Some(due),
            ..Default::default()
        }),
        prompt: "do the work".to_owned(),
        time_zone: "UTC".to_owned(),
    };
    store
        .append(AppendRequest::new(
            Id::new(),
            "wakeup:add",
            vec![
                EventDraft::new(
                    EventKind::AutomationAdded,
                    Author::Bot(bot),
                    serde_json::to_value(added).unwrap(),
                )
                .acting(user),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(cluster::next_wakeup(&pool, space).await.unwrap(), Some(due));

    let run = Id::new();
    let command = Id::new();
    let message = Id::new();
    let queued = neha::record::RunQueued {
        subagent: None,
        subagent_title: None,
        subagent_parent: None,
        input: None,
        run,
        chat,
        bot,
        command,
        message,
        settles_command: true,
        allow_silent: false,
        origin: neha::record::RunOrigin::Automation,
        automation: Some(work),
        origin_automation: None,
        quiet: false,
        automation_command: None,
        automation_interval: None,
        automation_generation: None,
        automation_scheduled_at: Some(scheduled_at),
        automation_manual: false,
        automation_instruction: None,
        session_time_zone: None,
        locale: None,
        external_taint: None,
    };
    store
        .append(AppendRequest::new(
            Id::new(),
            "wakeup:queue-automation-run",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    serde_json::to_value(queued).unwrap(),
                )
                .acting(user),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(
        cluster::next_wakeup(&pool, space).await.unwrap(),
        Some(stale)
    );

    store
        .append(AppendRequest::new(
            Id::new(),
            "wakeup:start-automation-run",
            vec![
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    serde_json::json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": command,
                        "message": message
                    }),
                )
                .acting(user),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(cluster::next_wakeup(&pool, space).await.unwrap(), Some(due));

    store
        .append(AppendRequest::new(
            Id::new(),
            "wakeup:remove",
            vec![
                EventDraft::new(
                    EventKind::AutomationRemoved,
                    Author::Bot(bot),
                    serde_json::to_value(neha::record::AutomationRemoved { work }).unwrap(),
                )
                .acting(user),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(cluster::next_wakeup(&pool, space).await.unwrap(), None);
    store.checkpoint().await.unwrap();
}

#[test]
fn every_projection_change_refreshes_the_wakeup_index() {
    for kind in [
        EventKind::AutomationAdded,
        EventKind::AutomationUpdated,
        EventKind::AutomationRemoved,
        EventKind::AutomationFired,
        EventKind::AutomationFingerprint,
        EventKind::AutomationAutoPaused,
        EventKind::AutomationStopped,
        EventKind::BotDeleted,
        EventKind::GroupDeleted,
        EventKind::GroupMemberRemoved,
        EventKind::GroupGrantRevoked,
        EventKind::UserRemoved,
        EventKind::SpaceUpdated,
        EventKind::ApprovalRequested,
        EventKind::ApprovalDecided,
        EventKind::ApprovalExpired,
        EventKind::VaultRequested,
        EventKind::VaultSaved,
        EventKind::VaultDeclined,
        EventKind::VaultAnswered,
        EventKind::CredentialExpired,
        EventKind::QuestionRequested,
        EventKind::QuestionDecided,
        EventKind::QuestionExpired,
        EventKind::RunQueued,
        EventKind::RunStarted,
        EventKind::RunWaiting,
        EventKind::RunResumed,
        EventKind::RunFinished,
    ] {
        assert!(
            event_affects_wakeup(kind),
            "{kind:?} must refresh the wakeup index"
        );
    }
}

#[tokio::test]
async fn two_spaces_keep_independent_cursor_prefixes() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL isolation test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let first_space = Id::new();
    let second_space = Id::new();
    let first = PostgresStore::open((*pool).clone(), first_space)
        .await
        .unwrap();
    let second = PostgresStore::open((*pool).clone(), second_space)
        .await
        .unwrap();
    tokio::join!(append_events(&first, 40), append_events(&second, 55));
    let first_page = first.events_from(Seq::ZERO, 100).await.unwrap();
    let second_page = second.events_from(Seq::ZERO, 100).await.unwrap();
    assert_eq!(first_page.events.len(), 40);
    assert_eq!(second_page.events.len(), 55);
    assert_eq!(first_page.next, Seq::from_i64(40).unwrap());
    assert_eq!(second_page.next, Seq::from_i64(55).unwrap());
    first.close().await.unwrap();
    second.close().await.unwrap();
}

#[tokio::test]
async fn an_independent_reader_sees_only_committed_cursor_prefixes() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL cursor visibility test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
    let reader = store.reader();
    assert!(
        reader
            .events_from(Seq::ZERO, 10)
            .await
            .unwrap()
            .events
            .is_empty()
    );
    store
        .append(AppendRequest::new(
            Id::new(),
            "cursor:commit",
            vec![event()],
        ))
        .await
        .unwrap();
    assert_eq!(
        reader
            .events_from(Seq::ZERO, 10)
            .await
            .unwrap()
            .events
            .len(),
        1
    );
    store.refuse_next_append_before_commit_for_test("cursor:rollback");
    assert!(
        store
            .append(AppendRequest::new(
                Id::new(),
                "cursor:rollback",
                vec![event()]
            ))
            .await
            .is_err()
    );
    let page = reader.events_from(Seq::ZERO, 10).await.unwrap();
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.next, Seq::from_i64(1).unwrap());
    tokio::time::timeout(
        Duration::from_secs(5),
        store.append(AppendRequest::new(
            Id::new(),
            "cursor:after-rollback",
            vec![event()],
        )),
    )
    .await
    .expect("a rolled-back append must release the write lock")
    .unwrap();
    let page = reader.events_from(Seq::ZERO, 10).await.unwrap();
    assert_eq!(page.events.len(), 2);
    assert_eq!(page.next, Seq::from_i64(2).unwrap());
    store.close().await.unwrap();
}

#[tokio::test]
async fn queued_writers_leave_reader_permits_available_and_commit_in_call_order() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL writer-order test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let store = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
    let reader = store.reader();
    let lease = fencing_token_for_test(&pool, space).await.unwrap();
    let permits = store.semaphore.available_permits();
    let waiting = Arc::new(AtomicUsize::new(0));
    let changed = Arc::new(Notify::new());

    let write = store.write_lock.lock().await;
    let first = spawn_append(
        store.clone(),
        "writer-order:first",
        waiting.clone(),
        changed.clone(),
    );
    wait_for_writers(&waiting, &changed, 1).await;
    tokio::task::yield_now().await;
    let second = spawn_append(
        store.clone(),
        "writer-order:second",
        waiting.clone(),
        changed.clone(),
    );
    wait_for_writers(&waiting, &changed, 2).await;
    tokio::task::yield_now().await;

    assert!(
        !first.is_finished(),
        "the first writer must wait for write_lock"
    );
    assert!(
        !second.is_finished(),
        "the second writer must wait for write_lock"
    );
    assert_eq!(
        store.semaphore.available_permits(),
        permits,
        "writers queued on write_lock must not consume reader permits"
    );
    let count: i64 = tokio::time::timeout(Duration::from_secs(5), async {
        let mut tx = ScopedPgTx::begin_read(&pool, space).await?;
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(count)
    })
    .await
    .expect("a reader must not wait for queued writers")
    .unwrap();
    assert_eq!(count, 0);

    drop(write);
    let first = first.await.unwrap().unwrap();
    let second = second.await.unwrap().unwrap();
    assert!(!first.existing);
    assert!(!second.existing);
    assert_eq!(first.events[0].seq, Seq::from_i64(1).unwrap());
    assert_eq!(second.events[0].seq, Seq::from_i64(2).unwrap());
    assert_eq!(store.last_seq().await.unwrap(), Seq::from_i64(2).unwrap());
    assert_eq!(fencing_token_for_test(&pool, space).await.unwrap(), lease);
    let page = reader.events_from(Seq::ZERO, 10).await.unwrap();
    assert_eq!(page.events.len(), 2);
    assert_eq!(page.next, Seq::from_i64(2).unwrap());
    store.close().await.unwrap();
}

#[tokio::test]
async fn cancelling_a_queued_append_leaves_the_record_unchanged() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL writer-cancellation test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let store = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
    let reader = store.reader();
    let waiting = Arc::new(AtomicUsize::new(0));
    let changed = Arc::new(Notify::new());

    let write = store.write_lock.lock().await;
    let cancelled = spawn_append(
        store.clone(),
        "writer:cancelled",
        waiting.clone(),
        changed.clone(),
    );
    wait_for_writers(&waiting, &changed, 1).await;
    tokio::task::yield_now().await;
    cancelled.abort();
    assert!(
        matches!(cancelled.await, Err(error) if error.is_cancelled()),
        "a queued append must be cancellable before it takes a permit"
    );
    assert_eq!(store.last_seq().await.unwrap(), Seq::ZERO);
    assert!(
        reader
            .events_from(Seq::ZERO, 10)
            .await
            .unwrap()
            .events
            .is_empty()
    );

    drop(write);
    store
        .append(AppendRequest::new(
            Id::new(),
            "writer:after-cancel",
            vec![event()],
        ))
        .await
        .unwrap();
    assert_eq!(store.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
    store.close().await.unwrap();
}

#[tokio::test]
async fn a_newer_minimum_reader_version_refuses_the_open() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL reader-version test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
    store.close().await.unwrap();
    {
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        sqlx::query(
            "UPDATE meta SET value = $2 WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(*space.as_uuid())
        .bind((SCHEMA_VERSION + 1).to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    assert!(matches!(
        PostgresStore::open((*pool).clone(), space).await,
        Err(SqlError::Schema(message))
            if message
                == crate::schema::SchemaError::ReaderTooNew {
                    found: SCHEMA_VERSION + 1,
                    supported: SCHEMA_VERSION,
                }
                .to_string()
    ));
    let failed_activation = crate::postgres::cluster::lease_for_test(&pool, space)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        failed_activation.0, None,
        "a failed activation releases its lease"
    );
    {
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        sqlx::query(
            "UPDATE meta SET value = $2 WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(*space.as_uuid())
        .bind(SCHEMA_VERSION.to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    let reopened = PostgresStore::open((*pool).clone(), space).await.unwrap();
    reopened.close().await.unwrap();
}

#[tokio::test]
async fn archive_due_joins_append_refused_rebuild_and_passivation_wakeups() {
    use neha::record::{Author, EventDraft, EventKind};
    use neha::time::Timestamp;

    use crate::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};
    use crate::store::{AppendRequest, ProjectedStore};

    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL archive wakeup test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = open_record((*pool).clone(), space).await;
    record.set_workspace_archive_idle_days(7);

    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let work = Id::new();
    let day = 86_400_000_000_i64;
    let hour = 3_600_000_000_i64;
    let now = Timestamp::now().as_microseconds();
    let automation_due = now + hour;
    let archive_due = now + 2 * hour;
    record
        .upsert_workspace_archive(WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: computer,
            state: WorkspaceArchiveState::Active,
            last_awake_at: archive_due - 7 * day,
            unassigned_since: None,
            archive_generation: 0,
            object_key: None,
            sha256: None,
            bytes: None,
            updated_at: now,
        })
        .await
        .unwrap();
    let projected = ProjectedStore::open_with_clock(
        record.clone(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();
    projected
            .append(AppendRequest::new(
                Id::new(),
                "archive-wakeup:setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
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
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "bot": bot,
                            "conversation": chat,
                            "creator": owner,
                            "name": "Later",
                            "prompt": "check",
                            "trigger": {"kind": "schedule", "at": Timestamp::from_microseconds(automation_due).unwrap()},
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
    // `append_inner` keeps the earlier projection deadline.
    assert_eq!(
        crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap(),
        Some(Timestamp::from_microseconds(automation_due).unwrap())
    );

    // Removing the last Bot accelerates the archive deadline before the
    // Automation one; a non-wakeup commit still refreshes the index.
    let unassigned = now + 5_000_000;
    record
        .record_computer_unassigned(computer, unassigned)
        .await
        .unwrap();
    assert_eq!(
        record.earliest_archive_due_at().await.unwrap(),
        Some(Timestamp::from_microseconds(unassigned).unwrap())
    );
    projected
        .append(AppendRequest::new(
            Id::new(),
            "archive-wakeup:message".to_owned(),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": Id::new(), "chat": chat, "text": "still quiet"}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(
        crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap(),
        Some(Timestamp::from_microseconds(unassigned).unwrap()),
        "append_inner must include the archive deadline"
    );
    drop(projected);

    // Passivating the cold Space must keep the archive deadline alive.
    let projected = ProjectedStore::open_with_clock(
        record.clone(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();
    projected.prepare_passivation().await.unwrap();
    assert_eq!(
        crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap(),
        Some(Timestamp::from_microseconds(unassigned).unwrap()),
        "close_projected_with must merge the archive deadline on passivation"
    );
    let lease = crate::postgres::cluster::lease_for_test(&pool, space)
        .await
        .unwrap()
        .unwrap();
    assert!(lease.0.is_none(), "passivation releases the writer lease");
}

#[tokio::test]
async fn archive_due_schedules_a_cold_space_with_no_projection_wakeup() {
    use crate::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL cold archive wakeup test: \
                 NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = open_record((*pool).clone(), space).await;
    record.set_workspace_archive_idle_days(7);
    let computer = Id::new();
    let due =
        Timestamp::from_microseconds(Timestamp::now().as_microseconds() + 60_000_000).unwrap();
    record
        .upsert_workspace_archive(WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: computer,
            state: WorkspaceArchiveState::Active,
            last_awake_at: due.as_microseconds() - 7 * 86_400_000_000,
            unassigned_since: None,
            archive_generation: 0,
            object_key: None,
            sha256: None,
            bytes: None,
            updated_at: Timestamp::now().as_microseconds(),
        })
        .await
        .unwrap();
    // A cold Space has no Automation or expiry deadline of its own.
    record
        .close_projected_releasing_lease(Seq::ZERO, None)
        .await
        .unwrap();
    assert_eq!(
        crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap(),
        Some(due),
        "the archive deadline alone keeps a cold Space on the scanner"
    );
}

#[tokio::test]
async fn ledger_mutations_refresh_the_authoritative_wakeup() {
    use crate::store::ProjectedStore;

    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL archive-ledger wakeup refresh test: \
                 NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = open_record((*pool).clone(), space).await;
    record.set_workspace_archive_idle_days(7);
    let projected = ProjectedStore::open_with_clock(
        record.clone(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();
    let archives = projected.archives();
    let day = 86_400_000_000_i64;
    let resume = crate::store::archive::ARCHIVE_RESUME_MICROS;
    let computer = Id::new();
    let now0 = Timestamp::now().as_microseconds();
    async fn wakeup(pool: &PgPool, space: Id) -> Option<Timestamp> {
        crate::postgres::cluster::next_wakeup(pool, space)
            .await
            .unwrap()
    }

    // A wake writes the idle deadline without waiting for an event.
    archives
        .record_workspace_awake(computer, now0)
        .await
        .unwrap();
    assert_eq!(
        wakeup(&pool, space).await,
        Some(Timestamp::from_microseconds(now0 + 7 * day).unwrap())
    );
    // Unassignment accelerates the deadline immediately; clearing it
    // returns to the idle window.
    let unassigned = now0 + 5_000_000;
    archives
        .record_computer_unassigned(computer, unassigned)
        .await
        .unwrap();
    assert_eq!(
        wakeup(&pool, space).await,
        Some(Timestamp::from_microseconds(unassigned).unwrap()),
        "unassigned acceleration reaches space_next_wakeups without an event"
    );
    archives
        .clear_computer_unassigned(computer, now0 + 6_000_000)
        .await
        .unwrap();
    assert_eq!(
        wakeup(&pool, space).await,
        Some(Timestamp::from_microseconds(now0 + 7 * day).unwrap())
    );
    // Activity refreshes active due without clearing a concurrent
    // unassign shortcut; the min formula still picks the earlier one.
    let far_unassigned = now0 + 30 * day;
    archives
        .record_computer_unassigned(computer, far_unassigned)
        .await
        .unwrap();
    assert_eq!(
        wakeup(&pool, space).await,
        Some(Timestamp::from_microseconds(now0 + 7 * day).unwrap())
    );
    let active_at = now0 + 6_200_000;
    assert!(
        archives
            .record_workspace_activity(computer, active_at)
            .await
            .unwrap()
    );
    let active_row = archives
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(active_row.unassigned_since, Some(far_unassigned));
    assert_eq!(
        wakeup(&pool, space).await,
        Some(Timestamp::from_microseconds(active_at + 7 * day).unwrap()),
        "activity preserves unassigned_since and refreshes the active idle deadline"
    );
    // Deferral advances the persistent idle clock and refreshes wakeups.
    let deferred = now0 + 6_500_000;
    assert!(
        archives
            .defer_workspace_archive(computer, deferred)
            .await
            .unwrap()
    );
    assert_eq!(
        wakeup(&pool, space).await,
        Some(Timestamp::from_microseconds(deferred + 7 * day).unwrap()),
        "defer moves the wakeup index to the next idle window"
    );

    // An archive start publishes the short in-flight resume deadline.
    let begin = now0 + 7_000_000;
    let first_key = "spaces/s/workspaces/c/gen-1-nonce.tar.gz";
    let generation = archives
        .begin_workspace_archive(computer, begin, first_key.to_owned())
        .await
        .unwrap()
        .expect("the active row starts archiving");
    assert_eq!(generation, 1);
    assert_eq!(
        wakeup(&pool, space).await,
        Some(Timestamp::from_microseconds(begin + resume).unwrap())
    );
    // Defer only applies to active rows, so the in-flight resume deadline
    // is unchanged while the transfer runs.
    assert!(
        !archives
            .defer_workspace_archive(computer, begin + 1)
            .await
            .unwrap()
    );
    assert_eq!(
        wakeup(&pool, space).await,
        Some(Timestamp::from_microseconds(begin + resume).unwrap())
    );

    // A failed archive persists the idle clock from the failure instant
    // and immediately refreshes the wakeup index to that later deadline.
    let fail = now0 + 8_000_000;
    assert!(
        archives
            .fail_workspace_archive(computer, generation, fail)
            .await
            .unwrap()
    );
    let failed = archives
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(failed.last_awake_at, fail);
    assert_eq!(failed.unassigned_since, None);
    assert_eq!(
        wakeup(&pool, space).await,
        Some(Timestamp::from_microseconds(fail + 7 * day).unwrap()),
        "a failed archive is not retried until the idle window elapses"
    );

    // A verified archive removes the wakeup entirely; a restore start
    // publishes a resume deadline and its completion restores the idle one.
    let begin_second = now0 + 9_000_000;
    let second_key = "spaces/s/workspaces/c/gen-2-nonce.tar.gz";
    let generation = archives
        .begin_workspace_archive(computer, begin_second, second_key.to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(generation, 2);
    assert_eq!(
        wakeup(&pool, space).await,
        Some(Timestamp::from_microseconds(begin_second + resume).unwrap())
    );
    let completed = now0 + 10_000_000;
    assert!(
        !archives
            .complete_workspace_archive(
                computer,
                generation,
                "spaces/s/workspaces/c/gen-2-wrong.tar.gz".into(),
                "digest".into(),
                64,
                completed,
            )
            .await
            .unwrap(),
        "a different pending object key cannot complete the archive"
    );
    assert!(
        archives
            .complete_workspace_archive(
                computer,
                generation,
                second_key.into(),
                "digest".into(),
                64,
                completed,
            )
            .await
            .unwrap()
    );
    assert_eq!(
        wakeup(&pool, space).await,
        None,
        "an archived row schedules no wakeup"
    );

    let restore = now0 + 11_000_000;
    assert!(
        archives
            .begin_workspace_restore(computer, restore)
            .await
            .unwrap()
    );
    assert_eq!(
        wakeup(&pool, space).await,
        Some(Timestamp::from_microseconds(restore + resume).unwrap())
    );
    let restored = now0 + 12_000_000;
    assert!(
        archives
            .complete_workspace_restore(computer, restored)
            .await
            .unwrap()
    );
    assert_eq!(
        wakeup(&pool, space).await,
        Some(Timestamp::from_microseconds(restored + 7 * day).unwrap())
    );

    // Deleting the row returns the Space to its projection-only deadline.
    assert!(
        archives
            .delete_computer_workspace_archive(computer)
            .await
            .unwrap()
    );
    assert_eq!(wakeup(&pool, space).await, None);
    assert!(
        !archives
            .delete_computer_workspace_archive(computer)
            .await
            .unwrap()
    );

    // Archiving disabled means tracking writes are no-ops and no wakeup is
    // written; enabling it again lets the next wake create the row.
    record.set_workspace_archive_idle_days(0);
    archives
        .record_workspace_awake(computer, now0 + 13_000_000)
        .await
        .unwrap();
    assert_eq!(
        archives.computer_workspace_archive(computer).await.unwrap(),
        None
    );
    assert_eq!(wakeup(&pool, space).await, None);
    record.set_workspace_archive_idle_days(7);
    archives
        .record_workspace_awake(computer, now0 + 14_000_000)
        .await
        .unwrap();
    assert_eq!(
        archives
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap()
            .last_awake_at,
        now0 + 14_000_000
    );
    assert_eq!(
        wakeup(&pool, space).await,
        Some(Timestamp::from_microseconds(now0 + 14_000_000 + 7 * day).unwrap())
    );
}

#[tokio::test]
async fn in_flight_archive_passivation_publishes_a_resume_deadline() {
    use crate::store::ProjectedStore;

    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL in-flight archive passivation test: \
                 NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = open_record((*pool).clone(), space).await;
    record.set_workspace_archive_idle_days(7);
    let projected = ProjectedStore::open_with_clock(
        record.clone(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();
    let resume = crate::store::archive::ARCHIVE_RESUME_MICROS;
    let computer = Id::new();
    let start = Timestamp::now();
    projected
        .archives()
        .record_workspace_awake(computer, start.as_microseconds())
        .await
        .unwrap();
    projected
        .archives()
        .begin_workspace_archive(
            computer,
            start.as_microseconds() + 1_000_000,
            "spaces/s/workspaces/c/gen-1-nonce.tar.gz".to_owned(),
        )
        .await
        .unwrap()
        .expect("the active row starts archiving");

    let before = Timestamp::now();
    projected.prepare_passivation().await.unwrap();
    let after = Timestamp::now();
    let due = crate::postgres::cluster::next_wakeup(&pool, space)
        .await
        .unwrap()
        .expect("passivation writes the in-flight resume wakeup");
    assert!(
        due.as_microseconds() >= before.as_microseconds() + resume,
        "the resume deadline must be at least {resume} us after the passivation instant: {due:?}"
    );
    assert!(
        due.as_microseconds() <= after.as_microseconds() + resume,
        "the resume deadline must be anchored to the wake instant: {due:?}"
    );
    assert!(
        due.as_microseconds() >= start.as_microseconds() + resume,
        "the deadline must not reuse the expired active deadline"
    );
}

#[tokio::test]
async fn in_flight_restore_passivation_publishes_a_resume_deadline() {
    use crate::store::ProjectedStore;
    use crate::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL in-flight restore passivation test: \
                 NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = open_record((*pool).clone(), space).await;
    record.set_workspace_archive_idle_days(7);
    let projected = ProjectedStore::open_with_clock(
        record.clone(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();
    let resume = crate::store::archive::ARCHIVE_RESUME_MICROS;
    let computer = Id::new();
    record
        .upsert_workspace_archive(WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: computer,
            state: WorkspaceArchiveState::Archived,
            last_awake_at: 1_000,
            unassigned_since: None,
            archive_generation: 1,
            object_key: Some("gen-1.tar.gz".to_owned()),
            sha256: Some("digest".to_owned()),
            bytes: Some(64),
            updated_at: 1_000,
        })
        .await
        .unwrap();
    assert_eq!(
        crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap(),
        None,
        "an archived row alone schedules no wakeup"
    );
    let start = Timestamp::now();
    assert!(
        projected
            .archives()
            .begin_workspace_restore(computer, start.as_microseconds())
            .await
            .unwrap()
    );
    assert_eq!(
        crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap(),
        Some(Timestamp::from_microseconds(start.as_microseconds() + resume).unwrap()),
        "a restore start refreshes the wakeup immediately"
    );

    let before = Timestamp::now();
    projected.prepare_passivation().await.unwrap();
    let after = Timestamp::now();
    let due = crate::postgres::cluster::next_wakeup(&pool, space)
        .await
        .unwrap()
        .expect("passivation keeps the in-flight restore wakeup");
    assert!(
        due.as_microseconds() >= before.as_microseconds() + resume,
        "the resume deadline must be at least {resume} us after the passivation instant: {due:?}"
    );
    assert!(
        due.as_microseconds() <= after.as_microseconds() + resume,
        "the resume deadline must be anchored to the wake instant: {due:?}"
    );
}

#[tokio::test]
async fn projected_open_refreshes_a_missing_archive_deadline() {
    use crate::store::ProjectedStore;
    use crate::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL projected-open archive refresh test: \
                 NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = open_record((*pool).clone(), space).await;
    // Archiving is disabled to open with no archive deadline, as after a
    // migration into a target older than schema 45.
    record.set_workspace_archive_idle_days(0);
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let work = Id::new();
    let automation_due = Timestamp::from_microseconds(4_102_444_800_000_000).unwrap();
    let projected = ProjectedStore::open_with_clock(
        record.clone(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();
    append_standing_setup(
        projected.as_ref(),
        owner,
        computer,
        bot,
        chat,
        work,
        automation_due,
    )
    .await;
    assert_eq!(
        persisted_wakeup(&pool, space).await,
        Some(automation_due),
        "with archiving off the projection-only deadline is written"
    );

    let day = 86_400_000_000_i64;
    let archive_due =
        Timestamp::from_microseconds(Timestamp::now().as_microseconds() + 120_000_000).unwrap();
    record
        .upsert_workspace_archive(WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: computer,
            state: WorkspaceArchiveState::Active,
            last_awake_at: archive_due.as_microseconds() - 7 * day,
            unassigned_since: None,
            archive_generation: 0,
            object_key: None,
            sha256: None,
            bytes: None,
            updated_at: Timestamp::now().as_microseconds(),
        })
        .await
        .unwrap();
    assert_eq!(
        persisted_wakeup(&pool, space).await,
        Some(automation_due),
        "an active row contributes nothing while archiving is disabled"
    );
    projected.prepare_passivation().await.unwrap();
    assert_eq!(
        persisted_wakeup(&pool, space).await,
        Some(automation_due),
        "passivation keeps the projection-only deadline while archiving is off"
    );
    drop(projected);
    drop(record);

    // With archiving enabled, a new owner opens the same trusted
    // projection; the one-time open refresh installs the ledger's archive
    // deadline without waiting for an event.
    let record = open_record((*pool).clone(), space).await;
    record.set_workspace_archive_idle_days(7);
    let _projected = ProjectedStore::open_with_clock(
        record.clone(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();
    assert_eq!(
        persisted_wakeup(&pool, space).await,
        Some(archive_due),
        "ProjectedStore::open refreshes the archive deadline"
    );
}

#[tokio::test]
async fn policy_off_keeps_in_flight_resume_deadlines_and_converges() {
    use crate::store::ProjectedStore;
    use crate::store::archive::{
        ARCHIVE_RESUME_MICROS, WorkspaceArchiveRow, WorkspaceArchiveState,
    };

    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL policy-off in-flight archive test: \
                 NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    // One shared Space schema serves all eight policy and transfer cases;
    // each case isolates its rows under a fresh random space_id.
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    for (label, idle_days, enabled) in [("idle-zero", 0_u32, true), ("always-on", 7_u32, false)] {
        for restore in [false, true] {
            let space = Id::new();
            let record = open_record((*pool).clone(), space).await;
            record.set_workspace_archive_idle_days(idle_days);
            record.set_workspace_archive_enabled(enabled);
            let projected = ProjectedStore::open_with_clock(
                record.clone(),
                std::sync::Arc::new(crate::store::SystemClock),
            )
            .await
            .unwrap();
            let computer = Id::new();
            let now = Timestamp::now();
            if restore {
                record
                    .upsert_workspace_archive(WorkspaceArchiveRow {
                        multipart_upload_id: None,
                        computer_id: computer,
                        state: WorkspaceArchiveState::Archived,
                        last_awake_at: 1_000,
                        unassigned_since: None,
                        archive_generation: 1,
                        object_key: Some("gen-1.tar.gz".to_owned()),
                        sha256: Some("digest".to_owned()),
                        bytes: Some(64),
                        updated_at: 1_000,
                    })
                    .await
                    .unwrap();
                assert_eq!(
                    persisted_wakeup(&pool, space).await,
                    None,
                    "{label}: archived schedules no wakeup"
                );
                assert!(
                    projected
                        .archives()
                        .begin_workspace_restore(computer, now.as_microseconds())
                        .await
                        .unwrap()
                );
            } else {
                record
                    .upsert_workspace_archive(WorkspaceArchiveRow {
                        multipart_upload_id: None,
                        computer_id: computer,
                        state: WorkspaceArchiveState::Active,
                        last_awake_at: now.as_microseconds(),
                        unassigned_since: None,
                        archive_generation: 0,
                        object_key: None,
                        sha256: None,
                        bytes: None,
                        updated_at: now.as_microseconds(),
                    })
                    .await
                    .unwrap();
                assert_eq!(
                    persisted_wakeup(&pool, space).await,
                    None,
                    "{label}: an active row contributes no due while archiving is off"
                );
                assert!(
                    projected
                        .archives()
                        .begin_workspace_archive(
                            computer,
                            now.as_microseconds(),
                            "spaces/s/workspaces/c/gen-1-nonce.tar.gz".to_owned(),
                        )
                        .await
                        .unwrap()
                        .is_some()
                );
            }
            assert_eq!(
                persisted_wakeup(&pool, space).await,
                Some(
                    Timestamp::from_microseconds(now.as_microseconds() + ARCHIVE_RESUME_MICROS)
                        .unwrap()
                ),
                "{label}: a transition schedules the in-flight resume deadline even with policy off"
            );

            let before = Timestamp::now();
            projected.prepare_passivation().await.unwrap();
            let after = Timestamp::now();
            let due = persisted_wakeup(&pool, space)
                .await
                .expect("{label}: passivation keeps the in-flight resume deadline");
            assert!(
                due.as_microseconds() >= before.as_microseconds() + ARCHIVE_RESUME_MICROS,
                "{label}: resume deadline {due:?} predates the passivation instant"
            );
            assert!(
                due.as_microseconds() <= after.as_microseconds() + ARCHIVE_RESUME_MICROS,
                "{label}: resume deadline {due:?} is not anchored to the passivation instant"
            );
            drop(projected);
            drop(record);

            // A restarted owner re-derives the in-flight resume deadline at
            // open even while archiving is disabled, then completion
            // clears it so the transfer converges instead of sticking.
            let record = open_record((*pool).clone(), space).await;
            record.set_workspace_archive_idle_days(idle_days);
            record.set_workspace_archive_enabled(enabled);
            let projected = ProjectedStore::open_with_clock(
                record.clone(),
                std::sync::Arc::new(crate::store::SystemClock),
            )
            .await
            .unwrap();
            let after_open = Timestamp::now();
            let reopened = persisted_wakeup(&pool, space)
                .await
                .expect("{label}: open keeps the in-flight resume deadline");
            assert!(
                reopened.as_microseconds() >= before.as_microseconds() + ARCHIVE_RESUME_MICROS
                    && reopened.as_microseconds()
                        <= after_open.as_microseconds() + ARCHIVE_RESUME_MICROS,
                "{label}: reopened resume deadline {reopened:?} is not a valid in-flight deadline"
            );
            let done = Timestamp::now().as_microseconds();
            if restore {
                assert!(
                    projected
                        .archives()
                        .complete_workspace_restore(computer, done)
                        .await
                        .unwrap()
                );
                assert_eq!(
                    projected
                        .archives()
                        .computer_workspace_archive(computer)
                        .await
                        .unwrap()
                        .unwrap()
                        .state,
                    WorkspaceArchiveState::Active
                );
            } else {
                let generation = projected
                    .archives()
                    .computer_workspace_archive(computer)
                    .await
                    .unwrap()
                    .unwrap()
                    .archive_generation;
                assert!(
                    projected
                        .archives()
                        .complete_workspace_archive(
                            computer,
                            generation,
                            "spaces/s/workspaces/c/gen-1-nonce.tar.gz".into(),
                            "digest".into(),
                            64,
                            done,
                        )
                        .await
                        .unwrap()
                );
            }
            assert_eq!(
                persisted_wakeup(&pool, space).await,
                None,
                "{label}: completing the transfer clears the resume wakeup"
            );
        }
    }
}

#[tokio::test]
async fn postgres_notification_and_metrics_reads_are_space_scoped() {
    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL projection read test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();

    let first = Id::new();
    let second = Id::new();
    let run = Id::new();
    let old_run = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    for (space, name, status, seq, user) in [
        (first, "First", "queued", 10_i64, Id::new()),
        (second, "Second", "running", 20_i64, Id::new()),
    ] {
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        sqlx::query(
            "INSERT INTO bots (\
                     space_id, bot_id, owner_id, access_json, manage_bots, name, computer_id, \
                     chat_id, created, full_access, grants_json, read_grants_json, \
                     computer_access_json, skills_json, mcps_json, response_mode\
                 ) VALUES ($1, $2, $3, '{\"kind\":\"owner_only\"}', 0, $4, $5, $6, 0, 0, \
                           '[]', '[]', '{}', '[]', '[]', 'mentions')",
        )
        .bind(*space.as_uuid())
        .bind(bot.to_string())
        .bind(user.to_string())
        .bind(name)
        .bind(Id::new().to_string())
        .bind(chat.to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO messages (\
                     space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                     runs_json, mentions_json, all_bots, compacted\
                 ) VALUES ($1, $2, $3, $4, 'hello', 'hello', 0, 1, '[]', '[]', 0, 0)",
        )
        .bind(*space.as_uuid())
        .bind(message.to_string())
        .bind(chat.to_string())
        .bind(json!({"kind": "user", "id": user}).to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO runs (\
                     space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                     origin, quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                     usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
                     usage_web_search_requests, \
                     steps_json, plan_json, delivered\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'user', 0, $8, $9, 0, 0, \
                    0, 0, 0, 0, 0, 0, '[]', '[]', 0)",
        )
        .bind(*space.as_uuid())
        .bind(run.to_string())
        .bind(chat.to_string())
        .bind(bot.to_string())
        .bind(user.to_string())
        .bind(Id::new().to_string())
        .bind(message.to_string())
        .bind(status)
        .bind(seq)
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    {
        let mut tx = ScopedPgTx::begin_space_tx(&pool, first).await.unwrap();
        sqlx::query(
            "INSERT INTO runs (\
                     space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                     origin, quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                     usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
                     usage_web_search_requests, \
                     steps_json, plan_json, delivered\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'user', 0, 'failed', 5, 0, 0, \
                    0, 0, 0, 0, 0, 0, '[]', '[]', 0)",
        )
        .bind(*first.as_uuid())
        .bind(old_run.to_string())
        .bind(chat.to_string())
        .bind(bot.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(message.to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        sqlx::query(
                "INSERT INTO approvals (\
                     space_id, approval_id, run_id, chat_id, bot_id, action_id, tool, summary, \
                     reason, decided, expired, seq, handoff, card_json\
                 ) VALUES ($1, $2, $3, $4, $5, $6, 'shell', 'summary', 'rule', NULL, 0, 1, 0, '{}')",
            )
            .bind(*first.as_uuid())
            .bind(Id::new().to_string())
            .bind(run.to_string())
            .bind(chat.to_string())
            .bind(bot.to_string())
            .bind(Id::new().to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let request = || {
        ReadRequest::PushNotifications(super::super::read::PushNotificationRequest {
            runs: vec![run, old_run],
            ..Default::default()
        })
    };
    let first_reader = PostgresReader::new((*pool).clone(), first);
    let first_push = first_reader
        .projection_read(request())
        .await
        .unwrap()
        .push_notifications()
        .unwrap();
    assert_eq!(first_push.runs.len(), 2);
    assert_eq!(first_push.bot_names[&bot], "First");
    assert_eq!(first_push.messages[&message].chat, chat);
    let second_reader = PostgresReader::new((*pool).clone(), second);
    let second_push = second_reader
        .projection_read(request())
        .await
        .unwrap()
        .push_notifications()
        .unwrap();
    assert_eq!(second_push.runs.len(), 1);
    assert_eq!(second_push.bot_names[&bot], "Second");

    let first_metrics = first_reader
        .projection_read(ReadRequest::Metrics)
        .await
        .unwrap()
        .metrics()
        .unwrap();
    assert_eq!(
        (
            first_metrics.queued,
            first_metrics.running,
            first_metrics.waiting
        ),
        (1, 0, 0)
    );
    assert_eq!(first_metrics.approvals_pending, 1);
    assert_eq!(first_metrics.recent_runs[0].id, run);
    assert_eq!(first_metrics.recent_runs[1].id, old_run);
    let second_metrics = second_reader
        .projection_read(ReadRequest::Metrics)
        .await
        .unwrap()
        .metrics()
        .unwrap();
    assert_eq!(
        (
            second_metrics.queued,
            second_metrics.running,
            second_metrics.waiting
        ),
        (0, 1, 0)
    );
    assert_eq!(second_metrics.approvals_pending, 0);
    assert_eq!(second_metrics.recent_runs.len(), 1);
    assert_eq!(second_metrics.recent_runs[0].id, run);
    pool.close().await;
}

#[tokio::test]
async fn archive_tracking_and_begin_enforce_the_shared_invariants_directly() {
    use crate::store::archive::WorkspaceArchiveState;

    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL workspace-archive invariant test: \
                 NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = open_record((*pool).clone(), space).await;
    let computer = Id::new();

    // The default policy is inactive: the three tracking writers are
    // no-ops and create no archive row.
    record
        .record_workspace_awake(computer, 1_000)
        .await
        .unwrap();
    record
        .record_computer_unassigned(computer, 2_000)
        .await
        .unwrap();
    record
        .clear_computer_unassigned(computer, 3_000)
        .await
        .unwrap();
    assert_eq!(
        record.computer_workspace_archive(computer).await.unwrap(),
        None,
        "an inactive policy writes no archive row"
    );

    // An active policy records tracking writes normally.
    record.set_workspace_archive_idle_days(7);
    record
        .record_workspace_awake(computer, 4_000)
        .await
        .unwrap();
    let row = record
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .expect("an active policy records the wake");
    assert_eq!(row.state, WorkspaceArchiveState::Active);
    assert_eq!(row.last_awake_at, 4_000);
    assert_eq!(row.unassigned_since, None);
    assert_eq!(row.updated_at, 4_000);

    record
        .record_computer_unassigned(computer, 5_000)
        .await
        .unwrap();
    let row = record
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.unassigned_since, Some(5_000));
    assert_eq!(row.updated_at, 5_000);

    record
        .clear_computer_unassigned(computer, 6_000)
        .await
        .unwrap();
    let cleared = record
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cleared.unassigned_since, None);
    assert_eq!(cleared.updated_at, 6_000);

    // The always-on switch disables tracking writes again.
    record.set_workspace_archive_enabled(false);
    record
        .record_workspace_awake(computer, 7_000)
        .await
        .unwrap();
    record
        .record_computer_unassigned(computer, 8_000)
        .await
        .unwrap();
    record
        .clear_computer_unassigned(computer, 9_000)
        .await
        .unwrap();
    assert_eq!(
        record
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap(),
        cleared,
        "an inactive policy leaves the archive row untouched"
    );
    record.set_workspace_archive_enabled(true);

    // An empty pending key is refused before touching the row, while a
    // valid key still starts the archive transition.
    let error = record
        .begin_workspace_archive(computer, 10_000, String::new())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        StoreError::Corrupt(ref message)
            if message == "a Workspace archive object key must not be empty"
    ));
    assert_eq!(
        record
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap(),
        cleared,
        "an empty key never transitions the archive row"
    );

    let key = "spaces/s/workspaces/c/gen-1-nonce.tar.gz";
    assert_eq!(
        record
            .begin_workspace_archive(computer, 11_000, key.to_owned())
            .await
            .unwrap(),
        Some(1)
    );
    let row = record
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, WorkspaceArchiveState::Archiving);
    assert_eq!(row.archive_generation, 1);
    assert_eq!(row.object_key.as_deref(), Some(key));
    record.close().await.unwrap();
}

#[tokio::test]
async fn fenced_aux_writes_decouple_from_cursor_lock_fence_on_takeover_and_avoid_close_deadlock() {
    use neha::usage::{PricingStatus, ProviderScope, Usage, UsageCallKind};
    use neha_record::store::RecordBackend as _;

    let Some(url) = crate::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL Tier-A fencing test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
    let user = Id::new();
    let provider = Id::new();
    let sample_usage = |key: &str| UsageRecordRow {
        id: Id::new(),
        idempotency_key: key.to_owned(),
        created_at: 1_700_000_000_000_000,
        month_key: "2026-12".to_owned(),
        day_key: "2026-12-21".to_owned(),
        acting_user_id: user,
        bot_id: None,
        bot_name: None,
        run_id: None,
        call_kind: UsageCallKind::Chat,
        provider_scope: ProviderScope::Space,
        provider_id: provider,
        provider_name: "test-provider".to_owned(),
        model_name: "test-model".to_owned(),
        usage: Usage {
            uncached_input: 10,
            cache_read: 0,
            cache_write: 0,
            output: 5,
            reasoning: 0,
            web_search_requests: 0,
        },
        cost_micro_usd: 100,
        cache_savings_micro_usd: 0,
        pricing_status: PricingStatus::Priced,
        deployment_synced: false,
    };
    let sample_connection = || StoredChannelConnection {
        id: Id::new(),
        user_id: user,
        channel_kind: "weixin".to_owned(),
        target_bot_id: None,
        external_bot_id: "ext-bot".to_owned(),
        external_user_id: "ext-user".to_owned(),
        base_url: "https://channel.example".to_owned(),
        sync_cursor: String::new(),
        last_context_token: String::new(),
        last_inbound_at: None,
        sync_mode: "smart".to_owned(),
        status: "active".to_owned(),
        token_generation: 1,
        paused_until: None,
        last_error: None,
        poller_pod_id: None,
        poller_lease_until: None,
        created_at: 1_700_000_000_000_000,
        updated_at: 1_700_000_000_000_000,
    };

    // (a) Tier-A `fenced_aux_write_op` (`record_usage` & `update_channel_status`)
    // completes concurrently while another transaction holds `space_cursors FOR UPDATE`
    // AND while `store.write_lock` is held.
    {
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let conn = sample_connection();
        store.save_channel_connection(conn.clone()).await.unwrap();

        let held_write_lock = store.write_lock.lock().await;
        let mut cursor_tx = ScopedPgTx::begin_control(&pool, space).await.unwrap();
        let _locked_seq = auxiliary::read_last_seq_for_update(&mut cursor_tx.exec())
            .await
            .unwrap();

        tokio::time::timeout(
            Duration::from_secs(5),
            store.record_usage(sample_usage("concurrent-usage")),
        )
        .await
        .expect("record_usage must not block on write_lock or space_cursors FOR UPDATE")
        .unwrap();
        let updated = tokio::time::timeout(
            Duration::from_secs(5),
            store.update_channel_status(
                conn.id,
                conn.token_generation,
                "paused".to_owned(),
                Some("rate-limited".to_owned()),
                None,
            ),
        )
        .await
        .expect("update_channel_status must not block on write_lock or space_cursors FOR UPDATE")
        .unwrap();
        assert!(updated);

        let conv = Id::new();
        let thread = Id::new();
        let at = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let baseline = tokio::time::timeout(
            Duration::from_secs(5),
            store.ensure_read_baseline(user, Seq::from_i64(5).unwrap(), at),
        )
        .await
        .expect("ensure_read_baseline must not block on write_lock or space_cursors FOR UPDATE")
        .unwrap();
        assert_eq!(baseline, Seq::from_i64(5).unwrap());
        let marked = tokio::time::timeout(
            Duration::from_secs(5),
            store.set_read_watermark(user, conv, None, Seq::from_i64(10).unwrap(), at),
        )
        .await
        .expect("set_read_watermark must not block on write_lock or space_cursors FOR UPDATE")
        .unwrap();
        assert_eq!(marked.read_seq, Seq::from_i64(10).unwrap());
        let manual = tokio::time::timeout(
            Duration::from_secs(5),
            store.set_manual_unread(user, conv, None, true, at),
        )
        .await
        .expect("set_manual_unread must not block on write_lock or space_cursors FOR UPDATE")
        .unwrap();
        assert!(manual.manual_unread);
        let batch = tokio::time::timeout(
            Duration::from_secs(5),
            store.set_read_watermarks_batch(
                user,
                conv,
                vec![(thread, Seq::from_i64(12).unwrap())],
                at,
            ),
        )
        .await
        .expect(
            "set_read_watermarks_batch must not block on write_lock or space_cursors FOR UPDATE",
        )
        .unwrap();
        assert_eq!(batch.len(), 1);

        drop(held_write_lock);
        cursor_tx.rollback().await.unwrap();

        let usage = store.usage_records(Some(user), None, false).await.unwrap();
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].idempotency_key, "concurrent-usage");
        let loaded_conn = store
            .channel_connection(conn.id)
            .await
            .unwrap()
            .expect("channel connection persists");
        assert_eq!(loaded_conn.status, "paused");
        assert_eq!(loaded_conn.last_error.as_deref(), Some("rate-limited"));
        store.close().await.unwrap();
    }

    // (b) Both `update_channel_status` and `record_usage` fail closed with
    // `AlreadyOwned` when the SpaceLease is stolen/fenced.
    {
        let space_ch = Id::new();
        let stale_ch = PostgresStore::open((*pool).clone(), space_ch)
            .await
            .unwrap();
        let conn = sample_connection();
        stale_ch
            .save_channel_connection(conn.clone())
            .await
            .unwrap();
        stop_heartbeat_for_test(&stale_ch.lease).await;
        expire_lease_for_test(&pool, space_ch).await.unwrap();
        let owner_ch = PostgresStore::open((*pool).clone(), space_ch)
            .await
            .unwrap();

        let err = stale_ch
            .update_channel_status(
                conn.id,
                conn.token_generation,
                "paused".to_owned(),
                Some("stale".to_owned()),
                None,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, StoreError::AlreadyOwned),
            "fenced update_channel_status must fail closed with AlreadyOwned: {err:?}"
        );
        let current = owner_ch
            .channel_connection(conn.id)
            .await
            .unwrap()
            .expect("channel connection survives");
        assert_eq!(current.status, "active");
        owner_ch.close().await.unwrap();

        let space_usage = Id::new();
        let stale_usage = PostgresStore::open((*pool).clone(), space_usage)
            .await
            .unwrap();
        stop_heartbeat_for_test(&stale_usage.lease).await;
        expire_lease_for_test(&pool, space_usage).await.unwrap();
        let owner_usage = PostgresStore::open((*pool).clone(), space_usage)
            .await
            .unwrap();

        let err = stale_usage
            .record_usage(sample_usage("stale-usage"))
            .await
            .unwrap_err();
        assert!(
            matches!(err, StoreError::AlreadyOwned),
            "fenced record_usage must fail closed with AlreadyOwned: {err:?}"
        );
        assert!(
            owner_usage
                .usage_records(Some(user), None, false)
                .await
                .unwrap()
                .is_empty(),
            "fenced record_usage must not persist any row"
        );
        let at = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let err = stale_usage
            .set_read_watermark(user, Id::new(), None, Seq::from_i64(9).unwrap(), at)
            .await
            .unwrap_err();
        assert!(
            matches!(err, StoreError::AlreadyOwned),
            "fenced set_read_watermark must fail closed with AlreadyOwned: {err:?}"
        );
        assert!(
            owner_usage
                .reader()
                .read_watermarks(user)
                .await
                .unwrap()
                .is_empty(),
            "fenced set_read_watermark must not persist any row"
        );
        owner_usage.close().await.unwrap();
    }

    // (c) Concurrent `record_usage` & `update_channel_status` alongside
    // `close_projected_with(..., release_lease=true)` complete without
    // deadlock (`40P01`) or timeout.
    {
        let control_pool = crate::postgres::control_pool_from(&pool).await.unwrap();
        let compute_pool = neha::compute_pool::parse_compute_pool_env(
            std::env::var_os("NEHA_COMPUTE_POOL").as_deref(),
        )
        .unwrap();
        let node = ClusterNode::start(control_pool.clone(), String::new(), &compute_pool)
            .await
            .unwrap();
        let due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();

        for i in 0..5 {
            let space = Id::new();
            let store = Arc::new(
                PostgresStore::open_postgres_with_control(
                    (*pool).clone(),
                    control_pool.clone(),
                    space,
                    Some(node.clone()),
                )
                .await
                .unwrap(),
            );
            let conn = sample_connection();
            store.save_channel_connection(conn.clone()).await.unwrap();

            let barrier = Arc::new(tokio::sync::Barrier::new(3));
            let usage_fut = {
                let store = Arc::clone(&store);
                let barrier = Arc::clone(&barrier);
                let row = sample_usage(&format!("close-race-{i}"));
                async move {
                    barrier.wait().await;
                    store.record_usage(row).await
                }
            };
            let status_fut = {
                let store = Arc::clone(&store);
                let barrier = Arc::clone(&barrier);
                let conn_id = conn.id;
                let generation = conn.token_generation;
                async move {
                    barrier.wait().await;
                    store
                        .update_channel_status(
                            conn_id,
                            generation,
                            "paused".to_owned(),
                            Some("closing".to_owned()),
                            None,
                        )
                        .await
                }
            };
            let close_fut = {
                let store = Arc::clone(&store);
                let barrier = Arc::clone(&barrier);
                async move {
                    barrier.wait().await;
                    store.close_projected_with(Seq::ZERO, Some(due), true).await
                }
            };

            let (usage_res, status_res, close_res) =
                tokio::time::timeout(Duration::from_secs(10), async {
                    tokio::join!(usage_fut, status_fut, close_fut)
                })
                .await
                .expect("concurrent Tier-A writes and close_projected_with must not deadlock");

            close_res.expect("close_projected_with must commit cleanly");
            assert!(
                matches!(usage_res, Ok(()) | Err(StoreError::AlreadyOwned)),
                "record_usage must either commit or fence cleanly, got {usage_res:?}"
            );
            assert!(
                matches!(status_res, Ok(true) | Err(StoreError::AlreadyOwned)),
                "update_channel_status must either commit or fence cleanly, got {status_res:?}"
            );
            assert_eq!(persisted_wakeup(&pool, space).await, Some(due));
        }
        drop(node);
        control_pool.close().await;
    }
}
